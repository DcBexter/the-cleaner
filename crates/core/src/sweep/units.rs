//! systemd units, of the user or of the system, through `systemctl`. Switching one on or off sets and removes links, for
//! the units it names under `Also=` too. `systemctl` sets the usual ones from the [Install] section; somebody may have
//! set others by hand, so all of them are saved and compared after undoing.
//!
//! Packages switch the units of a user on for everybody, with links in `/etc/systemd/user`. Those are not his to remove.
//! He gets a mask instead, a link to `/dev/null` in his own folder that stands before all others.

use crate::finding::wildcard;
use crate::run::{self, Limits};
use crate::sweep::failed;
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
#[cfg(any(unix, test))]
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// A link that switches a unit on, and what it says.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Link {
    pub path: PathBuf,
    pub target: PathBuf,
}

/// What a computer needs to start, to sign in, to be safe and to be reached. Never switched off. Without the ending.
const NEVER: &[&str] = &[
    "dbus",
    "dbus-broker",
    "dbus-daemon",
    "polkit*",
    "systemd-*",
    "networkmanager",
    "networkd-dispatcher",
    "networking",
    "netplan*",
    "wicked*",
    "dnsmasq",
    "unbound",
    "named",
    "bind9",
    "mullvad*",
    "cloud-*",
    "wg-quick@*",
    "wpa_supplicant*",
    "iwd",
    "dhcpcd*",
    "connman",
    "ssh",
    "sshd*",
    "firewalld",
    "ufw",
    "nftables",
    "iptables",
    "ip6tables",
    "apparmor",
    "auditd",
    "selinux-*",
    "gdm*",
    "sddm",
    "lightdm",
    "lxdm",
    "ly",
    "greetd",
    "display-manager",
    "getty@*",
    "serial-getty@*",
    "autovt@*",
    "accounts-daemon",
    "sssd*",
    "winbind",
    "nslcd",
    "cron",
    "crond",
    "cronie",
    "chrony*",
    "ntpd",
    "ntpsec",
    "fstrim",
    "lvm2-*",
    "cryptsetup*",
    "zfs*",
    "multipathd",
    "iscsi*",
    "mdmonitor*",
    "dkms",
    "qemu-guest-agent",
    "vmtoolsd",
    "open-vm-tools",
    "walinuxagent",
    "waagent",
    "unattended-upgrades",
    "apt-daily*",
    "dnf-automatic*",
    "dnf5-automatic*",
    "pipewire*",
    "wireplumber",
    "pulseaudio",
];
/// Listed above by their beginning, but they only wait or collect
const OPTIONAL: &[&str] = &["systemd-networkd-wait-online", "systemd-coredumpd"];

/// Is this the name of a unit that can be switched, and may it be, going by its name alone? What is off may always go
/// on.
pub(super) fn may(name: &str, on: bool) -> bool {
    let plain = !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || ":_.\\@-".contains(c));
    let Some((stem, "service" | "socket" | "timer" | "path")) = name.rsplit_once('.') else { return false };
    let is = |list: &[&str]| list.iter().any(|pattern| wildcard(pattern, stem));
    plain && !stem.is_empty() && (on || !is(NEVER) || is(OPTIONAL))
}

/// What a mask says
const NOTHING: &str = "/dev/null";
/// Links here switch a unit on for every user. `systemctl --user` calls it just as `enabled` as with a link of his own.
const FOR_EVERYBODY: [&str; 2] = ["/etc/systemd/user", "/run/systemd/user"];

fn program() -> Result<&'static Path, Text> {
    let program = ["/usr/bin/systemctl", "/bin/systemctl"].iter().map(Path::new).find(|path| path.is_file());
    program.ok_or_else(|| t("Hier läuft kein systemd", "There is no systemd here"))
}

fn arguments<'a>(user: bool, args: &[&'a str]) -> Vec<&'a str> {
    let scope = if user { "--user" } else { "--system" };
    [scope, "--no-ask-password", "--quiet"].iter().chain(args).copied().collect()
}

