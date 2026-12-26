//! Every kind of change on a real system: made through `sweep`, undone through the journal, then compared byte by
//! byte. Only on the throwaway machines of GitHub (`CLEANER_SYSTEM_TESTS=1`), never on somebody's computer. Everything
//! belongs to the tests and is gone afterwards.

use super::sweep;
use crate::finding::{Area, Change, Finding, Plan, Risk};
use crate::journal::{self, Journal};
use crate::progress::Progress;
use crate::text::{Text, t};
use std::fmt::Debug;

fn on_a_runner() -> bool {
    std::env::var("CLEANER_SYSTEM_TESTS").is_ok_and(|on| on == "1")
}

/// Makes the change, undoes it, and compares `state` before and after.
fn there_and_back<T: PartialEq + Debug>(change: Change, state: impl Fn() -> T) {
    let what = format!("{change:?}");
    let before = state();
    let text = t("", "");
    let plan = Plan::Changes(vec![change]);
    let finding = Finding::new("own:test", Area::System, Risk::Touchy, Text::same("Test"), text.clone(), text, plan);
    let _shared = journal::REAL.read();
    let unused = tempfile::tempdir().unwrap();
    let journal = Journal::new(unused.path().join("history"), true);

    let report = sweep(&[finding], &journal, &Progress::new());
    assert!(report.open.is_empty() && report.done.len() == 1, "{what}: {report:?}");
    assert_ne!(state(), before, "{what}: nothing changed");
    let run = journal.runs().into_iter().find(|run| run.run == report.run).expect("in the history");
    assert_eq!((run.undoable, run.entries.len(), run.undone), (1, 1, false), "{what}");
    assert_eq!((run.entries[0].backup, run.entries[0].undoable), (Some(1), 1), "{what}");

    let report = journal.undo(report.run);
    assert!(report.open.is_empty() && report.done.len() == 1, "{what}: {report:?}");
    assert_eq!(state(), before, "{what}: not as before");
    let run = journal.runs().into_iter().find(|run| run.run == report.run).expect("in the history");
    assert!(run.undone && run.admin == crate::context::is_elevated(), "{what}");
    assert_eq!((run.entries[0].backup, run.entries[0].undoable), (Some(1), 0), "{what}");
}

