//! Services: the list and what runs comes from the service manager, how they start from the registry, where the service
//! manager keeps it. Asking the manager for every single one would take ten times as long.

use super::super::rules::{self, Rule};
use super::key::Key;
use super::{Parts, program_of};
use crate::background::{Advice, Item, Kind, of_the_system, plain_list};
use crate::text::{Text, t};
use std::collections::BTreeMap;
use std::path::PathBuf;
use windows::Win32::Foundation::ERROR_MORE_DATA;
use windows::Win32::System::Services::{
    CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW, SC_ENUM_PROCESS_INFO,
    SC_HANDLE, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_STATE_ALL, SERVICE_STOPPED, SERVICE_WIN32,
};
use windows::core::PCWSTR;

pub(super) const SERVICES: &str = r"HKLM\SYSTEM\CurrentControlSet\Services";
/// The copy of a service for one signed-in user. Its name ends with a number that is new at every sign-in, and only
/// the template it is made from can be switched for good.
const COPY: u32 = 0x80;
const AUTO: u32 = 2;
/// Starts when somebody asks for it
const MANUAL: u32 = 3;
const DISABLED: u32 = 4;

pub(super) struct Service {
    pub name: String,
    title: String,
    start: u32,
    protected: bool,
    /// The service says so about itself, sometimes only where Windows keeps the text
    description: Option<String>,
    needs: Vec<String>,
    pub file: Option<PathBuf>,
    running: bool,
    /// The processes it runs in, one for each signed-in user when it is made from a template
    pub pids: Vec<u32>,
}

impl Service {
    fn on(&self) -> bool {
        self.start <= AUTO
    }
}

/// The service manager, closed when it goes out of scope.
struct Manager(SC_HANDLE);

impl Drop for Manager {
    fn drop(&mut self) {
        // SAFETY: the handle comes from OpenSCManagerW and is closed only here.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

pub(super) fn all(parts: &Parts) -> Vec<Service> {
    let Some(keys) = Key::open(SERVICES) else { return Vec::new() };
    let mut out: BTreeMap<String, Service> = BTreeMap::new();
    for (name, title, running, pid) in running_state() {
        let Some(key) = keys.sub(&name) else { continue };
        let copy = key.number("Type").unwrap_or(0) & COPY != 0;
        let plain = |text: &str| text.rsplit_once('_').map_or(text, |(plain, _)| plain).to_owned();
        let (name, title) = if copy { (plain(&name), plain(&title)) } else { (name, title) };
        let Some(key) = keys.sub(&name) else { continue };
        let service = out.entry(name.to_lowercase()).or_insert_with(|| read(name, title, &key, parts));
        service.running |= running;
        service.pids.extend((pid != 0).then_some(pid));
    }
    out.into_values().collect()
}

fn read(name: String, title: String, key: &Key, parts: &Parts) -> Service {
    let image = key.text("ImagePath").unwrap_or_default();
    let mut file = program_of(&image, parts);
    // Services of other makers may sit in the host of Windows too, then their own file is the one that counts.
    if file.as_deref().and_then(|f| f.file_name()).is_some_and(|name| name.eq_ignore_ascii_case("svchost.exe"))
        && let Some(own) = key.sub("Parameters").and_then(|parameters| parameters.text("ServiceDll"))
        && let Some(own) = program_of(&format!("\"{own}\""), parts).filter(|own| !parts.in_windows(own))
    {
        file = Some(own);
    }
    Service {
        name,
        title,
        start: key.number("Start").unwrap_or(DISABLED),
        protected: key.number("LaunchProtected").unwrap_or(0) != 0,
        description: key.text("Description"),
        needs: key.texts("DependOnService").unwrap_or_default(),
        file,
        running: false,
        pids: Vec::new(),
    }
}

/// Name, title, does it run, and in which process.
fn running_state() -> Vec<(String, String, bool, u32)> {
    // SAFETY: no names mean this computer and its usual list. The right only allows to look.
    let Ok(manager) = (unsafe { OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) }) else { return Vec::new() };
    let manager = Manager(manager);
    let mut buffer = vec![0u8; 256 * 1024];
    let mut out = Vec::new();
    let mut next = 0;
    loop {
        let (mut needed, mut count) = (0, 0);
        // SAFETY: `buffer` is passed with its length, the others are valid memory for the results.
        let asked = unsafe {
            EnumServicesStatusExW(
                manager.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(&mut buffer),
                &mut needed,
                &mut count,
                Some(&mut next),
                PCWSTR::null(),
            )
        };
        let more = matches!(&asked, Err(e) if e.code() == ERROR_MORE_DATA.to_hresult());
        if asked.is_err() && !more {
            return out;
        }
        for index in 0..count as usize {
            // SAFETY: Windows filled in `count` structures. Unaligned reading copies one. Its texts point into
            // `buffer`, which stays as it is until they are copied.
            let (one, name, title) = unsafe {
                let one = buffer.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>().add(index).read_unaligned();
                (one, one.lpServiceName.to_string(), one.lpDisplayName.to_string())
            };
            let (Ok(name), Ok(title)) = (name, title) else { continue };
            let status = one.ServiceStatusProcess;
            out.push((name, title, status.dwCurrentState != SERVICE_STOPPED, status.dwProcessId));
        }
        if !more {
            return out;
        }
        // `next` goes on where it stopped. The space only matters when not even one fits.
        buffer.resize(buffer.len().max(needed as usize), 0);
    }
}

/// The names of the services that start by themselves or run, and need this one.
pub(super) fn needed_by<'a>(service: &Service, all: &'a [Service]) -> Vec<&'a str> {
    all.iter()
        .filter(|other| other.on() || other.running)
        .filter(|other| other.needs.iter().any(|need| need.eq_ignore_ascii_case(&service.name)))
        .map(|other| other.title.as_str())
        .collect()
}

