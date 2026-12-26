//! Who else could change a program or a folder? With administrator rights we start, write and restore only what nobody
//! without them can swap: otherwise any program of the user could borrow our rights.

use std::io;
use std::path::Path;
use std::sync::OnceLock;

/// May only administrators change this file or folder, swap it, or put something next to the file? Asked for the place
/// itself and everything above it. A link on the way counts as no.
pub(crate) fn only_admins(path: &Path) -> io::Result<bool> {
    if !path.is_absolute() {
        return Ok(false);
    }
    // Next to a program a library could be planted, so its folder is checked as strictly as the program.
    let strict = if std::fs::metadata(path)?.is_dir() { 1 } else { 2 };
    sys::only_admins(path, strict, false)
}

/// The same about a folder where files are moved in or out: others may take something away, as long as they cannot put
/// anything in its place. Windows lets whoever is signed in delete, but not add, in the start menu of all users.
pub(super) fn only_admins_add(folder: &Path) -> io::Result<bool> {
    if !folder.is_absolute() {
        return Ok(false);
    }
    sys::only_admins(folder, 1, true)
}

/// The same question about one folder, without what is above it, for whoever walks through many: may nobody else write
/// here, and may nobody else at least swap it? `real` is the place as the system names it, without links.
pub(super) fn closed(real: &Path) -> io::Result<(bool, bool)> {
    sys::closed_folder(real)
}

/// The account of this process: its SID, on Linux the number of the user. Backups name it, because `HKCU` and the units
/// of a user mean somebody else for somebody else.
pub(crate) fn account() -> &'static str {
    static OWN: OnceLock<String> = OnceLock::new();
    OWN.get_or_init(sys::account)
}

#[cfg(windows)]
pub(crate) use sys::{Local, account_of, descriptor, is_always_admin, sid_of};
#[cfg(windows)]
pub(super) use sys::{key_is_closed, may_give_away, own_token};

/// Creates one folder for our own data with administrator rights: others may look at the names, and with `readable`
/// into the files, but never write. One that is already there is left as it is, ask [`only_admins`] afterwards.
pub(crate) fn admin_folder(path: &Path, readable: bool) -> io::Result<()> {
    match sys::admin_folder(path, readable) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        done => done,
    }
}