/// Only for questions: this has a time limit.
fn systemctl(user: bool, args: &[&str]) -> Result<String, Text> {
    let limits = Limits { timeout: Duration::from_secs(60), max_output: 64 * 1024 };
    let out = run::run(program()?, &arguments(user, args), limits, &AtomicBool::new(false)).map_err(|e| e.text())?;
    if out.success() { Ok(out.stdout) } else { Err(reported("")) }
}

fn systemctl_change(user: bool, args: &[&str]) -> Result<(), Text> {
    let out = run::finish(program()?, &arguments(user, args), &|| {}).map_err(|e| e.text())?;
    if out.success() { Ok(()) } else { Err(reported(&out.stdout)) }
}

fn reported(said: &str) -> Text {
    let said = if said.is_empty() { String::new() } else { format!(": {said}") };
    t(&format!("systemctl meldete einen Fehler{said}"), &format!("systemctl reported an error{said}"))
}

/// What systemd knows about a unit.
struct Shown {
    /// `None` for one that is neither simply on nor off: without an [Install] section, generated, or masked by somebody
    /// else.
    on: Option<bool>,
    names: Vec<String>,
    /// The units under `Also=`
    also: Vec<String>,
}

fn show(name: &str, user: bool) -> Result<Shown, Text> {
    let what = "--property=UnitFileState,Names,FragmentPath,DropInPaths";
    read(&systemctl(user, &["show", what, "--", name])?, name, user)
}

/// Reads the answer of `systemctl show` for one unit.
fn read(shown: &str, name: &str, user: bool) -> Result<Shown, Text> {
    let field = |field: &str| {
        shown.lines().find_map(|line| line.strip_prefix(field)?.strip_prefix('=')).unwrap_or_default().to_owned()
    };
    let words = |text: String| text.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let mut files = [vec![field("FragmentPath")], words(field("DropInPaths"))].concat();
    let own_mask = user && has_mask(folder(user)?, name);
    if own_mask {
        // systemd only names the mask. What the unit takes along stands in the file behind it.
        let behind = unit_path(user)?.iter().map(|folder| folder.join(name)).find(|file| file.is_file());
        files.extend(behind.and_then(|file| file.into_os_string().into_string().ok()));
    }
    let texts = files.iter().filter_map(|file| fs::read_to_string(file).ok());
    Ok(Shown {
        on: match field("UnitFileState").as_str() {
            _ if own_mask => for_everybody(&[name.to_owned()].into()).then_some(false),
            "enabled" => Some(true),
            // Linked: its file lies elsewhere, and nothing starts it.
            "disabled" | "linked" => Some(false),
            _ => None,
        },
        names: words(field("Names")),
        also: texts.flat_map(|text| also(&text)).collect(),
    })
}

/// The units under `Also=` in the [Install] section of a unit file.
fn also(text: &str) -> Vec<String> {
    let text = text.replace("\\\n", " ");
    let mut in_install = false;
    let mut found = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_install = line == "[Install]";
        } else if let Some((key, units)) = line.split_once('=')
            && in_install
            && key.trim() == "Also"
        {
            found.extend(units.split_whitespace().map(str::to_owned));
        }
    }
    found
}

/// Is one of these on for all users?
fn for_everybody(units: &BTreeSet<String>) -> bool {
    FOR_EVERYBODY.iter().any(|folder| !links(Path::new(folder), units).is_empty())
}

fn has_mask(folder: &Path, name: &str) -> bool {
    fs::read_link(folder.join(name)).is_ok_and(|target| target == Path::new(NOTHING))
}

/// A unit with all it takes along.
struct Family {
    /// Is the unit itself on?
    on: Option<bool>,
    /// Those of all that are on: the unit and the ones under `Also=`, without their other names
    active: Vec<String>,
    /// The unit, its other names, the units under `Also=`, and theirs
    all: BTreeSet<String>,
}

fn family(name: &str, user: bool) -> Result<Family, Text> {
    family_of(name, |name| show(name, user))
}

