//! Who owns a file or a task. A program without administrator rights cannot make them the owner of anything, so this
//! tells what it cannot have put there itself, whatever name it gave it.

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
    /// A user, or it cannot be told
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

    pub(super) fn of_file(file: &Path) -> Self {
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

    #[test]
    fn a_file_of_windows_is_told_from_one_of_the_user() {
        assert_eq!(Owner::of_file(Path::new(r"C:\Windows\System32\cmd.exe")), Owner::Windows);
        assert_eq!(Owner::of_file(Path::new(r"C:\Surely not here")), Owner::Other);
        let own = tempfile::tempdir().unwrap();
        // On the runners the tests have administrator rights, then their files belong to the administrators.
        assert_eq!(Owner::of_file(own.path()) == Owner::Admins, crate::context::is_elevated());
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