#[cfg(unix)]
mod sys {
    use std::fs::{self, DirBuilder, Permissions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::Path;

    /// As many as Linux itself follows
    const MAX_LINKS: usize = 40;

    /// Linux has one right for both, taking away and adding.
    pub(super) fn only_admins(path: &Path, strict: usize, _others_delete: bool) -> io::Result<bool> {
        // The way as it is written, and from every link on it the way it leads to: whoever can swap one of them in the
        // middle decides where it ends.
        let mut waiting = vec![path.to_path_buf()];
        let mut links = 0;
        while let Some(way) = waiting.pop() {
            for (level, place) in way.ancestors().enumerate() {
                let meta = fs::symlink_metadata(place)?;
                if meta.is_symlink() {
                    links += 1;
                    if links > MAX_LINKS {
                        return Ok(false);
                    }
                    let rest = way.strip_prefix(place).unwrap_or(Path::new(""));
                    let target = place.parent().unwrap_or(place).join(fs::read_link(place)?);
                    // `join` with nothing would add a slash at the end, and that follows a link.
                    waiting.push(if rest.as_os_str().is_empty() { target } else { target.join(rest) });
                }
                let others_write = !meta.is_symlink() && meta.mode() & 0o022 != 0;
                // In a sticky folder such as /tmp nobody can swap what belongs to root.
                let sticky = level >= strict && meta.mode() & 0o1000 != 0;
                if meta.uid() != 0 || (others_write && !sticky) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub(super) fn closed_folder(real: &Path) -> io::Result<(bool, bool)> {
        let meta = fs::symlink_metadata(real)?;
        let roots = meta.is_dir() && meta.uid() == 0;
        let others_write = meta.mode() & 0o022 != 0;
        // A sticky folder such as /tmp, see above
        Ok((roots && !others_write, roots && (!others_write || meta.mode() & 0o1000 != 0)))
    }

    pub(super) fn account() -> String {
        // SAFETY: geteuid takes nothing and cannot fail.
        unsafe { libc::geteuid() }.to_string()
    }

    /// Files decide on their own who may read them, see `journal`.
    pub(super) fn admin_folder(path: &Path, _readable: bool) -> io::Result<()> {
        DirBuilder::new().mode(0o755).create(path)?;
        // The umask may have taken away more.
        fs::set_permissions(path, Permissions::from_mode(0o755))
    }
}

#[cfg(windows)]
mod sys {
    use crate::places;
    use std::ffi::{OsString, c_void};
    use std::fs;
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Component, Path, PathBuf, Prefix};
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LUID, LocalFree, WIN32_ERROR};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
        GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SE_REGISTRY_KEY,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, GetAce,
        GetTokenInformation, LUID_AND_ATTRIBUTES, LookupAccountNameW, LookupPrivilegeValueW,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME,
        SECURITY_ATTRIBUTES, SID_NAME_USE, TOKEN_ACCESS_MASK, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION_TYPE,
        TOKEN_IMPERSONATE, TOKEN_INFORMATION_CLASS, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenElevationType,
        TokenElevationTypeDefault, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{CreateDirectoryW, GetLongPathNameW};
    use windows::Win32::System::Registry::HKEY;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    /// SYSTEM, the administrators, the installer of Windows, and two that stand for the owner, who is asked about
    /// anyway: "creator" is only a pattern for what gets created
    const ADMINS: [&str; 5] = [
        "S-1-5-18",
        "S-1-5-32-544",
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
        "S-1-3-0",
        "S-1-3-4",
    ];
    /// Delete, change the rights, take over, everything (generic)
    const TAKE: u32 = 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    /// Delete a file or folder, and what is inside
    const DELETE: u32 = 0x1_0000 | 0x40;
    /// And delete what is inside
    const SWAP: u32 = TAKE | 0x40;
    /// Write or add files, append or add folders, write attributes: those turn an empty folder into a link
    const WRITE: u32 = SWAP | 0x2 | 0x4 | 0x10 | 0x100 | GENERIC_WRITE;
    /// Set values and create keys. The right for links (0x20) alone makes none: a link is a key too, so it takes 0x4 as
    /// well. Windows Installer gives everybody 0x20 on all its entries.
    const WRITE_KEY: u32 = TAKE | 0x2 | 0x4 | GENERIC_WRITE;
    const INHERIT_ONLY: u8 = 0x8;

    /// `others_delete`: that is fine where they cannot add anything, neither there nor in the folder around it.
    pub(super) fn only_admins(path: &Path, strict: usize, others_delete: bool) -> io::Result<bool> {
        let real = fs::canonicalize(path)?;
        // A share belongs to someone else, whatever it says.
        if !places::same(&long(path)?, &real) || real.to_string_lossy().to_lowercase().starts_with(r"\\?\unc\") {
            return Ok(false);
        }
        // May others take away the place we just looked at?
        let mut deleted = false;
        for (level, place) in real.ancestors().enumerate() {
            let all = closed(place, if level < strict || deleted { WRITE } else { SWAP })?;
            if !all && !(others_delete && closed(place, WRITE & !DELETE)?) {
                return Ok(false);
            }
            deleted = !all;
        }
        Ok(true)
    }

    pub(super) fn closed_folder(real: &Path) -> io::Result<(bool, bool)> {
        let place = match real.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::VerbatimDisk(_) => real.to_path_buf(),
                // Written like this a path may be longer than 260 characters.
                Prefix::Disk(_) => {
                    let mut place = OsString::from(r"\\?\");
                    place.push(real);
                    place.into()
                }
                // A share belongs to someone else, whatever it says.
                _ => return Ok((false, false)),
            },
            _ => return Ok((false, false)),
        };
        // Almost always the first answer is yes, and it includes the second.
        let whole = closed(&place, WRITE)?;
        Ok((whole, whole || closed(&place, SWAP)?))
    }

    /// The same for an open key of the registry, without what is above it. `strict`: nobody else writes there either,
    /// otherwise only: nobody else can delete or take it.
    pub(crate) fn key_is_closed(key: HKEY, strict: bool) -> io::Result<bool> {
        ask_key(strict, |owner, acl, descriptor| {
            let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
            // SAFETY: the caller holds the key open, the three pointers are valid memory for the results.
            unsafe {
                let key = HANDLE(key.0);
                GetSecurityInfo(key, SE_REGISTRY_KEY, what, Some(owner), None, Some(acl), None, Some(descriptor))
            }
        })
    }

    fn ask_key(
        strict: bool,
        read: impl FnOnce(&mut PSID, &mut *mut ACL, &mut PSECURITY_DESCRIPTOR) -> WIN32_ERROR,
    ) -> io::Result<bool> {
        let rights = if strict { WRITE_KEY } else { TAKE };
        // The accounts of single services, such as the firewall with its own rules: no program can sign in as one. And
        // the users of a terminal server in its old mode, whom Windows lets write to the list of programs: nobody is
        // one unless an administrator turns that mode on.
        let also = |sid: &str| sid.starts_with("S-1-5-80-") || sid == "S-1-5-13";
        ask(rights, also, read)
    }

    /// Without the short names of DOS (`RUNNER~1`). Links stay links.
    fn long(path: &Path) -> io::Result<PathBuf> {
        let mut buf = vec![0u16; 32_768];
        // SAFETY: `buf` is passed with its length.
        let len = unsafe { GetLongPathNameW(&HSTRING::from(path), Some(&mut buf)) } as usize;
        if len == 0 || len > buf.len() {
            return Err(io::Error::last_os_error());
        }
        Ok(OsString::from_wide(&buf[..len]).into())
    }

    fn closed(place: &Path, rights: u32) -> io::Result<bool> {
        let name = HSTRING::from(place);
        ask(
            rights,
            |_| false,
            |owner, acl, descriptor| {
                let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
                // SAFETY: the three pointers are valid memory for the results.
                unsafe {
                    GetNamedSecurityInfoW(&name, SE_FILE_OBJECT, what, Some(owner), None, Some(acl), None, descriptor)
                }
            },
        )
    }

    /// Does the owner count as administrator, and does nobody else have one of these rights here? `read` asks Windows
    /// for owner and list, `also` names more accounts that count.
    fn ask(
        rights: u32,
        also: impl Fn(&str) -> bool,
        read: impl FnOnce(&mut PSID, &mut *mut ACL, &mut PSECURITY_DESCRIPTOR) -> WIN32_ERROR,
    ) -> io::Result<bool> {
        let (mut owner, mut acl, mut descriptor) =
            (PSID::default(), std::ptr::null_mut::<ACL>(), PSECURITY_DESCRIPTOR::default());
        read(&mut owner, &mut acl, &mut descriptor).ok().map_err(super::io_error)?;
        let _free = Local(descriptor.0);
        let trusted = |sid: PSID| trusted(sid, &also);
        // SAFETY: Windows returned this list, or null. It lives as long as `descriptor`.
        let count = unsafe { acl.as_ref() }.map(|list| list.AceCount);
        // Without a list everybody may do everything.
        let Some(count) = count.filter(|_| trusted(owner)) else { return Ok(false) };
        for index in 0..u32::from(count) {
            let mut ace = std::ptr::null_mut::<c_void>();
            // SAFETY: `acl` is valid and `index` below its count.
            unsafe { GetAce(acl, index, &mut ace) }.map_err(io::Error::other)?;
            // SAFETY: every entry starts with this header.
            let header = unsafe { ace.cast::<ACE_HEADER>().read_unaligned() };
            // 0 allows, 9 allows under a condition; both are laid out the same. The rest only denies or audits.
            if !matches!(header.AceType, 0 | 9) || header.AceFlags & INHERIT_ONLY != 0 {
                continue;
            }
            let entry = ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: the type above says it is this layout; the SID starts at `SidStart` and is part of the entry.
            let (mask, sid) = unsafe { ((*entry).Mask, PSID((&raw mut (*entry).SidStart).cast())) };
            if mask & rights != 0 && !trusted(sid) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn trusted(sid: PSID, also: &impl Fn(&str) -> bool) -> bool {
        sid_text(sid).is_some_and(|sid| {
            ADMINS.contains(&sid.as_str()) || also(&sid) || (is_always_admin() && sid == super::account())
        })
    }

    fn sid_text(sid: PSID) -> Option<String> {
        let mut text = PWSTR::null();
        // SAFETY: `sid` points to a SID of Windows, `text` is valid memory for the result.
        unsafe { ConvertSidToStringSidW(sid, &mut text) }.ok()?;
        let _free = Local(text.0.cast());
        // SAFETY: Windows returned a text that ends with zero.
        unsafe { text.to_string() }.ok()
    }

    /// Does this account always have administrator rights? That is the built-in administrator, or Windows without the
    /// question. Then every program it starts has them, and there is nothing to protect from it.
    pub(crate) fn is_always_admin() -> bool {
        static ALWAYS: OnceLock<bool> = OnceLock::new();
        *ALWAYS.get_or_init(|| {
            let mut kind = TOKEN_ELEVATION_TYPE::default();
            crate::context::is_elevated()
                && about_us(TokenElevationType, &mut kind).is_some()
                && kind == TokenElevationTypeDefault
        })
    }

    /// Empty when Windows does not say.
    pub(super) fn account() -> String {
        token(TOKEN_QUERY).ok().and_then(|token| account_of(token.0)).unwrap_or_default()
    }

    /// Whose token is this? It must be open.
    pub(crate) fn account_of(token: HANDLE) -> Option<String> {
        // u64, so the structure at the start is aligned. Larger than any SID needs.
        let mut user = [0u64; 32];
        about(token, TokenUser, &mut user)?;
        // SAFETY: Windows answered, so this structure is at the start, and its SID points into `user`.
        sid_text(unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid })
    }

    /// Asks Windows something about this process.
    fn about_us<T>(what: TOKEN_INFORMATION_CLASS, answer: &mut T) -> Option<()> {
        about(token(TOKEN_QUERY).ok()?.0, what, answer)
    }

    /// The same about whoever this open token belongs to.
    fn about<T>(token: HANDLE, what: TOKEN_INFORMATION_CLASS, answer: &mut T) -> Option<()> {
        let mut len = 0;
        // SAFETY: `answer` is valid memory of the size that is passed.
        unsafe { GetTokenInformation(token, what, Some((&raw mut *answer).cast()), size_of::<T>() as u32, &mut len) }
            .ok()
    }

    fn token(access: TOKEN_ACCESS_MASK) -> io::Result<Token> {
        let mut token = HANDLE::default();
        // SAFETY: the pseudo handle of this process is always valid, `token` is valid memory for the result.
        unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) }.map_err(super::io_error)?;
        Ok(Token(token))
    }