fn family_of(name: &str, show: impl Fn(&str) -> Result<Shown, Text>) -> Result<Family, Text> {
    if !may(name, true) {
        return Err(refused(name));
    }
    let (mut on, mut active) = (None, Vec::new());
    let (mut all, mut waiting) = (BTreeSet::new(), vec![name.to_owned()]);
    while let Some(next) = waiting.pop() {
        if !all.insert(next.clone()) {
            continue;
        }
        // A name with a placeholder, which nobody could ask about. It stays in the list, and there it is refused.
        if !may(&next, true) {
            continue;
        }
        let shown = show(&next)?;
        if next == name {
            on = shown.on;
        }
        if shown.on == Some(true) {
            active.push(next);
        }
        all.extend(shown.names);
        waiting.extend(shown.also);
    }
    Ok(Family { on, active, all })
}

fn refused(name: &str) -> Text {
    t(&format!("{name} bleibt, wie es ist"), &format!("{name} stays as it is"))
}

/// Is it on, and through which links?
#[derive(Debug, PartialEq, Eq)]
pub(super) struct State {
    pub on: bool,
    pub links: Vec<Link>,
}

/// The state before a switch, when that is allowed.
pub(super) fn before(name: &str, user: bool, on: bool) -> Result<State, Text> {
    let family = family(name, user)?;
    may_all(name, user, on, &family.all)?;
    state_of(name, family.on, user, &family.all)
}

/// The answer of one `systemctl show` for many units. Says the same as [`super::possible`], which would have to start
/// `systemctl` again for each of them.
#[cfg(any(unix, test))]
pub(crate) struct Asked<'a> {
    user: bool,
    units: HashMap<&'a str, &'a str>,
}

#[cfg(any(unix, test))]
impl<'a> Asked<'a> {
    pub(crate) fn new(text: &'a str, user: bool) -> Self {
        let names = |block: &'a str| block.lines().find_map(|line| line.strip_prefix("Names=")).unwrap_or_default();
        let named = |block: &'a str| names(block).split_whitespace().map(move |name| (name, block));
        Self { user, units: text.split("\n\n").flat_map(named).collect() }
    }

    pub(crate) fn possible(&self, name: &str, on: bool) -> Result<(), Text> {
        let known = |name: &str| self.units.get(name).map(|block| read(block, name, self.user));
        let family = family_of(name, |name| known(name).unwrap_or_else(|| show(name, self.user)))?;
        may_all(name, self.user, on, &family.all)?;
        family.on.map(|_| ()).ok_or_else(|| cannot(name))
    }
}

/// For off, all it takes along has to be allowed as well: an alias such as `display-manager.service` or something under
/// `Also=` must not get past the list.
fn may_all(name: &str, user: bool, on: bool, all: &BTreeSet<String>) -> Result<(), Text> {
    // Everything that talks over D-Bus has such an alias, only the bus itself is needed.
    if let Some(other) = all.iter().find(|other| !may(other, on) && !other.starts_with("dbus-org.")) {
        return Err(refused(other));
    }
    if user && !on && for_everybody(all) {
        let own = folder(user)?;
        let is_file = |unit: &&String| fs::symlink_metadata(own.join(unit)).is_ok_and(|meta| meta.is_file());
        if let Some(unit) = all.iter().find(is_file) {
            return Err(t(
                &format!(
                    "{name} ist für alle Benutzer eingeschaltet, und {unit} in Ihrem Ordner ist dem Ausschalten im Weg"
                ),
                &format!("{name} is on for all users, and {unit} in your folder is in the way of switching it off"),
            ));
        }
    }
    Ok(())
}

fn state(name: &str, user: bool) -> Result<State, Text> {
    let Family { on, all, .. } = family(name, user)?;
    state_of(name, on, user, &all)
}

fn state_of(name: &str, on: Option<bool>, user: bool, all: &BTreeSet<String>) -> Result<State, Text> {
    Ok(State { on: on.ok_or_else(|| cannot(name))?, links: links(folder(user)?, all) })
}

fn cannot(name: &str) -> Text {
    t(&format!("{name} lässt sich nicht schalten"), &format!("{name} cannot be switched"))
}

/// Where `systemctl` sets its links: `/etc/systemd/system`, `~/.config/systemd/user`.
fn folder(user: bool) -> Result<&'static Path, Text> {
    // Before it come only those that are gone after a restart, and the ones for `systemctl set-property`.
    let wanted = if user { "user" } else { "system" };
    let folder = unit_path(user)?.iter().find(|path| path.file_name().is_some_and(|name| name == wanted));
    folder.map(PathBuf::as_path).ok_or_else(|| t("systemd nennt keinen Ordner", "systemd names no folder"))
}

