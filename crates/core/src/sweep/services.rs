//! Windows services, through the service manager. Reading goes through the registry, where the service manager keeps
//! everything: so a removed service comes back with all it had, down to the last byte.

#[cfg(not(windows))]
pub(super) use none::{definition, remove, restore, set_start, start};
#[cfg(windows)]
pub(super) use win::{definition, program_is_missing, remove, restore, set_start, start};

/// What Windows needs to start, to sign in, to be safe and to be reached. Never switched off, never removed.
#[cfg(any(windows, test))]
const NEVER: &[&str] = &[
    // Heart
    "rpcss",
    "rpceptmapper",
    "dcomlaunch",
    "lsm",
    "samss",
    "gpsvc",
    "profsvc",
    "schedule",
    "eventlog",
    "eventsystem",
    "sens",
    "systemeventsbroker",
    "brokerinfrastructure",
    "coremessagingregistrar",
    "staterepository",
    "usermanager",
    "timebrokersvc",
    "plugplay",
    "power",
    "winmgmt",
    "trustedinstaller",
    "msiserver",
    "vss",
    "swprv",
    // Safety
    "cryptsvc",
    "keyiso",
    "vaultsvc",
    "ngcsvc",
    "ngcctnrsvc",
    "bfe",
    "mpssvc",
    "windefend",
    "wdnissvc",
    "mdcoresvc",
    "sense",
    "wscsvc",
    "securityhealthservice",
    "sgrmbroker",
    "webthreatdefsvc",
    "wuauserv",
    "usosvc",
    "waasmedicsvc",
    "bdesvc",
    "efs",
    "appidsvc",
    "appinfo",
    "sppsvc",
    // Network and access from outside
    "dhcp",
    "dnscache",
    "nsi",
    "nlasvc",
    "netprofm",
    "netman",
    "netsetupsvc",
    "wcmsvc",
    "wlansvc",
    "wwansvc",
    "dot3svc",
    "eaphost",
    "winhttpautoproxysvc",
    "lanmanworkstation",
    "netlogon",
    "termservice",
    "sshd",
    // Input, sound and picture
    "hidserv",
    "tabletinputservice",
    "textinputmanagementservice",
    "audiosrv",
    "audioendpointbuilder",
    "dispbrokerdesktopsvc",
    // Apps
    "appxsvc",
    "clipsvc",
    "tokenbroker",
    "camsvc",
    "appreadiness",
];

#[cfg(any(windows, test))]
fn is_needed(name: &str) -> bool {
    NEVER.iter().any(|needed| needed.eq_ignore_ascii_case(name))
}

#[cfg(not(windows))]
mod none {
    use crate::finding::Start;
    use crate::text::{Text, t};

    fn no_services() -> Text {
        t("Diese Dienste gibt es nur unter Windows", "Only Windows has these services")
    }

    pub(crate) fn start(_name: &str) -> Result<Start, Text> {
        Err(no_services())
    }

    pub(crate) fn set_start(_name: &str, _start: Start) -> Result<(), Text> {
        Err(no_services())
    }

    pub(crate) fn definition(_name: &str) -> Result<String, Text> {
        Err(no_services())
    }

    pub(crate) fn remove(_name: &str) -> Result<(), Text> {
        Err(no_services())
    }

    pub(crate) fn restore(_name: &str, _definition: &str) -> Result<(), Text> {
        Err(no_services())
    }
}