    /// This process as a user, for calls that ask whose variables they shall take.
    pub(crate) fn own_token() -> Option<Token> {
        token(TOKEN_QUERY | TOKEN_IMPERSONATE).ok()
    }

    /// The SID behind a name such as `COMPUTER\anna`, or the text itself when it is one already.
    pub(crate) fn sid_of(name: &str) -> Option<String> {
        if name.is_empty() || name.starts_with("S-1-") {
            return (!name.is_empty()).then(|| name.to_owned());
        }
        // u64, so the SID at the start is aligned. Larger than any SID and any name of a domain.
        let (mut sid, mut domain) = ([0u64; 32], [0u16; 256]);
        let (mut sid_len, mut domain_len) = (size_of_val(&sid) as u32, domain.len() as u32);
        let owner = PSID(sid.as_mut_ptr().cast());
        // SAFETY: both buffers are passed with their length.
        unsafe {
            LookupAccountNameW(
                PCWSTR::null(),
                &HSTRING::from(name),
                Some(owner),
                &mut sid_len,
                Some(PWSTR(domain.as_mut_ptr())),
                &mut domain_len,
                &mut SID_NAME_USE::default(),
            )
        }
        .ok()?;
        sid_text(owner)
    }

    /// Lets this process give a key to another owner, as far as it has administrator rights.
    pub(crate) fn may_give_away() {
        static ASKED: OnceLock<()> = OnceLock::new();
        ASKED.get_or_init(|| {
            let Ok(token) = token(TOKEN_ADJUST_PRIVILEGES) else { return };
            let mut id = LUID::default();
            // SAFETY: the name is a constant, `id` is valid memory for the result.
            if unsafe { LookupPrivilegeValueW(PCWSTR::null(), SE_RESTORE_NAME, &mut id) }.is_ok() {
                let one = LUID_AND_ATTRIBUTES { Luid: id, Attributes: SE_PRIVILEGE_ENABLED };
                let wanted = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [one] };
                // SAFETY: `wanted` lives during the call. Without the right nothing changes, then the owner stays ours.
                let _ = unsafe { AdjustTokenPrivileges(token.0, false, Some(&wanted), 0, None, None) };
            }
        });
    }

    pub(super) fn admin_folder(path: &Path, readable: bool) -> io::Result<()> {
        // Owned by the administrators, nothing inherited. Users: names in every folder, files only when `readable`.
        let users = if readable { "OICI" } else { "CI" };
        folder_with(path, &format!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;{users};0x1200a9;;;BU)"))
    }

    /// Creates a folder with these rights.
    pub(super) fn folder_with(path: &Path, rules: &str) -> io::Result<()> {
        let rules = descriptor(rules)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: rules.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: `attributes` and what it points to live during the call.
        unsafe { CreateDirectoryW(&HSTRING::from(path), Some(&attributes)) }.map_err(super::io_error)
    }

    /// Owner and rights from their short form.
    pub(crate) fn descriptor(rules: &str) -> io::Result<Local> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `descriptor` is valid memory for the result.
        unsafe {
            let rules = HSTRING::from(rules);
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&rules, SDDL_REVISION_1, &mut descriptor, None)
        }
        .map_err(super::io_error)?;
        Ok(Local(descriptor.0))
    }

    /// Memory that Windows wants back with LocalFree.
    pub(crate) struct Local(pub *mut c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: the pointer comes from a call that documents LocalFree, and is freed only here.
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0))) };
        }
    }

    pub(crate) struct Token(pub HANDLE);

    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: the token is ours and closed only here.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::mem::ManuallyDrop;
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::Security::{GetSecurityDescriptorDacl, GetSecurityDescriptorOwner};

        /// The rights Windows Installer sets on its entries: everybody may read, and has the right for links.
        #[test]
        fn the_right_for_links_alone_does_not_open_a_key() {
            let closed = |rules: &str| {
                // `ask_key` frees it.
                let made = ManuallyDrop::new(descriptor(rules).unwrap());
                ask_key(true, |owner, acl, whole| {
                    *whole = PSECURITY_DESCRIPTOR(made.0);
                    let (mut there, mut usual) = Default::default();
                    // SAFETY: `whole` is the descriptor from above, the other pointers are valid memory.
                    unsafe {
                        GetSecurityDescriptorOwner(*whole, owner, &mut usual).unwrap();
                        GetSecurityDescriptorDacl(*whole, &mut there, acl, &mut usual).unwrap();
                    }
                    ERROR_SUCCESS
                })
                .unwrap()
            };
            assert!(closed("O:SYD:(A;OICI;KA;;;SY)(A;OICI;CCSWRPWPRC;;;WD)(A;OICI;KA;;;BA)"));
            assert!(!closed("O:SYD:(A;OICI;KA;;;SY)(A;OICI;CCLCSWRPWPRC;;;WD)"), "may create keys too, so links");
            assert!(!closed("O:SYD:(A;OICI;KA;;;SY)(A;OICI;CCDCSWRPRC;;;WD)"), "may set values");
        }
    }
}