/// `neighbours`: how many other services share its process. `resolved` reads a text that Windows keeps elsewhere.
pub(super) fn item(
    service: &Service,
    company: Option<String>,
    needed_by: &[&str],
    neighbours: usize,
    windows: bool,
    resolved: impl Fn(&str) -> Option<String>,
) -> Item {
    let rule = rules::find(Kind::Service, &[&service.name]);
    let title = if service.title.is_empty() { &service.name } else { &service.title };
    let mut item = Item::new(Kind::Service, &service.name, Text::same(title)).known(rule, || true);
    item.publisher = company;
    item.path = service.file.clone();
    item.on = service.on();
    item.running = service.running;
    item.admin = true;
    if item.what.is_none() {
        item.what = service.description.as_deref().and_then(resolved).map(Text::same);
    }
    if service.start == MANUAL {
        add(
            &mut item,
            "Startet nur, wenn Windows oder ein Programm ihn braucht.",
            "Starts only when Windows or a program needs it.",
        );
    }
    if neighbours > 0 {
        let (de, en) = if neighbours == 1 {
            ("einem anderen Dienst".to_owned(), "one other service".to_owned())
        } else {
            (format!("{neighbours} anderen Diensten"), format!("{neighbours} other services"))
        };
        add(
            &mut item,
            &format!("Teilt sich einen Prozess mit {de}, der Verbrauch gilt für alle zusammen."),
            &format!("Shares a process with {en}, the use counts for all of them."),
        );
    }
    if item.locked.is_none() {
        item.locked = lock(service, rule, needed_by, windows);
        if rule.is_none() && (windows || service.protected) {
            item.advice = Advice::Keep;
        }
    }
    item
}

/// Puts another sentence behind what the entry is.
fn add(item: &mut Item, de: &str, en: &str) {
    let what = item.what.get_or_insert_default();
    let both = |text: &str, more: &str| {
        let text = text.trim();
        let dot = if text.is_empty() || text.ends_with(['.', '!', '?']) { "" } else { "." };
        format!("{text}{dot} {more}").trim_start().to_owned()
    };
    *what = t(&both(&what.de, de), &both(&what.en, en));
}

