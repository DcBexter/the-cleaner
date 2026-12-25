//! Single lists of the registry: services, autostart, app paths, firewall rules and installed programs.

use super::key::Key;
use super::{Computer, Hit};
use crate::finding::Change;
use crate::orphans::command::{Presence, Probe, missing_path, missing_program};
use std::path::Path;

/// The key for both kinds of programs, 64 and 32 bit, for the computer and for this user.
fn views(rest: &str) -> [(String, bool); 4] {
    [
        (format!(r"HKLM\SOFTWARE\{rest}"), true),
        (format!(r"HKLM\SOFTWARE\WOW6432Node\{rest}"), true),
        (format!(r"HKCU\Software\{rest}"), false),
        (format!(r"HKCU\Software\WOW6432Node\{rest}"), false),
    ]
}

pub fn services(computer: &Computer) -> Vec<Hit> {
    /// Programs with a process of their own or a shared one. Without this bit it is a driver.
    const WIN32: u32 = 0x30;
    /// A copy Windows makes for every user that signs in
    const INSTANCE: u32 = 0x80;
    let probe = computer.probe(true);
    let Some(list) = Key::open(r"HKLM\SYSTEM\CurrentControlSet\Services") else { return Vec::new() };
    let gone = |name: String| {
        let service = list.child(&name)?;
        let kind = service.number("Type")?;
        if kind & WIN32 == 0 || kind & INSTANCE != 0 || service.number("DeleteFlag").is_some() {
            return None;
        }
        // Windows keeps the password of an account and gives it to nobody. Such a service could not come back.
        if !service.text("ObjectName").is_none_or(|account| needs_no_password(&account)) {
            return None;
        }
        let program = missing_program(&service.text("ImagePath")?, &probe)?;
        Some(Hit::new(&name, &program, Change::ServiceGone { name: name.clone() }, true))
    };
    list.names().into_iter().filter_map(gone).collect()
}

fn needs_no_password(account: &str) -> bool {
    let account = account.to_lowercase();
    account == "localsystem" || account.starts_with(r"nt authority\") || account.starts_with(r"nt service\")
}

pub fn autostart(computer: &Computer) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (key, admin) in views(r"Microsoft\Windows\CurrentVersion\Run") {
        let probe = computer.probe(admin);
        for (name, line) in Key::open(&key).map(|key| key.texts()).unwrap_or_default() {
            if let Some(program) = missing_program(&line, &probe) {
                hits.push(Hit::new(&name, &program, Change::RegValue { key: key.clone(), name: name.clone() }, admin));
            }
        }
    }
    hits
}

pub fn app_paths(computer: &Computer) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    for (key, admin) in views(r"Microsoft\Windows\CurrentVersion\App Paths") {
        let probe = computer.probe(admin);
        let Some(list) = Key::open(&key) else { continue };
        for name in list.names() {
            let target = list.child(&name).and_then(|entry| entry.text(""));
            let Some(program) = target.and_then(|target| missing_path(&target, &probe)) else { continue };
            let hit = Hit::new(&name, &program, Change::RegKey { key: format!(r"{key}\{name}") }, admin);
            // Both views show the same key here.
            if !hits.iter().any(|h| h.admin == admin && h.label == hit.label) {
                hits.push(hit);
            }
        }
    }
    hits
}

pub fn firewall(computer: &Computer) -> Vec<Hit> {
    let key = r"HKLM\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
    let probe = computer.probe(true);
    let gone = |(id, rule): (String, String)| {
        let (title, program) = dead_rule(&rule, &probe)?;
        Some(Hit::new(&title, &program, Change::RegValue { key: key.to_owned(), name: id }, true))
    };
    Key::open(key).map(|key| key.texts()).unwrap_or_default().into_iter().filter_map(gone).collect()
}

/// Title and missing program of a rule such as `v2.30|Action=Allow|Dir=In|App=C:\Old\app.exe|Name=Old|`.
fn dead_rule(rule: &str, probe: &dyn Probe) -> Option<(String, String)> {
    let field = |name: &str| rule.split('|').find_map(|part| part.strip_prefix(name));
    let program = missing_path(field("App=")?, probe)?;
    // Some names only say where the text is.
    let title = field("Name=").filter(|name| !name.starts_with('@')).unwrap_or_default();
    Some((title.to_owned(), program))
}