/// An error of the `windows` crate as one of the standard library, so its kind can be asked.
#[cfg(windows)]
pub(crate) fn io_error(error: windows::core::Error) -> io::Error {
    match error.code().0 as u32 {
        code if code >> 16 == 0x8007 => io::Error::from_raw_os_error((code & 0xFFFF) as i32),
        _ => io::Error::other(error),
    }
}

/// A temporary folder for tests that change files through `sweep`. With administrator rights that only works where
/// nobody else can write, and the usual one on the runners of GitHub lies on a drive that is open to all.
#[cfg(test)]
pub(crate) fn test_dir() -> tempfile::TempDir {
    match std::env::home_dir() {
        Some(home) if cfg!(windows) && crate::context::is_elevated() => tempfile::tempdir_in(home),
        _ => tempfile::tempdir(),
    }
    .expect("test folder")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context;

    /// Without the mark for long paths Windows calls the name wrong.
    #[cfg(windows)]
    #[test]
    fn a_folder_with_a_long_path_gets_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let deep = std::fs::canonicalize(dir.path()).unwrap().join("x".repeat(200)).join("y".repeat(200));
        std::fs::create_dir_all(&deep).unwrap();
        let plain = deep.to_str().unwrap().trim_start_matches(r"\\?\");
        assert!(sys::closed_folder(Path::new(plain)).is_ok());
    }

    #[test]
    fn system_programs_belong_to_administrators_and_the_profile_does_not() {
        let program = if cfg!(windows) { r"C:\Windows\System32\cmd.exe" } else { "/bin/sh" };
        assert!(only_admins(Path::new(program)).unwrap());
        assert!(!only_admins(Path::new("relative")).unwrap());
        let dir = tempfile::tempdir().unwrap();
        if !context::is_elevated() {
            assert!(!only_admins(dir.path()).unwrap(), "the folder of a user");
        }
    }

    #[cfg(windows)]
    #[test]
    fn folders_where_users_may_create_are_not_enough() {
        // Everybody may put a folder there, but nobody can swap one of the administrators.
        let data = std::env::var("ProgramData").unwrap();
        assert!(!only_admins(Path::new(&data)).unwrap());
        assert!(only_admins(Path::new(r"C:\Windows")).unwrap());
    }

    /// The start menu of all users: whoever is signed in may delete there. Making such a folder takes administrator
    /// rights, so this only says something on the runners.
    #[cfg(windows)]
    #[test]
    fn where_others_may_only_delete_files_can_be_moved() {
        if !context::is_elevated() {
            return;
        }
        let dir = test_dir();
        let make = |name: &str, users: &str| {
            let folder = dir.path().join(name);
            sys::folder_with(&folder, &format!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;{users};;;BU)"))
                .unwrap();
            let inside = folder.join("inside");
            sys::folder_with(&inside, "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1300e9;;;BU)").unwrap();
            [&folder, &inside].map(|folder| (only_admins(folder).unwrap(), only_admins_add(folder).unwrap()))
        };
        // Read and delete, as everywhere in the start menu. The second folder is always like that.
        assert_eq!(make("delete", "0x1300e9"), [(false, true), (false, true)]);
        // Whoever may delete the inner one and add another beside it has swapped it.
        assert_eq!(make("add", "0x1200ad"), [(false, false), (false, false)]);
        assert_eq!(make("read", "0x1200a9"), [(true, true), (false, true)]);
    }

    #[cfg(windows)]
    #[test]
    fn an_account_is_the_same_by_name_and_by_number() {
        // Without the values in the messages: who ran the tests is nobody's business.
        assert!(account().starts_with("S-1-5-"));
        assert!(sid_of(account()).is_some_and(|sid| sid == account()));
        assert!(sid_of(&std::env::var("USERNAME").unwrap()).is_some_and(|sid| sid == account()));
        assert!(sid_of("SYSTEM").is_some_and(|sid| sid == "S-1-5-18") && sid_of("").is_none());
    }

    /// Only for root, so in the system tests. A link in the middle of the chain belongs to somebody else.
    #[cfg(unix)]
    #[test]
    fn system_every_link_on_the_way_counts() {
        use std::os::unix::fs::{lchown, symlink};
        if !context::is_elevated() {
            return;
        }
        let folder = std::path::PathBuf::from(format!("/etc/the-cleaner-test-{}", crate::journal::new_run()));
        std::fs::create_dir(&folder).unwrap();
        let theirs = folder.join("theirs");
        std::fs::create_dir(&theirs).unwrap();
        lchown(&theirs, Some(12_345), None).unwrap();
        let [good, middle, bad] = [folder.join("good"), theirs.join("middle"), folder.join("bad")];
        symlink("/usr/bin/true", &good).unwrap();
        symlink("/usr/bin/true", &middle).unwrap();
        symlink("theirs/middle", &bad).unwrap();
        let answers = [&good, &middle, &bad].map(|path| only_admins(path).unwrap());
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(answers, [true, false, false], "both ends are fine, the middle is not");
    }
}