/// All folders with units, the first one with a file for a unit counts. Asked once, lists have hundreds of units.
pub(crate) fn unit_path(user: bool) -> Result<&'static [PathBuf], Text> {
    static PATHS: [OnceLock<Vec<PathBuf>>; 2] = [OnceLock::new(), OnceLock::new()];
    let known = &PATHS[usize::from(user)];
    if let Some(paths) = known.get() {
        return Ok(paths);
    }
    let shown = systemctl(user, &["show", "--property=UnitPath"])?;
    let paths = shown.trim().strip_prefix("UnitPath=").unwrap_or_default();
    Ok(known.get_or_init(|| paths.split_whitespace().map(PathBuf::from).collect()))
}

/// The links for these units, directly in the folder (aliases) and one level down (`*.wants`, `*.requires`).
fn links(folder: &Path, units: &BTreeSet<String>) -> Vec<Link> {
    let ours = |path: &Path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| units.contains(name));
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(place) = folders.pop() {
        for entry in fs::read_dir(&place).into_iter().flatten().flatten() {
            let path = entry.path();
            match fs::read_link(&path) {
                Ok(target) if ours(&path) || ours(&target) => found.push(Link { path, target }),
                Err(_) if place == folder && entry.file_type().is_ok_and(|kind| kind.is_dir()) => folders.push(path),
                _ => {}
            }
        }
    }
    found.sort();
    found
}

/// The file of a unit that lies outside of these folders, when this is a link to one. Other links in them are only a
/// second name, or a mask.
pub(crate) fn linked(link: &Path, folders: &[PathBuf]) -> Option<PathBuf> {
    fs::read_link(link).ok()?;
    let file = fs::canonicalize(link).ok().filter(|file| file.is_file())?;
    let inside = |folder: &PathBuf| fs::canonicalize(folder).is_ok_and(|folder| file.starts_with(folder));
    (!folders.iter().any(inside)).then_some(file)
}

/// From the next start on, what runs now keeps running.
pub(super) fn switch(name: &str, user: bool, on: bool) -> Result<(), Text> {
    if on {
        if user {
            let folder = folder(user)?;
            change("unmask", user, family(name, user)?.all.iter().filter(|unit| has_mask(folder, unit)))?;
        }
        // Without the mask it is on for everybody again.
        if !state(name, user)?.on {
            systemctl_change(user, &["enable", "--", name])?;
        }
    } else {
        // `disable` also takes out what is only linked here. Then systemd no longer knows the unit, and nobody could
        // switch it on again, so those links come back.
        let (own, folders) = (folder(user)?, unit_path(user)?);
        let elsewhere = |unit: &String| linked(&own.join(unit), folders).map(|file| (own.join(unit), file));
        let elsewhere: Vec<_> = family(name, user)?.all.iter().filter_map(elsewhere).collect();
        systemctl_change(user, &["disable", "--", name])?;
        let gone = elsewhere.into_iter().filter(|(link, _)| fs::symlink_metadata(link).is_err());
        let gone: Vec<String> = gone.map(|(_, file)| file.to_string_lossy().into_owned()).collect();
        change("link", user, gone.iter())?;
        if user {
            // What is still on is on for everybody.
            change("mask", user, family(name, user)?.active.iter())?;
        }
    }
    if state(name, user)?.on == on { Ok(()) } else { Err(stayed(name)) }
}

/// `systemctl` with one command for these units, if there are any.
fn change<'a>(what: &'a str, user: bool, units: impl Iterator<Item = &'a String>) -> Result<(), Text> {
    let args: Vec<&str> = [what, "--"].into_iter().chain(units.map(String::as_str)).collect();
    if args.len() > 2 { systemctl_change(user, &args) } else { Ok(()) }
}

fn stayed(name: &str) -> Text {
    t(&format!("{name} blieb, wie es war"), &format!("{name} stayed as it was"))
}