/// Why it cannot be switched, beyond what the list knows.
fn lock(service: &Service, rule: Option<&Rule>, needed_by: &[&str], windows: bool) -> Option<Text> {
    if service.protected {
        return Some(t(
            "Windows schützt diesen Dienst vor Änderungen.",
            "Windows protects this service from being changed.",
        ));
    }
    if rule.is_none() && windows {
        return Some(of_the_system());
    }
    if service.start == DISABLED {
        return Some(t(
            "Ist in Windows ganz abgeschaltet. The Cleaner schaltet nicht ein, was jemand anderes gesperrt hat.",
            "Is disabled in Windows. The Cleaner does not switch on what somebody else has blocked.",
        ));
    }
    // Switching it on would only make it start always.
    if service.start == MANUAL && rule.is_some_and(|rule| rule.advice == Advice::Off) {
        return Some(t(
            "Startet schon nicht mehr von selbst, mehr ist nicht nötig.",
            "Does not start by itself any more, there is nothing left to do.",
        ));
    }
    if service.on() && !needed_by.is_empty() {
        let names = plain_list(needed_by);
        return Some(t(&format!("Wird gebraucht von: {names}"), &format!("Is needed by: {names}")));
    }
    None
}

/// How a service starts that is switched on: later, when it was so before.
pub(super) fn is_delayed(name: &str) -> bool {
    Key::open(&format!(r"{SERVICES}\{name}")).and_then(|key| key.number("DelayedAutostart")).unwrap_or(0) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(name: &str, start: u32, needs: &[&str]) -> Service {
        Service {
            name: name.into(),
            title: format!("{name} title"),
            start,
            protected: false,
            description: None,
            needs: needs.iter().map(|need| (*need).to_owned()).collect(),
            file: None,
            running: false,
            pids: Vec::new(),
        }
    }

    fn same(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn a_service_that_starts_on_demand_says_so() {
        let mut service = service("X", MANUAL, &[]);
        service.description = Some("Does things".into());
        let shown = item(&service, None, &[], 0, false, same);
        assert!(!shown.on && shown.locked.is_none());
        assert_eq!(shown.what.unwrap().en, "Does things. Starts only when Windows or a program needs it.");
        assert!(
            crate::background::switch(&item(&service, None, &[], 0, false, same), true)
                .unwrap()
                .what
                .en
                .contains("every start")
        );
        // Nobody needs it, so nobody is offered to let it start always.
        service.name = "RpcLocator".into();
        assert!(item(&service, None, &[], 0, false, same).locked.is_some());
        service.start = AUTO;
        assert!(item(&service, None, &[], 0, false, same).locked.is_none());
    }

    #[test]
    fn what_something_running_needs_stays() {
        let all = [service("Base", AUTO, &[]), service("Top", AUTO, &["BASE"]), service("Idle", 3, &["Base", "Top"])];
        assert_eq!(needed_by(&all[0], &all), ["Top title"], "Idle neither runs nor starts by itself");
        assert!(needed_by(&all[1], &all).is_empty());
        let locked = |service: &Service| item(service, None, &needed_by(service, &all), 0, false, same).locked;
        assert!(locked(&all[0]).unwrap().en.contains("Top title"));
        assert_eq!(locked(&all[1]), None);
    }

    #[test]
    fn protected_disabled_and_unknown_services_of_windows_are_locked() {
        let plain = service("SomethingNew", AUTO, &[]);
        assert_eq!(item(&plain, None, &[], 0, false, same).locked, None);
        let ours = item(&plain, None, &[], 0, true, same);
        assert!(ours.locked.is_some() && ours.advice == Advice::Keep);
        assert!(
            item(&Service { protected: true, ..service("X", AUTO, &[]) }, None, &[], 0, false, same).locked.is_some()
        );
        assert!(item(&service("X", DISABLED, &[]), None, &[], 0, false, same).locked.is_some());
        assert!(item(&service("Dhcp", AUTO, &[]), None, &[], 0, true, same).locked.is_some());
    }

    #[test]
    fn a_shared_process_says_so() {
        let what = item(&service("X", AUTO, &[]), None, &[], 2, false, same).what.unwrap();
        assert!(what.de.contains("2 anderen Diensten") && what.en.contains("2 other services"));
    }
}
