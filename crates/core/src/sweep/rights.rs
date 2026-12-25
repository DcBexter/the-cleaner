//! Who else could change a program or a folder? With administrator rights we start, write and restore only what nobody
//! without them can swap: otherwise any program of the user could borrow our rights.

use std::io;
use std::path::Path;

/// May only administrators change this file or folder, swap it, or put something next to the file? Asked for the place
/// itself and everything above it. A link on the way counts as no.
pub(crate) fn only_admins(path: &Path) -> io::Result<bool> {
    if !path.is_absolute() {
        return Ok(false);
    }
    // Next to a program a library could be planted, so its folder is checked as strictly as the program.
    let strict = if std::fs::metadata(path)?.is_dir() { 1 } else { 2 };
    sys::only_admins(path, strict)
}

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

    pub(super) fn only_admins(path: &Path, strict: usize) -> io::Result<bool> {
        // The way as it is written and the real one: /bin is a link on most systems, and the link has to be root's too.
        let real = fs::canonicalize(path)?;
        for way in [path, real.as_path()] {
            for (level, place) in way.ancestors().enumerate() {
                let meta = fs::symlink_metadata(place)?;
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
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_ELEVATION_TYPE, TOKEN_QUERY,
        TOKEN_USER, TokenElevationType, TokenElevationTypeDefault, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{CreateDirectoryW, GetLongPathNameW};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{PCWSTR, PWSTR};

    /// SYSTEM, the administrators, and the installer of Windows
    const ADMINS: [&str; 3] =
        ["S-1-5-18", "S-1-5-32-544", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"];
    /// Delete, change the rights, take over, everything (generic), and delete what is inside
    const SWAP: u32 = 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x40;
    /// Write or add files, append or add folders, write (generic)
    const WRITE: u32 = SWAP | 0x2 | 0x4 | 0x4000_0000;
    const INHERIT_ONLY: u8 = 0x8;

    pub(super) fn only_admins(path: &Path, strict: usize) -> io::Result<bool> {
        let real = fs::canonicalize(path)?;
        // A share belongs to someone else, whatever it says.
        if !places::same(&long(path)?, &real) || real.to_string_lossy().to_lowercase().starts_with(r"\\?\unc\") {
            return Ok(false);
        }
        for (level, place) in real.ancestors().enumerate() {
            if !closed(place, if level < strict { WRITE } else { SWAP })? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Without the short names of DOS (`RUNNER~1`). Links stay links.
    fn long(path: &Path) -> io::Result<PathBuf> {
        let short = wide(path);
        let mut buf = vec![0u16; 32_768];
        // SAFETY: `short` ends with zero, `buf` is passed with its length.
        let len = unsafe { GetLongPathNameW(PCWSTR(short.as_ptr()), Some(&mut buf)) } as usize;
        if len == 0 || len > buf.len() {
            return Err(io::Error::last_os_error());
        }
        Ok(OsString::from_wide(&buf[..len]).into())
    }

    /// Does the owner count as administrator, and does nobody else have one of these rights here?
    fn closed(place: &Path, rights: u32) -> io::Result<bool> {
        let name = wide(place);
        let (mut owner, mut acl, mut descriptor) =
            (PSID::default(), std::ptr::null_mut::<ACL>(), PSECURITY_DESCRIPTOR::default());
        // SAFETY: `name` ends with zero, the three pointers are valid memory for the results.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(name.as_ptr()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                Some(&mut acl),
                None,
                &mut descriptor,
            )
        };
        rc.ok().map_err(io::Error::other)?;
        let _free = Local(descriptor.0);
        // Without a list everybody may do everything.
        if acl.is_null() || !trusted(owner) {
            return Ok(false);
        }
        // SAFETY: Windows returned this list, it lives as long as `descriptor`.
        let count = unsafe { (*acl).AceCount };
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

    fn trusted(sid: PSID) -> bool {
        sid_text(sid).is_some_and(|sid| ADMINS.contains(&sid.as_str()) || own_admin() == Some(sid.as_str()))
    }

    fn sid_text(sid: PSID) -> Option<String> {
        let mut text = PWSTR::null();
        // SAFETY: `sid` points to a SID of Windows, `text` is valid memory for the result.
        unsafe { ConvertSidToStringSidW(sid, &mut text) }.ok()?;
        let _free = Local(text.0.cast());
        // SAFETY: Windows returned a text that ends with zero.
        unsafe { text.to_string() }.ok()
    }

    /// The account of this process, if it always has administrator rights: the built-in administrator, or Windows
    /// without the question. Then every program it starts has them, and there is nothing to protect from it.
    fn own_admin() -> Option<&'static str> {
        static OWN: OnceLock<Option<String>> = OnceLock::new();
        OWN.get_or_init(|| {
            if !crate::context::is_elevated() {
                return None;
            }
            let mut token = HANDLE::default();
            // SAFETY: the pseudo handle of this process is always valid, `token` is valid memory for the result.
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
            let _close = Token(token);
            let mut kind = TOKEN_ELEVATION_TYPE::default();
            let mut len = 0;
            let size = size_of::<TOKEN_ELEVATION_TYPE>() as u32;
            // SAFETY: `kind` is valid memory of the size that is passed.
            unsafe {
                GetTokenInformation(token, TokenElevationType, Some((&raw mut kind).cast()), size, &mut len).ok()?
            };
            if kind != TokenElevationTypeDefault {
                return None;
            }
            // u64, so the structure at the start is aligned
            let mut user = [0u64; 32];
            // SAFETY: `user` is valid memory of the size that is passed, larger than any SID needs.
            unsafe {
                let size = size_of_val(&user) as u32;
                GetTokenInformation(token, TokenUser, Some(user.as_mut_ptr().cast()), size, &mut len).ok()?
            };
            // SAFETY: the call above filled in this structure, its SID points into `user`.
            sid_text(unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid })
        })
        .as_deref()
    }

    pub(super) fn admin_folder(path: &Path, readable: bool) -> io::Result<()> {
        // Owned by the administrators, nothing inherited. Users: names in every folder, files only when `readable`.
        let users = if readable { "OICI" } else { "CI" };
        let rules = format!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;{users};0x1200a9;;;BU)");
        let (name, rules) = (wide(path), wide(Path::new(&rules)));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `rules` ends with zero, `descriptor` is valid memory for the result.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(rules.as_ptr()),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .map_err(io::Error::other)?;
        let _free = Local(descriptor.0);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: `name` ends with zero, `attributes` and what it points to live during the call.
        unsafe { CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&attributes)) }.map_err(super::io_error)
    }

    /// Memory that Windows wants back with LocalFree.
    struct Local(*mut c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: the pointer comes from a call that documents LocalFree, and is freed only here.
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0))) };
        }
    }

    struct Token(HANDLE);

    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: the token is ours and closed only here.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }
}

/// An error of the `windows` crate as one of the standard library, so its kind can be asked.
#[cfg(windows)]
pub(super) fn io_error(error: windows::core::Error) -> io::Error {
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
}