/// Back to how it was, with exactly these links.
pub(super) fn restore(name: &str, user: bool, on: bool, old: &[Link]) -> Result<(), Text> {
    // For the system `systemctl` first: on Debian it also keeps the links for the old way to start. For a user the links
    // are all there is.
    if !user && state(name, user)?.on != on {
        switch(name, user, on)?;
    }
    let folder = folder(user)?;
    let inside = |link: &Link| {
        link.path.strip_prefix(folder).is_ok_and(|rest| (1..=2).contains(&rest.components().count()))
            && !link.path.components().any(|part| part == std::path::Component::ParentDir)
    };
    let now = state(name, user)?;
    if now.links == old {
        return Ok(());
    }
    if !old.iter().all(inside) {
        return Err(t("Die Sicherung passt nicht zur Unit", "The backup does not fit the unit"));
    }
    set_links(&now.links, old).map_err(|e| failed(&e))?;
    systemctl_change(user, &["daemon-reload"])?;
    if state(name, user)?.on == on { Ok(()) } else { Err(stayed(name)) }
}

#[cfg(unix)]
fn set_links(now: &[Link], old: &[Link]) -> std::io::Result<()> {
    for link in now.iter().filter(|link| !old.contains(link)) {
        fs::remove_file(&link.path)?;
        // `systemctl` leaves no empty `*.wants` behind either.
        if let Some(folder) = link.path.parent().filter(|folder| folder.extension().is_some()) {
            let _ = fs::remove_dir(folder);
        }
    }
    old.iter().filter(|link| !now.contains(link)).try_for_each(|link| {
        fs::create_dir_all(link.path.parent().unwrap_or(&link.path))?;
        std::os::unix::fs::symlink(&link.target, &link.path)
    })
}

#[cfg(not(unix))]
fn set_links(_now: &[Link], _old: &[Link]) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needed_units_and_odd_names_are_refused() {
        assert!(may("cups.service", false) && may("docker.socket", false) && may("app@one.timer", false));
        assert!(may("systemd-networkd-wait-online.service", false));
        for needed in
            ["sssd.service", "winbind.service", "zfs-mount.service", "zfs-import-cache.service", "nslcd.service"]
        {
            assert!(!may(needed, false), "{needed}");
        }
        for needed in ["sshd.service", "ssh.socket", "NetworkManager.service", "getty@tty1.service", "gdm3.service"] {
            assert!(!may(needed, false) && may(needed, true), "{needed}");
        }
        for odd in
            ["", ".service", "--now.service", "a b.service", "../a.service", "local-fs.target", "a.mount", "cups"]
        {
            assert!(!may(odd, true), "{odd}");
        }
    }

    /// One answer for all: the same rules, and nobody is asked again.
    #[test]
    fn many_units_are_judged_by_one_answer() {
        let folder = tempfile::tempdir().unwrap();
        let unit = |name: &str, state: &str, names: &str, also: &str| {
            let file = folder.path().join(name);
            std::fs::write(&file, format!("[Install]\nAlso={also}\n")).unwrap();
            format!("Id={name}\nNames={name} {names}\nUnitFileState={state}\nFragmentPath={}\n\n", file.display())
        };
        let text = [
            unit("a.service", "enabled", "dbus-org.a.service", "a.socket"),
            unit("a.socket", "enabled", "", ""),
            unit("b.service", "enabled", "", "c.service"),
            unit("c.service", "disabled", "display-manager.service", ""),
            unit("d.timer", "linked", "", ""),
            unit("e.service", "static", "", ""),
        ]
        .concat();
        let asked = Asked::new(&text, false);
        assert_eq!(asked.possible("a.service", false), Ok(()));
        assert_eq!(asked.possible("d.timer", true), Ok(()));
        assert!(asked.possible("b.service", false).unwrap_err().en.contains("display-manager.service"));
        assert_eq!(asked.possible("c.service", true), Ok(()));
        assert!(asked.possible("e.service", true).is_err());
    }

    #[test]
    fn what_a_unit_takes_along_is_read_from_its_install_section() {
        let text =
            "[Unit]\nAlso=no.service\n[Install]\nWantedBy=x.target\nAlso = a.socket \\\n  b.timer\nAlso=c.path\n";
        assert_eq!(also(text), ["a.socket", "b.timer", "c.path"]);
        assert!(also("[Service]\nExecStart=/bin/x Also=y\n").is_empty());
    }
}