fn unique() -> String {
    format!("The Cleaner Test {}", journal::new_run())
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::finding::{RegData, Start};
    use crate::run::{Limits, run};
    use crate::sweep::registry::{self, SavedKey};
    use crate::sweep::{services, tasks};
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    fn text(kind: u32, text: &str) -> RegData {
        RegData { kind, data: format!("{text}\0").encode_utf16().flat_map(u16::to_le_bytes).collect() }
    }

    fn number(number: u32) -> RegData {
        RegData { kind: 4, data: number.to_le_bytes().to_vec() }
    }

    fn saved(key: &str, values: Vec<(&str, RegData)>) -> SavedKey {
        let values = values.into_iter().map(|(name, data)| (name.into(), data)).collect();
        SavedKey { key: key.into(), values, rights: None }
    }

    #[test]
    fn path_loses_a_folder_and_gets_it_back() {
        if !on_a_runner() {
            return;
        }
        let _turn = crate::speed::TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let places = [r"HKCU\Environment", r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment"];
        for key in places {
            let real = registry::value(key, "Path").unwrap();
            let longer = match &real {
                Some(path) => text(path.kind, &format!(r"{};C:\Surely Not Here", registry::text_of(path))),
                None => text(2, r"%USERPROFILE%\bin;C:\Surely Not Here"),
            };
            registry::set_value(key, "Path", &longer).unwrap();
            let after = text(longer.kind, registry::text_of(&longer).trim_end_matches(r";C:\Surely Not Here"));
            let change = Change::RegSet { key: key.into(), name: "Path".into(), before: Some(longer), after };
            there_and_back(change, || registry::value(key, "Path").unwrap());
            match real {
                Some(path) => registry::set_value(key, "Path", &path).unwrap(),
                None => registry::delete_value(key, "Path").unwrap(),
            }
        }
    }

    #[test]
    fn values_and_keys_of_the_computer() {
        if !on_a_runner() {
            return;
        }
        let name = unique();
        let run = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
        let approved = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        let firewall = r"HKLM\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
        let rule =
            format!(r"v2.31|Action=Allow|Active=FALSE|Dir=In|Protocol=6|App=C:\Surely Not Here\x.exe|Name={name}|");
        for (key, data) in [(run, text(1, r#""C:\Surely Not Here\x.exe""#)), (firewall, text(1, &rule))] {
            registry::set_value(key, &name, &data).unwrap();
            let change = Change::RegValue { key: key.into(), name: name.clone() };
            there_and_back(change, || registry::value(key, &name).unwrap());
            registry::delete_value(key, &name).unwrap();
        }
        let off = RegData { kind: 3, data: vec![3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8] };
        let change = Change::RegSet { key: approved.into(), name: name.clone(), before: None, after: off };
        there_and_back(change, || registry::value(approved, &name).unwrap());

        let key = format!(r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\{name}");
        let tree = [
            saved(&key, vec![("DisplayName", text(1, "Größe")), ("EstimatedSize", number(7))]),
            saved(&format!(r"{key}\Sub\Deep"), vec![("", RegData { kind: 3, data: (0..=255).collect() })]),
        ];
        registry::restore(&tree).unwrap();
        // One part with rights of its own. The state has those too, with the owner.
        registry::set_rules(&format!(r"{key}\Sub"), "D:P(A;OICI;KA;;;SY)(A;OICI;KA;;;BA)");
        // And the whole as Windows Installer leaves it: everybody has the right for links, which alone makes none.
        registry::set_rules(&key, "D:P(A;OICI;KA;;;SY)(A;OICI;KA;;;BA)(A;OICI;CCSWRPWPRC;;;WD)");
        there_and_back(Change::RegKey { key: key.clone() }, || registry::tree(&key).unwrap());

        // Everybody may write to one part, so somebody could put a link there while we are at work.
        registry::set_rules(&format!(r"{key}\Sub"), "D:P(A;OICI;KA;;;BA)(A;OICI;KRKW;;;BU)");
        let refused = crate::sweep::possible(&Change::RegKey { key: key.clone() }).unwrap_err();
        assert!(refused.en.contains("nobody else"), "{refused:?}");
        registry::set_rules(&format!(r"{key}\Sub"), "D:P(A;OICI;KA;;;BA)");
        registry::delete_tree(&registry::tree(&key).unwrap().unwrap()).unwrap();
        // Gone already is as wanted.
        assert_eq!(crate::sweep::possible(&Change::RegKey { key }), Ok(()));
    }

    /// What the service manager itself says about a service, in all its parts.
    fn asked(name: &str) -> Vec<String> {
        let sc = Path::new(r"C:\Windows\System32\sc.exe");
        let limits = Limits { timeout: Duration::from_secs(60), max_output: 64 * 1024 };
        ["qc", "qdescription", "qfailure", "qsidtype", "qprivs", "sdshow"]
            .map(|question| run(sc, &[question, name], limits, &AtomicBool::new(false)).unwrap().stdout)
            .to_vec()
    }

    #[test]
    fn a_service_is_switched_and_removed_and_comes_back_whole() {
        if !on_a_runner() {
            return;
        }
        let name = unique();
        let key = format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}");
        // Restart twice after a minute, then do nothing; as `ChangeServiceConfig2` stores it
        let failure = [86_400u32, 0, 0, 3, 20, 1, 60_000, 1, 60_000, 0, 0];
        let own = [
            saved(
                &key,
                vec![
                    ("Type", number(0x10)),
                    ("Start", number(2)),
                    ("ErrorControl", number(1)),
                    ("ImagePath", text(2, r#""%ProgramFiles%\Surely Not Here\x.exe" -service"#)),
                    ("DisplayName", text(1, "Größe & Co")),
                    ("ObjectName", text(1, r"NT AUTHORITY\LocalService")),
                    ("Description", text(1, "Belongs to a test")),
                    ("DelayedAutostart", number(1)),
                    ("DependOnService", text(7, "RpcSs\0EventLog\0")),
                    ("RequiredPrivileges", text(7, "SeChangeNotifyPrivilege\0")),
                    ("ServiceSidType", number(1)),
                    ("FailureActions", RegData { kind: 3, data: failure.map(u32::to_le_bytes).concat() }),
                ],
            ),
            saved(&format!(r"{key}\Parameters"), vec![("Port", number(7))]),
        ];
        services::restore(&name, &serde_json::to_string(&own).unwrap()).unwrap();
        assert_eq!(services::start(&name), Ok(Start::Delayed));
        // A password in it may be for administrators only.
        registry::set_rules(&key, "D:P(A;OICI;KA;;;SY)(A;OICI;KA;;;BA)");
        let before = asked(&name);
        assert!(before[0].contains("DELAYED") && before[2].contains("60000"), "{before:?}");

        let state = || (registry::tree(&key).unwrap(), asked(&name));
        for start in [Start::Auto, Start::Manual, Start::Disabled] {
            there_and_back(Change::Service { name: name.clone(), start }, state);
        }
        there_and_back(Change::ServiceGone { name: name.clone() }, state);

        // Nothing of it may stay when it cannot be restored whole.
        services::remove(&name).unwrap();
        assert!(services::restore(&name, r#"[{"key":"HKLM\\SOFTWARE\\Other","values":[]}]"#).is_err());
        assert_eq!(registry::tree(&key).unwrap(), None);
    }

    #[test]
    fn a_task_is_switched_and_removed_and_comes_back_whole() {
        if !on_a_runner() {
            return;
        }
        let system = "<UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel>";
        let users = "<GroupId>S-1-5-32-545</GroupId><RunLevel>LeastPrivilege</RunLevel>";
        let rights = "O:BAG:SYD:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FR;;;BU)";
        let named = format!("<SecurityDescriptor>{rights}</SecurityDescriptor>");
        // The usual rights, rights in the XML, and rights that someone set later
        for (principal, named, set) in [(users, "", ""), (system, named.as_str(), ""), (system, "", rights)] {
            let path = format!(r"\{}", unique());
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>{named}<Description>Größe &amp; Co</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Delay>PT5M</Delay></LogonTrigger></Triggers>
  <Principals><Principal id="Author">{principal}</Principal></Principals>
  <Settings><Enabled>true</Enabled><ExecutionTimeLimit>PT1H</ExecutionTimeLimit></Settings>
  <Actions Context="Author"><Exec>
    <Command>%ProgramFiles%\Surely Not Here\x.exe</Command><Arguments>--update</Arguments>
  </Exec></Actions>
</Task>"#
            );
            tasks::restore(&path, &serde_json::json!({ "xml": xml, "rights": set }).to_string()).unwrap();
            let state = || tasks::definition(&path);
            assert!(matches!(state(), Ok(Some(_))), "{:?}", state());
            there_and_back(Change::Task { path: path.clone(), on: false }, state);
            there_and_back(Change::TaskGone { path: path.clone() }, state);
            tasks::remove(&path).unwrap();
            assert!(tasks::is_on(&path).is_err());
        }
    }
}

#[cfg(unix)]
mod linux {
    use super::*;
    use crate::context;
    use crate::sweep::changes::{Backup, Keeper};
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    struct Nowhere;

    impl Keeper for Nowhere {
        fn saves(&self) -> bool {
            false
        }

        fn save(&mut self, _: &[Backup]) -> std::io::Result<()> {
            Ok(())
        }

        fn keep_only(&mut self, _: &[Backup]) {}
    }

    const ME: &str = "sweep::system_tests::linux::";

    fn call(program: &str, args: &[&str]) {
        let out = Command::new(program).args(args).output().unwrap();
        assert!(out.status.success(), "{program}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// Runs one of these tests again as root. The runners allow that without a password.
    fn as_root(test: &str) {
        let me = std::env::current_exe().unwrap();
        let out = Command::new("/usr/bin/sudo")
            .args(["-n", "/usr/bin/env", "CLEANER_SYSTEM_TESTS=1"])
            .args([me.to_str().unwrap(), "--exact", test, "--nocapture"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
    }

    /// Every link below a folder of units that belongs to the test, with its target.
    fn links(folder: &Path, stem: &str) -> Vec<(PathBuf, PathBuf)> {
        let mut found = Vec::new();
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            match fs::read_link(&path) {
                Ok(target) if format!("{} {}", path.display(), target.display()).contains(stem) => {
                    found.push((path, target));
                }
                _ if entry.file_type().unwrap().is_dir() => found.extend(links(&path, stem)),
                _ => {}
            }
        }
        found.sort();
        found
    }

    fn unit(folder: &Path, user: bool, target: &str) {
        let stem = unique().to_lowercase().replace(' ', "-");
        let [name, also] = ["", "-also"].map(|end| format!("{stem}{end}.service"));
        let scope = if user { "--user" } else { "--system" };
        fs::create_dir_all(folder).unwrap();
        // With the alias that everything has that talks over D-Bus, and with another unit it takes along
        let text =
            |rest: &str| format!("[Service]\nExecStart=/opt/surely-not-here/x\n\n[Install]\nWantedBy={target}\n{rest}");
        fs::write(folder.join(&name), text(&format!("Alias=dbus-org.{stem}.service\nAlso={also}\n"))).unwrap();
        fs::write(folder.join(&also), text("")).unwrap();
        call("/usr/bin/systemctl", &[scope, "daemon-reload"]);
        call("/usr/bin/systemctl", &[scope, "enable", &name]);
        assert_eq!(links(folder, &stem).len(), 3);
        let state = || links(folder, &stem);
        there_and_back(Change::Unit { name: name.clone(), user, on: false }, state);
        // Somebody has set one more by hand and removed a usual one.
        let own = folder.join("surely-not-a.target.wants");
        fs::create_dir_all(&own).unwrap();
        std::os::unix::fs::symlink(format!("../{name}"), own.join(&name)).unwrap();
        fs::remove_file(folder.join(format!("{target}.wants")).join(&also)).unwrap();
        call("/usr/bin/systemctl", &[scope, "daemon-reload"]);
        there_and_back(Change::Unit { name: name.clone(), user, on: false }, state);
        call("/usr/bin/systemctl", &[scope, "disable", &name]);
        there_and_back(Change::Unit { name: name.clone(), user, on: true }, state);

        // What a unit takes along has to be allowed too.
        fs::write(folder.join(&name), text("Also=sshd.service\n")).unwrap();
        call("/usr/bin/systemctl", &[scope, "daemon-reload"]);
        let off = Change::Unit { name: name.clone(), user, on: false };
        assert!(crate::sweep::possible(&off).unwrap_err().en.contains("sshd.service"));
        let _ = fs::remove_dir_all(&own);
        fs::remove_file(folder.join(&name)).unwrap();
        fs::remove_file(folder.join(&also)).unwrap();
        call("/usr/bin/systemctl", &[scope, "daemon-reload"]);
        linked_unit(folder, user);
    }

    /// Its file lies elsewhere. Then `systemctl disable` also takes out the link by which systemd knows the unit.
    fn linked_unit(folder: &Path, user: bool) {
        let stem = unique().to_lowercase().replace(' ', "-");
        let [name, service] = ["timer", "service"].map(|ending| format!("{stem}.{ending}"));
        let scope = if user { "--user" } else { "--system" };
        // Not in /tmp: systemd forgets links to there.
        let away = std::env::home_dir().unwrap().join(&stem);
        fs::create_dir(&away).unwrap();
        fs::write(away.join(&service), "[Service]\nExecStart=/opt/surely-not-here/x\n").unwrap();
        fs::write(away.join(&name), "[Timer]\nOnCalendar=yearly\n[Install]\nWantedBy=timers.target\n").unwrap();
        for file in [&service, &name] {
            call("/usr/bin/systemctl", &[scope, "link", away.join(file).to_str().unwrap()]);
        }
        let state = || links(folder, &stem);
        assert_eq!(state().len(), 2);
        let listed = || {
            let found = std::sync::Mutex::new(None);
            crate::background::list(&context::Context::new(), &|item| {
                if item.id.ends_with(&format!(":{name}")) {
                    *found.lock().unwrap() = Some((item.on, item.locked));
                }
            });
            found.into_inner().unwrap()
        };
        assert_eq!(listed(), Some((false, None)), "linked, but off");
        there_and_back(Change::Unit { name: name.clone(), user, on: true }, state);
        call("/usr/bin/systemctl", &[scope, "enable", &name]);
        assert_eq!((state().len(), listed()), (3, Some((true, None))));
        there_and_back(Change::Unit { name: name.clone(), user, on: false }, state);
        // Switched off for good, and on again without the history.
        crate::sweep::units::switch(&name, user, false).unwrap();
        assert_eq!((state().len(), listed()), (2, Some((false, None))));
        crate::sweep::units::switch(&name, user, true).unwrap();
        assert_eq!((state().len(), listed()), (3, Some((true, None))));
        call("/usr/bin/systemctl", &[scope, "disable", &name, &service]);
        fs::remove_dir_all(&away).unwrap();
        call("/usr/bin/systemctl", &[scope, "daemon-reload"]);
    }

    /// Packages switch the units of users on for all of them, where only root can remove the links.
    fn unit_for_everybody(own: &Path) {
        let folder = Path::new("/etc/systemd/user");
        let stem = unique().to_lowercase().replace(' ', "-");
        let [name, also] = ["service", "socket"].map(|ending| format!("{stem}.{ending}"));
        let root = |args: &[&str]| call("/usr/bin/sudo", &[&["-n"], args].concat());
        let unused = tempfile::tempdir().unwrap();
        let texts = [
            format!("[Service]\nExecStart=/opt/surely-not-here/x\n[Install]\nWantedBy=default.target\nAlso={also}\n"),
            format!("[Socket]\nListenStream=%t/{stem}\n[Install]\nWantedBy=sockets.target\n"),
        ];
        for (name, text) in [&name, &also].into_iter().zip(texts) {
            let file = unused.path().join(name);
            fs::write(&file, text).unwrap();
            root(&["/usr/bin/install", "-m644", file.to_str().unwrap(), folder.join(name).to_str().unwrap()]);
        }
        root(&["/usr/bin/systemctl", "--global", "enable", &name]);
        call("/usr/bin/systemctl", &["--user", "daemon-reload"]);
        let is = |unit: &str| {
            let out = Command::new("/usr/bin/systemctl").args(["--user", "is-enabled", unit]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let state = || (links(own, &stem), links(folder, &stem), is(&name), is(&also));
        assert_eq!((state().1.len(), is(&name), is(&also)), (2, "enabled".into(), "enabled".into()));
        there_and_back(Change::Unit { name: name.clone(), user: true, on: false }, state);

        // Switched off for good, both of them, and on again without the history.
        crate::sweep::units::switch(&name, true, false).unwrap();
        assert_eq!([is(&name), is(&also)], ["masked", "masked"]);
        there_and_back(Change::Unit { name: name.clone(), user: true, on: true }, state);
        crate::sweep::units::switch(&name, true, true).unwrap();
        assert_eq!((links(own, &stem).len(), is(&name), is(&also)), (0, "enabled".into(), "enabled".into()));

        // A file of the user has the place of the mask.
        fs::copy(folder.join(&name), own.join(&name)).unwrap();
        call("/usr/bin/systemctl", &["--user", "daemon-reload"]);
        let off = Change::Unit { name: name.clone(), user: true, on: false };
        assert!(crate::sweep::possible(&off).unwrap_err().en.contains("for all users"));
        fs::remove_file(own.join(&name)).unwrap();
        root(&["/usr/bin/systemctl", "--global", "disable", &name]);
        root(&["/usr/bin/rm", folder.join(&name).to_str().unwrap(), folder.join(&also).to_str().unwrap()]);
        call("/usr/bin/systemctl", &["--user", "daemon-reload"]);
    }

    #[test]
    fn a_unit_of_the_system() {
        if !on_a_runner() {
            return;
        }
        if !context::is_elevated() {
            return as_root(&format!("{ME}a_unit_of_the_system"));
        }
        unit(Path::new("/etc/systemd/system"), false, "multi-user.target");
    }

    #[test]
    fn a_unit_of_the_user() {
        if !on_a_runner() || context::is_elevated() {
            return;
        }
        let home = std::env::home_dir().unwrap();
        let id = fs::metadata("/proc/self").unwrap().uid();
        let place = format!("/run/user/{id}");
        if std::env::var("XDG_RUNTIME_DIR").is_ok_and(|dir| dir == place) {
            let own = home.join(".config/systemd/user");
            unit(&own, true, "default.target");
            return unit_for_everybody(&own);
        }
        // The runner has no session, so its own systemd has to be started first.
        call("/usr/bin/sudo", &["-n", "/usr/bin/loginctl", "enable-linger", &id.to_string()]);
        for _ in 0..100 {
            if Path::new(&place).join("bus").exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let out = Command::new(std::env::current_exe().unwrap())
            .env("XDG_RUNTIME_DIR", &place)
            .args(["--exact", &format!("{ME}a_unit_of_the_user"), "--nocapture"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn files_of_the_system() {
        if !on_a_runner() {
            return;
        }
        if !context::is_elevated() {
            return as_root(&format!("{ME}files_of_the_system"));
        }
        let folder = PathBuf::from("/etc").join(unique());
        fs::create_dir(&folder).unwrap();
        let (file, link) = (folder.join("a.conf"), folder.join("dead"));
        fs::write(&file, [0xFF, b'a']).unwrap();
        std::os::unix::fs::symlink("/opt/surely-not-here", &link).unwrap();
        there_and_back(Change::MoveFile { from: link.clone(), to: folder.join("away/dead") }, || {
            fs::read_link(&link).ok()
        });
        there_and_back(Change::MoveFile { from: file.clone(), to: folder.join("away/a") }, || fs::read(&file).ok());
        fs::write(&file, "old").unwrap();
        let change = Change::WriteText { path: file.clone(), before: Some("old".into()), after: "new".into() };
        there_and_back(change, || {
            let meta = fs::metadata(&file).unwrap();
            (fs::read(&file).unwrap(), meta.mode(), meta.uid())
        });
        fs::remove_dir_all(&folder).unwrap();

        // Where a user can write, root changes nothing.
        let theirs = tempfile::tempdir().unwrap();
        call("/usr/bin/chown", &["nobody", theirs.path().to_str().unwrap()]);
        let change = Change::WriteText { path: theirs.path().join("a"), before: None, after: "x".into() };
        let outcome = crate::sweep::changes::apply_all(&[change], &mut Nowhere);
        assert!(outcome.count == 0 && outcome.open.is_some());
    }

    #[test]
    fn the_folder_for_backups() {
        if on_a_runner() && !context::is_elevated() {
            as_root("journal::tests::system_backups_of_administrators_are_out_of_reach_for_users");
            as_root("sweep::rights::tests::system_every_link_on_the_way_counts");
        }
    }
}
