//! Single lists of the registry: services, autostart, app paths, firewall rules and installed programs.

use super::key::Key;
use super::{Computer, Hit};
use crate::finding::Change;
use crate::orphans::command::{Missing, Probe, missing_file, missing_path, missing_program};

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
        let line = service.text("ImagePath")?;
        let missing = if is_shared(&line) {
            // Windows' own program is always there. What counts is the library it loads for the service.
            let settings = service.try_child("Parameters").ok()?;
            let library = settings.and_then(|key| key.text("ServiceDll")).or_else(|| service.text("ServiceDll"))?;
            missing_file(&library, &probe)?
        } else {
            missing_program(&line, &probe)?
        };
        Some(Hit::new(&name, missing, Change::ServiceGone { name: name.clone() }, true))
    };
    list.names().into_iter().filter_map(gone).collect()
}

/// Does the service run in `svchost.exe`, together with others?
fn is_shared(line: &str) -> bool {
    let program = line.split_whitespace().next().unwrap_or_default().trim_matches('"').to_lowercase();
    program.ends_with(r"\svchost.exe")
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
            if let Some(missing) = missing_program(&line, &probe) {
                hits.push(Hit::new(&name, missing, Change::RegValue { key: key.clone(), name: name.clone() }, admin));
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
            let Some(missing) = target.and_then(|target| missing_file(&target, &probe)) else { continue };
            let hit = Hit::new(&name, missing, Change::RegKey { key: format!(r"{key}\{name}") }, admin);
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
        let (title, missing) = dead_rule(&rule, &probe)?;
        Some(Hit::new(&title, missing, Change::RegValue { key: key.to_owned(), name: id }, true))
    };
    Key::open(key).map(|key| key.texts()).unwrap_or_default().into_iter().filter_map(gone).collect()
}

/// Title and missing program of a rule such as `v2.30|Action=Allow|Dir=In|App=C:\Old\app.exe|Name=Old|`. Only of one that
/// allows something: a rule that blocks does no harm, and somebody may want it back with the program.
fn dead_rule(rule: &str, probe: &dyn Probe) -> Option<(String, Missing)> {
    let field = |name: &str| rule.split('|').find_map(|part| part.strip_prefix(name));
    if field("Action=")? != "Allow" {
        return None;
    }
    let missing = missing_file(field("App=")?, probe)?;
    // Some names only say where the text is.
    let title = field("Name=").filter(|name| !name.starts_with('@')).unwrap_or_default();
    // A program often has several with the same name.
    let protocol = field("Protocol=").map(|number| match number {
        "6" => "TCP",
        "17" => "UDP",
        other => other,
    });
    let more: Vec<_> = [field("Dir="), protocol, field("LPort="), field("Profile=")].into_iter().flatten().collect();
    let title = if more.is_empty() { title.to_owned() } else { format!("{title} ({})", more.join(" ")) };
    Some((title.trim_start().to_owned(), missing))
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
            if let Some(missing) = gone_program(&|name| entry.text(name), &probe) {
                hits.push(Hit::new(&title, missing, Change::RegKey { key: format!(r"{key}\{name}") }, admin));
            }
        }
    }
    hits
}

/// The missing uninstaller and the missing program. A program without its uninstaller still works, so the entry has to
/// say where the program was (its folder or its picture), and that has to be gone as well.
fn gone_program(value: &dyn Fn(&str) -> Option<String>, probe: &dyn Probe) -> Option<Missing> {
    let mut missing = missing_program(&value("UninstallString")?, probe)?;
    // The folder too: a virus scanner may have taken only the file.
    let folder = |file: &str| missing_path(file.rsplit_once('\\')?.0, probe);
    missing.extend(folder(&missing[0])?);
    for name in ["QuietUninstallString", "ModifyPath"] {
        if let Some(line) = value(name) {
            missing.extend(missing_program(&line, probe)?);
        }
    }
    let mut known = false;
    for name in ["InstallLocation", "DisplayIcon"] {
        if let Some(text) = value(name) {
            let gone = missing_path(without_index(&text), probe)?;
            known |= !is_copy(&gone[0]) && (name == "InstallLocation" || folder(&gone[0]).is_some());
            missing.extend(gone);
        }
    }
    known.then_some(missing)
}