pub fn uninstall(computer: &Computer) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (key, admin) in views(r"Microsoft\Windows\CurrentVersion\Uninstall") {
        let probe = computer.probe(admin);
        let Some(list) = Key::open(&key) else { continue };
        for name in list.names() {
            let Some(entry) = list.child(&name) else { continue };
            // Hidden parts of a larger program, and programs that Windows Installer takes care of
            if ["SystemComponent", "WindowsInstaller"].iter().any(|flag| entry.number(flag) == Some(1)) {
                continue;
            }
            let Some(title) = entry.text("DisplayName") else { continue };
            if let Some(program) = gone_program(&|name| entry.text(name), &probe) {
                hits.push(Hit::new(&title, &program, Change::RegKey { key: format!(r"{key}\{name}") }, admin));
            }
        }
    }
    hits
}

/// The missing uninstaller, when nothing else says that the program is still there. A program without its uninstaller
/// still works, so its folder has to be gone as well.
fn gone_program(value: &dyn Fn(&str) -> Option<String>, probe: &dyn Probe) -> Option<String> {
    let uninstaller = missing_program(&value("UninstallString")?, probe)?;
    // Only a copy of the setup. It may have been cleaned away while the program stayed.
    if uninstaller.to_lowercase().contains(r"\package cache\") {
        return None;
    }
    let folder = Path::new(&uninstaller).parent()?.to_str()?;
    let program = |name: &str| value(name).is_none_or(|line| missing_program(&line, probe).is_some());
    let path = |name: &str| value(name).is_none_or(|text| missing_path(without_index(&text), probe).is_some());
    let gone = probe.look(folder) == Presence::Missing
        && program("QuietUninstallString")
        && program("ModifyPath")
        && path("InstallLocation")
        && path("DisplayIcon");
    gone.then_some(uninstaller)
}

/// `C:\App\app.exe,0` names a picture in the file.
fn without_index(icon: &str) -> &str {
    match icon.rsplit_once(',') {
        Some((file, index)) if index.trim().parse::<i32>().is_ok() => file,
        _ => icon,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orphans::command::fake;

    #[test]
    fn a_firewall_rule_goes_with_its_program() {
        let rule = |app: &str| format!("v2.33|Action=Allow|Active=TRUE|Dir=In|Protocol=6|App={app}|Name=Old Game|");
        let found = dead_rule(&rule(r"C:\Old Games\game.exe"), &fake());
        assert_eq!(found, Some(("Old Game".into(), r"C:\Old Games\game.exe".into())));
        for app in ["System", r"C:\Here\app.exe", r"%SystemRoot%\system32\svchost.exe", r"%LOCALAPPDATA%\Old\x.exe"] {
            assert_eq!(dead_rule(&rule(app), &fake()), None, "{app}");
        }
        assert_eq!(dead_rule("v2.33|Action=Allow|Name=For all|", &fake()), None);
        let named = r"v2.33|App=C:\Old\x.exe|Name=@C:\Old\x.dll,-1|";
        assert_eq!(dead_rule(named, &fake()), Some((String::new(), r"C:\Old\x.exe".into())));
    }

    #[test]
    fn a_listed_program_stays_as_long_as_anything_of_it_is_there() {
        let probe = fake();
        let gone = |values: &[(&str, &str)]| {
            let value = |name: &str| values.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned());
            gone_program(&value, &probe).is_some()
        };
        let old = ("UninstallString", r#""C:\Old App\unins000.exe""#);
        assert!(gone(&[old]));
        assert!(gone(&[old, ("InstallLocation", r"C:\Old App\"), ("DisplayIcon", r"C:\Old App\app.exe,0")]));
        assert!(!gone(&[old, ("InstallLocation", r"C:\Here")]), "the program is there");
        assert!(!gone(&[old, ("DisplayIcon", r"C:\Here\app.exe,-1")]));
        assert!(!gone(&[old, ("QuietUninstallString", r#""C:\Here\app.exe" /S"#)]));
        assert!(!gone(&[old, ("ModifyPath", "MsiExec.exe /I{0}")]), "not clear");
        assert!(!gone(&[("UninstallString", r"C:\Here\unins000.exe")]), "only the uninstaller is missing");
        assert!(!gone(&[("UninstallString", r#""C:\ProgramData\Package Cache\{0}\setup.exe" /uninstall"#)]));
        assert!(!gone(&[("InstallLocation", r"C:\Old App")]), "no uninstaller at all");
    }

    #[test]
    fn only_accounts_without_a_password() {
        assert!(needs_no_password("LocalSystem") && needs_no_password(r"NT AUTHORITY\LocalService"));
        assert!(!needs_no_password(r".\somebody"));
    }
}
