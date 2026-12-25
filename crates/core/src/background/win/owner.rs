//! Who owns a file or a task. A program without administrator rights cannot make them the owner of anything, so this
//! tells what it cannot have put there itself, whatever name it gave it.

use crate::sweep::rights;
use std::path::Path;
use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows::core::{HSTRING, PWSTR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owner {
    /// The installer of Windows itself. Setup programs of others are only administrators.
    Windows,
    Admins,
    /// A user, or others may change it, or it cannot be told
    Other,
}

impl Owner {
    fn of(sid: &str) -> Self {
        match sid {
            "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464" => Self::Windows,
            // The administrators and the system. The short forms stand in the text of the rights.
            "BA" | "S-1-5-32-544" | "SY" | "S-1-5-18" => Self::Admins,
            _ => Self::Other,
        }
    }

    /// Some setup programs let everybody write into their folder. Then the owner says nothing: a file keeps him when
    /// somebody else fills it with something new. Windows itself leaves none of its files open.
    pub(super) fn of_file(file: &Path) -> Self {
        match Self::named(file) {
            Self::Admins if !rights::only_admins(file).unwrap_or(false) => Self::Other,
            owner => owner,
        }
    }

    /// The owner alone, whoever else may write there.
    pub(super) fn named(file: &Path) -> Self {
        let name = HSTRING::from(file);
        let mut owner = PSID::default();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let mut text = PWSTR::null();
        // SAFETY: `name` lives during the calls, the others are valid memory for results. `owner` points into the
        // descriptor. Descriptor and text belong to us, are copied before, and given back once. Null is allowed there.
        unsafe {
            let asked = GetNamedSecurityInfoW(
                &name,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                None,
                None,
                &mut descriptor,
            );
            let read = asked == ERROR_SUCCESS && ConvertSidToStringSidW(owner, &mut text).is_ok();
            let sid = if read { text.to_string().unwrap_or_default() } else { String::new() };
            LocalFree(Some(HLOCAL(text.0.cast())));
            LocalFree(Some(HLOCAL(descriptor.0)));
            Self::of(&sid)
        }
    }

    /// From the text form of rights: `O:BAG:SYD:(…)`. The letter before the next colon starts the next part.
    pub(super) fn of_rights(rights: &str) -> Self {
        let owner = rights.strip_prefix("O:").and_then(|rest| rest.split_once(':')).map(|(owner, _)| owner);
        Self::of(owner.and_then(|owner| owner.get(..owner.len().saturating_sub(1))).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::is_elevated;
    use crate::run::{Limits, run};
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    #[test]
    fn a_file_of_windows_is_told_from_one_of_the_user() {
        assert_eq!(Owner::of_file(Path::new(r"C:\Windows\System32\cmd.exe")), Owner::Windows);
        assert_eq!(Owner::of_file(Path::new(r"C:\Surely not here")), Owner::Other);
        // With administrator rights Windows decides whether a new file belongs to the user or to all administrators.
        let own = tempfile::tempdir().unwrap();
        let owner = Owner::of_file(own.path());
        assert!(owner == Owner::Other || (owner == Owner::Admins && is_elevated()), "{owner:?}");
    }

    /// As in the folders of some games. Only administrators can give a file away, so this needs a runner of GitHub.
    #[test]
    fn a_file_of_administrators_that_everybody_may_write_proves_nothing() {
        if !is_elevated() {
            return;
        }
        let folder = rights::test_dir();
        let file = tempfile::NamedTempFile::new_in(folder.path()).unwrap().into_temp_path();
        let icacls = |args: &[&str]| {
            let limits = Limits { timeout: Duration::from_secs(60), max_output: 64 * 1024 };
            let args = [&[file.to_str().unwrap()], args].concat();
            let out =
                run(Path::new(r"C:\Windows\System32\icacls.exe"), &args, limits, &AtomicBool::new(false)).unwrap();
            assert!(out.success(), "{}", out.stdout);
        };
        icacls(&["/setowner", "*S-1-5-32-544"]);
        icacls(&["/inheritance:r", "/grant", "*S-1-5-32-544:F"]);
        assert_eq!(Owner::of_file(&file), Owner::Admins);
        icacls(&["/grant", "*S-1-5-32-545:M"]);
        assert_eq!((Owner::named(&file), Owner::of_file(&file)), (Owner::Admins, Owner::Other));
    }

    #[test]
    fn the_owner_stands_first_in_the_rights() {
        assert_eq!(Owner::of_rights("O:BAG:SYD:(A;;FA;;;WD)"), Owner::Admins);
        assert_eq!(Owner::of_rights("O:SYD:(A;;FA;;;BA)"), Owner::Admins);
        assert_eq!(Owner::of_rights("O:S-1-5-21-1-2-3-1001G:BAD:(A;;FA;;;BA)"), Owner::Other);
        for odd in ["", "O:", "O::", "G:BA", "D:(A;;FA;;;BA)"] {
            assert_eq!(Owner::of_rights(odd), Owner::Other, "{odd}");
        }
    }
}