/// Lies this where installers keep a copy of themselves? It may have been cleaned away while the program stayed.
fn is_copy(path: &str) -> bool {
    let path = path.to_lowercase();
    [r"\package cache\", r"\installshield installation information\", r":\programdata\", r"\temp\", r"\downloads\"]
        .iter()
        .any(|folder| path.contains(folder))
}

/// `C:\App\app.exe,0` names a picture in the file.
pub fn without_index(icon: &str) -> &str {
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
        assert_eq!(found, Some(("Old Game (In TCP)".into(), vec![r"C:\Old Games\game.exe".into()])));
        let blocks = rule(r"C:\Old Games\game.exe").replace("Allow", "Block").replace("Dir=In", "Dir=Out");
        assert_eq!(dead_rule(&blocks, &fake()), None, "back again, the program would be free to go online");
        for app in ["System", r"C:\Here\app.exe", r"%SystemRoot%\system32\svchost.exe", r"%LOCALAPPDATA%\Old\x.exe"] {
            assert_eq!(dead_rule(&rule(app), &fake()), None, "{app}");
        }
        assert_eq!(dead_rule("v2.33|Action=Allow|Name=For all|", &fake()), None);
        let named = r"v2.33|Action=Allow|App=C:\Old\x.exe|Name=@C:\Old\x.dll,-1|";
        assert_eq!(dead_rule(named, &fake()), Some((String::new(), vec![r"C:\Old\x.exe".into()])));
    }

    #[test]
    fn a_listed_program_stays_as_long_as_anything_of_it_is_there() {
        let probe = fake();
        let gone = |values: &[(&str, &str)]| {
            let value = |name: &str| values.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned());
            gone_program(&value, &probe).is_some()
        };
        let old = ("UninstallString", r#""C:\Old App\unins000.exe""#);
        let place = ("InstallLocation", r"C:\Old App\");
        assert!(gone(&[old, place]) && gone(&[old, place, ("DisplayIcon", r"C:\Old App\app.exe,0")]));
        assert!(gone(&[old, ("DisplayIcon", r"C:\Old App\app.exe,0")]));
        assert!(!gone(&[old]), "nobody says where the program was");
        let icon = ("DisplayIcon", r"C:\Here\unins000.exe");
        assert!(!gone(&[("UninstallString", r"C:\Here\unins000.exe"), icon]), "only the uninstaller is missing");
        assert!(!gone(&[old, ("InstallLocation", r"C:\Here")]), "the program is there");
        assert!(!gone(&[old, place, ("DisplayIcon", r"C:\Here\app.exe,-1")]));
        assert!(!gone(&[old, place, ("QuietUninstallString", r#""C:\Here\app.exe" /S"#)]));
        assert!(!gone(&[old, place, ("ModifyPath", "MsiExec.exe /I{0}")]), "not clear");
        assert!(!gone(&[place]), "no uninstaller at all");
        // Setups keep a copy of themselves elsewhere, and sometimes only that is gone.
        for copy in [
            r"C:\Program Files (x86)\InstallShield Installation Information\{0}\setup.exe",
            r"C:\ProgramData\Package Cache\{0}\setup.exe",
        ] {
            let line = format!("\"{copy}\" -runfromtemp");
            assert!(
                !gone(&[("UninstallString", &line)]) && !gone(&[("UninstallString", &line), ("DisplayIcon", copy)])
            );
            assert!(gone(&[("UninstallString", &line), place]), "the program is gone as well");
        }
    }

    #[test]
    fn a_shared_service_counts_by_its_library() {
        assert!(
            is_shared(r"%SystemRoot%\system32\svchost.exe -k netsvcs -p")
                && is_shared(r"C:\Windows\SysWOW64\SVCHOST.EXE")
        );
        assert!(!is_shared(r"C:\Old\my-svchost.exe -k") && !is_shared(r"C:\Old\app.exe svchost.exe"));
    }

    #[test]
    fn only_accounts_without_a_password() {
        assert!(needs_no_password("LocalSystem") && needs_no_password(r"NT AUTHORITY\LocalService"));
        assert!(!needs_no_password(r".\somebody"));
    }
}