#[cfg(windows)]
mod win {
    use super::is_needed;
    use crate::finding::{RegData, Start};
    use crate::sweep::failed;
    use crate::sweep::registry::{self, SavedKey, text_of};
    use crate::text::{Text, t};
    use std::fs;
    use std::io::ErrorKind;
    use std::path::Path;
    use std::thread;
    use std::time::Duration;
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SERVICE_EXISTS, ERROR_SERVICE_MARKED_FOR_DELETE};
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
    use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
    use windows::Win32::System::Services::{
        ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, CreateServiceW, DeleteService,
        ENUM_SERVICE_STATUSW, ENUM_SERVICE_TYPE, EnumDependentServicesW, OpenSCManagerW, OpenServiceW,
        QueryServiceStatus, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SERVICE_ALL_ACCESS,
        SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
        SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DEMAND_START, SERVICE_DISABLED, SERVICE_ENUMERATE_DEPENDENTS,
        SERVICE_ERROR, SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS, SERVICE_START_TYPE, SERVICE_STATE_ALL, SERVICE_STATUS,
        SERVICE_STOPPED, SetServiceObjectSecurity,
    };
    use windows::core::PCWSTR;

    /// The right to delete an object, the same for all kinds
    const DELETE: u32 = 0x1_0000;
    /// Kernel, file system, adapter and recognizer: drivers, no services
    const DRIVERS: u32 = 0xF;
    /// The copy of a service for one signed-in user. Only its template can be changed for good.
    const COPY: u32 = 0x80;

    /// An open service or the service manager itself, closed when it goes out of scope.
    struct Handle(SC_HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle comes from the service manager and is closed only here.
            let _ = unsafe { CloseServiceHandle(self.0) };
        }
    }

    fn manager(access: u32) -> Result<Handle, Text> {
        // SAFETY: no names means this computer and its usual list.
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) }.map(Handle).map_err(|e| failed(&e))
    }

    fn open(name: &str, access: u32) -> Result<Handle, Text> {
        let manager = manager(SC_MANAGER_CONNECT)?;
        let name = wide(name);
        // SAFETY: `name` ends with zero and lives during the call, `manager` is open.
        unsafe { OpenServiceW(manager.0, PCWSTR(name.as_ptr()), access) }.map(Handle).map_err(|e| failed(&e))
    }

    fn key(name: &str) -> Result<String, Text> {
        // The name becomes part of a path in the registry.
        if name.is_empty() || name.contains(['\\', '/', '\0']) {
            return Err(t("Kein Name eines Dienstes", "Not the name of a service"));
        }
        Ok(format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}"))
    }

    fn number(data: Option<&RegData>) -> Option<u32> {
        data.and_then(|data| Some(u32::from_le_bytes(data.data.as_slice().try_into().ok()?)))
    }

    /// Is this a service we may change at all?
    fn check(name: &str) -> Result<(), Text> {
        let key = key(name)?;
        let read = |value: &str| Ok::<_, Text>(number(registry::value(&key, value)?.as_ref()));
        let gone = || t(&format!("Den Dienst {name} gibt es nicht"), &format!("There is no service {name}"));
        let kind = read("Type")?.ok_or_else(gone)?;
        let refused = |de: &str, en: &str| Err(t(&format!("{name} {de}"), &format!("{name} {en}")));
        if kind & DRIVERS != 0 {
            return refused("ist ein Treiber und bleibt, wie er ist", "is a driver and stays as it is");
        }
        if kind & COPY != 0 {
            return refused("ist nur die Kopie für einen Benutzer", "is only the copy for one user");
        }
        if read("DeleteFlag")?.is_some() {
            // Saved like this, it would come back only to go again at the next start.
            return refused(
                "wird schon entfernt, das endet mit dem nächsten Neustart",
                "is being removed already, that ends with the next restart",
            );
        }
        if is_needed(name) || read("LaunchProtected")?.unwrap_or(0) != 0 {
            return refused(
                "braucht Windows, der Dienst bleibt, wie er ist",
                "is needed by Windows and stays as it is",
            );
        }
        Ok(())
    }

    pub(crate) fn start(name: &str) -> Result<Start, Text> {
        let key = key(name)?;
        let read = |value: &str| Ok::<_, Text>(number(registry::value(&key, value)?.as_ref()));
        match read("Start")? {
            Some(2) if read("DelayedAutostart")?.unwrap_or(0) != 0 => Ok(Start::Delayed),
            Some(2) => Ok(Start::Auto),
            Some(3) => Ok(Start::Manual),
            Some(4) => Ok(Start::Disabled),
            Some(_) => Err(t(&format!("{name} ist ein Treiber"), &format!("{name} is a driver"))),
            None => Err(t(&format!("Den Dienst {name} gibt es nicht"), &format!("There is no service {name}"))),
        }
    }

    pub(crate) fn set_start(name: &str, start: Start) -> Result<(), Text> {
        check(name)?;
        if start == Start::Disabled {
            // Started on demand they would fail from now on. "Manual" does no harm to them.
            if let Some(other) = needed_by(name)? {
                return Err(t(&format!("{other} braucht {name}"), &format!("{other} needs {name}")));
            }
        }
        let service = open(name, SERVICE_CHANGE_CONFIG)?;
        let kind = match start {
            Start::Auto | Start::Delayed => SERVICE_AUTO_START,
            Start::Manual => SERVICE_DEMAND_START,
            Start::Disabled => SERVICE_DISABLED,
        };
        change(&service, kind)?;
        let delayed = number(registry::value(&key(name)?, "DelayedAutostart")?.as_ref()).unwrap_or(0) != 0;
        // Only asked for when it differs, so undoing leaves no value that was not there. Otherwise it means nothing.
        if kind == SERVICE_AUTO_START && delayed != (start == Start::Delayed) {
            delay(&service, start == Start::Delayed)?;
        }
        Ok(())
    }

    fn change(service: &Handle, start: SERVICE_START_TYPE) -> Result<(), Text> {
        // SAFETY: `service` is open for changes. Everything besides the start says "no change".
        unsafe {
            ChangeServiceConfigW(
                service.0,
                ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
                start,
                SERVICE_ERROR(SERVICE_NO_CHANGE),
                PCWSTR::null(),
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                PCWSTR::null(),
                PCWSTR::null(),
                PCWSTR::null(),
            )
        }
        .map_err(|e| failed(&e))
    }

    fn delay(service: &Handle, on: bool) -> Result<(), Text> {
        let info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: on.into() };
        // SAFETY: `info` is the structure that belongs to this level and lives during the call.
        unsafe {
            ChangeServiceConfig2W(service.0, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some((&raw const info).cast()))
        }
        .map_err(|e| failed(&e))
    }

    /// A service that is not switched off and cannot start without this one.
    fn needed_by(name: &str) -> Result<Option<String>, Text> {
        let service = open(name, SERVICE_ENUMERATE_DEPENDENTS)?;
        let (mut bytes, mut count) = (0, 0);
        // SAFETY: without a buffer the call only says how many bytes it needs.
        let asked = unsafe { EnumDependentServicesW(service.0, SERVICE_STATE_ALL, None, 0, &mut bytes, &mut count) };
        match asked {
            Ok(()) => return Ok(None),
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => {}
            Err(e) => return Err(failed(&e)),
        }
        // u64, so the structures at the start are aligned
        let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
        let list = buf.as_mut_ptr().cast::<ENUM_SERVICE_STATUSW>();
        // SAFETY: `list` points to at least `bytes` bytes.
        unsafe { EnumDependentServicesW(service.0, SERVICE_STATE_ALL, Some(list), bytes, &mut bytes, &mut count) }
            .map_err(|e| failed(&e))?;
        for index in 0..count as usize {
            // SAFETY: Windows filled in `count` structures; their names point into `buf`.
            let other = unsafe { (*list.add(index)).lpServiceName.to_string() }.unwrap_or_default();
            if start(&other) != Ok(Start::Disabled) {
                return Ok(Some(other));
            }
        }
        Ok(None)
    }

    /// The whole key of the service as JSON. Refuses what must not go or could not come back.
    pub(crate) fn definition(name: &str) -> Result<String, Text> {
        check(name)?;
        let tree = registry::tree(&key(name)?)?.unwrap_or_default();
        let config = Config::of(&tree)?;
        if !program_is_missing(&config.program) {
            return Err(t(
                &format!("Das Programm von {name} ist da oder nicht eindeutig"),
                &format!("The program of {name} exists or is not clear"),
            ));
        }
        // The password is kept by Windows, goes with the service, and nobody can read it.
        let account = config.account.to_lowercase();
        let no_password = account.is_empty()
            || account == "localsystem"
            || account.starts_with(r"nt authority\")
            || account.starts_with(r"nt service\")
            || account.ends_with('$');
        if !no_password {
            return Err(t(
                &format!("{name} läuft mit einem eigenen Kennwort, das sich nicht sichern lässt"),
                &format!("{name} runs with a password of its own that cannot be saved"),
            ));
        }
        serde_json::to_string(&tree).map_err(|e| failed(&e))
    }

    pub(crate) fn remove(name: &str) -> Result<(), Text> {
        check(name)?;
        let service = open(name, DELETE | SERVICE_QUERY_STATUS)?;
        let mut status = SERVICE_STATUS::default();
        // SAFETY: `service` is open for this question, `status` is valid memory for the answer.
        unsafe { QueryServiceStatus(service.0, &mut status) }.map_err(|e| failed(&e))?;
        if status.dwCurrentState != SERVICE_STOPPED {
            return Err(t(&format!("{name} läuft noch"), &format!("{name} is still running")));
        }
        // SAFETY: `service` is open with the right to delete it.
        unsafe { DeleteService(service.0) }.map_err(|e| failed(&e))?;
        drop(service);
        // The service manager tidies up a moment later. As long as someone else has the service open it waits, at the
        // latest until the next restart. That is fine, it is only a pity for undoing right away.
        let key = key(name)?;
        wait(|| registry::value(&key, "Type") == Ok(None));
        Ok(())
    }

    /// Asks again for up to two seconds.
    fn wait(done: impl Fn() -> bool) {
        for _ in 0..100 {
            if done() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Creates the service again. What the service manager does not ask for goes back through the registry; it reads
    /// that at the next start of Windows.
    pub(crate) fn restore(name: &str, definition: &str) -> Result<(), Text> {
        let own = key(name)?;
        let tree: Vec<SavedKey> = serde_json::from_str(definition).map_err(|e| failed(&e))?;
        let inside = |key: &str| key == own || key.strip_prefix(&own).is_some_and(|rest| rest.starts_with('\\'));
        if tree.is_empty() || !tree.iter().all(|saved| inside(&saved.key)) {
            return Err(t("Die Sicherung passt nicht zum Dienst", "The backup does not fit the service"));
        }
        let config = Config::of(&tree)?;
        let manager = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
        let texts = [name, &config.title, &config.program, &config.group, &config.account].map(wide);
        let [id, title, program, group, account] = &texts;
        let or_none = |text: &Vec<u16>| if text.len() > 1 { PCWSTR(text.as_ptr()) } else { PCWSTR::null() };
        // SAFETY: every text ends with zero, the list of dependencies with two, and all live during the call.
        let made = unsafe {
            CreateServiceW(
                manager.0,
                PCWSTR(id.as_ptr()),
                or_none(title),
                SERVICE_ALL_ACCESS,
                ENUM_SERVICE_TYPE(config.kind),
                SERVICE_START_TYPE(config.start),
                SERVICE_ERROR(config.error),
                PCWSTR(program.as_ptr()),
                or_none(group),
                None,
                PCWSTR(config.needs.as_ptr()),
                or_none(account),
                PCWSTR::null(),
            )
        };
        let service = match made {
            Ok(service) => Handle(service),
            // Undone before, and only the note about it is missing
            Err(e) if e.code() == ERROR_SERVICE_MARKED_FOR_DELETE.to_hresult() => {
                return Err(t(
                    &format!("{name} wird noch entfernt. Nach einem Neustart geht es"),
                    &format!("{name} is still being removed. After a restart it works"),
                ));
            }
            Err(e) if e.code() == ERROR_SERVICE_EXISTS.to_hresult() => {
                return if registry::tree(&own)?.as_ref() == Some(&tree) { Ok(()) } else { Err(failed(&e)) };
            }
            Err(e) => return Err(failed(&e)),
        };
        let rest = || {
            if config.delayed {
                delay(&service, true)?;
            }
            if let Some(mut rights) = config.rights.clone() {
                let descriptor = PSECURITY_DESCRIPTOR(rights.as_mut_ptr().cast());
                // SAFETY: the bytes are the descriptor as Windows stored it, in its own format without pointers, and
                // live during the call. Windows checks it.
                unsafe { SetServiceObjectSecurity(service.0, DACL_SECURITY_INFORMATION, descriptor) }
                    .map_err(|e| failed(&e))?;
            }
            registry::restore(&tree)
        };
        rest().inspect_err(|_| {
            // All or nothing: the backup stays, so it can be tried again.
            // SAFETY: `service` was just created by us, with all rights.
            let _ = unsafe { DeleteService(service.0) };
        })
    }

    /// What `CreateServiceW` wants to know, from the saved key.
    struct Config {
        kind: u32,
        start: u32,
        error: u32,
        delayed: bool,
        program: String,
        title: String,
        group: String,
        account: String,
        /// Services and groups it needs, each with a zero, and one more at the end
        needs: Vec<u16>,
        rights: Option<Vec<u8>>,
    }

    impl Config {
        fn of(tree: &[SavedKey]) -> Result<Self, Text> {
            let find = |saved: &SavedKey, name: &str| {
                saved.values.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, data)| data.clone())
            };
            let main = |name: &str| tree.first().and_then(|saved| find(saved, name));
            let text = |name: &str| main(name).map(|data| text_of(&data)).unwrap_or_default();
            let wanted = |name: &str| {
                number(main(name).as_ref())
                    .ok_or_else(|| t(&format!("Beim Dienst fehlt {name}"), &format!("The service has no {name}")))
            };
            let mut needs = Vec::new();
            for (list, mark) in [("DependOnService", ""), ("DependOnGroup", "+")] {
                for one in text(list).split('\0').filter(|one| !one.is_empty()) {
                    needs.extend(wide(&format!("{mark}{one}")));
                }
            }
            needs.push(0);
            let program = text("ImagePath");
            if program.is_empty() {
                return Err(t("Der Dienst nennt kein Programm", "The service names no program"));
            }
            Ok(Self {
                kind: wanted("Type")?,
                start: wanted("Start")?,
                error: wanted("ErrorControl")?,
                delayed: number(main("DelayedAutostart").as_ref()).unwrap_or(0) != 0,
                program,
                title: text("DisplayName"),
                group: text("Group"),
                account: text("ObjectName"),
                needs,
                rights: tree
                    .iter()
                    .find(|saved| saved.key.to_lowercase().ends_with(r"\security"))
                    .and_then(|saved| find(saved, "Security"))
                    .map(|data| data.data),
            })
        }
    }

    /// Is the program of this command line certainly gone? Asked again right before a service or task goes: it may have
    /// been installed again. No for everything unclear: no full path, below Windows, on a drive that is not there.
    pub(crate) fn program_is_missing(command: &str) -> bool {
        let line = expand(command.trim());
        let line = line.strip_prefix(r"\??\").unwrap_or(&line);
        let mut places = Vec::new();
        if let Some(rest) = line.strip_prefix('"') {
            places.extend(rest.split('"').next().map(str::to_owned));
        } else {
            // Without quotes Windows tries every part up to a space, and one of them may be there.
            let ends = line.match_indices(' ').map(|(at, _)| at).chain([line.len()]);
            for part in ends.map(|end| &line[..end]) {
                places.extend([part.to_owned(), format!("{part}.exe")]);
            }
        }
        let windows = std::env::var("SystemRoot").unwrap_or_default().to_lowercase();
        let Some(first) = places.first() else { return false };
        let on_a_drive = Path::new(first).is_absolute()
            && first.as_bytes().get(1) == Some(&b':')
            && first.get(..3).is_some_and(|drive| Path::new(drive).is_dir());
        on_a_drive
            && !windows.is_empty()
            && !line.contains("..")
            && !line.trim_start_matches('"').to_lowercase().starts_with(&windows)
            && places.iter().all(|place| fs::symlink_metadata(place).is_err_and(|e| e.kind() == ErrorKind::NotFound))
    }

    fn expand(text: &str) -> String {
        let from = wide(text);
        let mut to = vec![0u16; 32_768];
        // SAFETY: `from` ends with zero, `to` is passed with its length.
        match unsafe { ExpandEnvironmentStringsW(PCWSTR(from.as_ptr()), Some(&mut to)) } as usize {
            len if len > 0 && len <= to.len() => String::from_utf16_lossy(&to[..len - 1]),
            _ => text.to_owned(),
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_a_clear_path_that_is_not_there_counts_as_missing() {
            let dir = tempfile::tempdir().unwrap();
            let here = dir.path().join("a b.exe");
            fs::write(&here, "").unwrap();
            let folder = dir.path().display();
            assert!(program_is_missing(&format!(r#""{folder}\gone.exe" -k"#)));
            assert!(program_is_missing(&format!(r"\??\{folder}\gone.exe -k")));
            assert!(program_is_missing(r"%ProgramFiles%\Surely Not Here\x.exe"));
            assert!(!program_is_missing(&format!(r#""{folder}\a b.exe""#)));
            assert!(!program_is_missing(&format!(r"{folder}\a b.exe -k")));
            assert!(!program_is_missing(&format!(r"{folder}\a b -k")), "Windows adds the .exe itself");
            for unclear in ["", "\"", "gone.exe", r"\\server\share\x.exe", r"C:\Windows\gone.exe", r"system32\x.exe"] {
                assert!(!program_is_missing(unclear), "{unclear}");
            }
        }

        /// Only reads. These two are part of every Windows.
        #[test]
        fn needed_services_and_drivers_are_refused_before_anything_happens() {
            assert!(set_start("RpcSs", Start::Disabled).is_err());
            assert!(definition("RpcSs").is_err() && remove("RpcSs").is_err());
            assert!(check("Tcpip").is_err_and(|why| why.en.contains("driver")));
            assert!(check("Surely Not A Service").is_err() && check(r"a\b").is_err());
            assert_eq!(start("RpcSs"), Ok(Start::Auto));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_compared_without_case() {
        assert!(is_needed("RpcSs") && is_needed("WinDefend") && !is_needed("SysMain"));
        assert!(NEVER.iter().all(|name| *name == name.to_lowercase()));
    }
}
