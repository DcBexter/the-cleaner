//! Linux: units of systemd (system and user), autostart files, cron, and the services of OpenRC and runit. What a unit
//! uses comes from its cgroup, so helpers count and nothing counts twice. Processes are only listed on their own when
//! none of these started them.

#[path = "makers.rs"]
mod makers;

use super::rules;
use super::{Advice, Item, Kind, not_by_itself, of_the_system, plain_list};
use crate::context::Context;
use crate::finding::Change;
use crate::run::{self, Limits};
use crate::sweep::units::{Asked, linked, unit_path};
use crate::text::{Text, t};
use makers::Makers;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, Instant};

/// How long the list waits for the packages to name their makers, from its start on
const PATIENCE: Duration = Duration::from_millis(250);
/// Where packages put their units, those of a user, and their jobs of cron
const PACKAGED: &[&str] = &[
    "/usr/lib/systemd/system",
    "/usr/lib/systemd/user",
    "/lib/systemd/system",
    "/lib/systemd/user",
    "/etc/cron.d",
    "/etc/cron.hourly",
    "/etc/cron.daily",
    "/etc/cron.weekly",
    "/etc/cron.monthly",
];

pub(super) fn list(cx: &Context, found: &(dyn Fn(Item) + Sync)) {
    let until = Instant::now() + PATIENCE;
    let processes = processes();
    let folders = PACKAGED.iter().map(PathBuf::from).chain(autostart_folders(cx));
    let files = folders.flat_map(|folder| {
        let names = cx.listing(&folder);
        names.iter().filter(|entry| !entry.is_dir).map(|entry| folder.join(&entry.name)).collect::<Vec<_>>()
    });
    let programs = processes.iter().filter_map(|process| process.path.clone());
    let makers = &Makers::of_files(files.chain(programs).collect::<HashSet<_>>().into_iter(), until);
    thread::scope(|scope| {
        scope.spawn(|| cron(makers, found));
        let system = scope.spawn(|| units(false, makers, found));
        let user = scope.spawn(|| units(true, makers, found));
        let mut taken = HashSet::new();
        autostart(cx, &processes, makers, &mut taken, found);
        openrc(cx, &processes, &mut taken, found);
        runit(cx, &processes, &mut taken, found);
        let groups: Vec<String> =
            [system, user].into_iter().flat_map(|units| units.join().unwrap_or_default()).collect();
        let of_unit = |cgroup: &str| groups.iter().any(|group| is_in(cgroup, group));

        // What is left, all processes of one program together.
        let mut left: BTreeMap<String, Vec<&Process>> = BTreeMap::new();
        for process in processes.iter().filter(|p| !taken.contains(&p.pid) && !of_unit(&p.cgroup)) {
            let key = process.path.as_ref().map_or_else(|| process.name.clone(), |p| p.display().to_string());
            left.entry(key).or_default().push(process);
        }
        for (key, group) in left {
            let first = group[0];
            let name = first.path.as_deref().and_then(Path::file_name).map(|name| name.to_string_lossy());
            let name = name.as_deref().unwrap_or(&first.name);
            let sure = || first.path.as_deref().is_some_and(is_of_system);
            let mut item = Item::new(Kind::Process, &key, Text::same(name));
            item = item.known(rules::find(Kind::Process, &[name]), sure);
            item.publisher = first.path.as_deref().and_then(|path| makers.of(path));
            item.path = first.path.clone();
            item.program = Some(name.to_lowercase());
            item.running = true;
            item.cpu = group.iter().map(|p| p.cpu).sum();
            item.memory = group.iter().map(|p| p.memory).sum();
            // systemd itself, once for the system and once for each user
            let of_system = first.cgroup.ends_with("/init.scope");
            item.locked.get_or_insert_with(|| if of_system { of_the_system() } else { not_by_itself() });
            found(item);
        }
    });
}

/// Is this in a folder where only the system and its packages write? What a user can put anywhere proves nothing by its
/// name.
fn is_of_system(path: &Path) -> bool {
    let folders = ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/run/systemd"];
    folders.iter().any(|folder| path.starts_with(folder))
        && !path.starts_with("/usr/local")
        && !path.components().any(|part| part == Component::ParentDir)
}

/// The change behind an ID, without looking whether it is allowed.
pub(super) fn change(id: &str, on: bool) -> Option<Change> {
    let (kind, key) = id.strip_prefix("background:")?.split_once(':')?;
    if kind == "autostart" {
        return autostart_change(&Context::new(), key, on);
    }
    match key.split_once(':')? {
        ("system", name) => Some(Change::Unit { name: name.to_owned(), user: false, on }),
        ("user", name) => Some(Change::Unit { name: name.to_owned(), user: true, on }),
        _ => None,
    }
}

/// Runs a program that only tells something. `None` when it is missing or takes too long.
fn ask(programs: &[&str], args: &[&str]) -> Option<run::Output> {
    let program = programs.iter().map(Path::new).find(|path| path.is_file())?;
    let limits = Limits { timeout: Duration::from_secs(10), max_output: 16 << 20 };
    run::run(program, args, limits, &AtomicBool::new(false)).ok().filter(|out| !out.timed_out)
}

fn systemctl(user: bool, args: &[&str]) -> Option<String> {
    let scope = if user { "--user" } else { "--system" };
    let args: Vec<&str> = [scope, "--no-pager", "--no-ask-password"].iter().chain(args).copied().collect();
    // One unit that cannot be read makes the exit code an error, the others are there all the same.
    ask(&["/usr/bin/systemctl", "/bin/systemctl"], &args).map(|out| out.stdout)
}

/// A unit as `systemctl show` describes it.
type Shown<'a> = HashMap<&'a str, &'a str>;

const KINDS: &str = "--type=service,timer,socket,path";
const PROPERTIES: &str = "--property=Id,Names,Description,LoadState,ActiveState,SubState,UnitFileState,ControlGroup,\
                          RequiredBy,RequisiteOf,BoundBy,ExecStart,Before,WantedBy,FragmentPath,DropInPaths";

/// What starts before one of these brings up drives, the network or the start itself.
const FOUNDATION: &[&str] = &[
    "sysinit.target",
    "local-fs-pre.target",
    "local-fs.target",
    "remote-fs-pre.target",
    "remote-fs.target",
    "cryptsetup-pre.target",
    "cryptsetup.target",
    "zfs-import.target",
    "zfs-volumes.target",
    "zfs.target",
    "network-pre.target",
    "network.target",
    "network-online.target",
    "nss-lookup.target",
    "nss-user-lookup.target",
];

/// Needed, but off: switching these on only helps. Anything else may be off for a reason. An SSH server lets others in,
/// a second program for the network fights with the first.
const ONLY_HELPS: &[&str] = &[
    "fstrim.timer",
    "apt-daily.timer",
    "apt-daily-upgrade.timer",
    "unattended-upgrades.service",
    "dnf-makecache.timer",
    "dnf5-makecache.timer",
    "fwupd-refresh.timer",
    "logrotate.timer",
];

/// The units worth asking about, and which services run. `systemctl list-unit-files` knows this too, but takes over half
/// a second, longer than everything else together. So the files are read here.
fn names(user: bool) -> Option<(HashSet<String>, HashSet<String>)> {
    #[derive(Deserialize)]
    struct Loaded {
        unit: String,
        active: String,
        sub: String,
    }
    let loaded = systemctl(user, &["list-units", "--all", KINDS, "--output=json"])?;
    let loaded: Vec<Loaded> = serde_json::from_str(&loaded).ok()?;
    let running: HashSet<String> =
        loaded.iter().filter(|one| runs(&one.unit, &one.active, &one.sub)).map(|one| one.unit.clone()).collect();
    // Units made from a template (`x@y.service`) have no file of their own.
    let copies = loaded.into_iter().map(|one| one.unit).filter(|name| name.contains('@'));

    let switchable = switchable(unit_path(user).ok()?);
    Some((switchable.into_iter().chain(copies).chain(running.iter().cloned()).collect(), running))
}

/// What can be switched has an [Install] section. Links are other names of a unit or block one, unless they lead to a
/// file elsewhere: that is how one switches on a unit without copying it here.
fn switchable(folders: &[PathBuf]) -> Vec<String> {
    let files = folders.iter().flat_map(|folder| fs::read_dir(folder).into_iter().flatten().flatten());
    let wanted = files.filter_map(|file| {
        let name = file.file_name().into_string().ok()?;
        let is_unit = [".service", ".timer", ".socket", ".path"].iter().any(|end| name.ends_with(end));
        let kind = file.file_type().ok().filter(|_| is_unit && !name.contains("@."))?;
        let there = kind.is_file() || (kind.is_symlink() && linked(&file.path(), folders).is_some());
        let text = there.then(|| read_entry(&file.path())).flatten()?;
        String::from_utf8_lossy(&text).contains("[Install]").then_some(name)
    });
    wanted.collect()
}

fn runs(id: &str, active: &str, sub: &str) -> bool {
    id.ends_with(".service")
        && matches!(active, "active" | "activating" | "reloading" | "deactivating")
        // A service that did its work and only remembers it
        && sub != "exited"
}

/// Reports the units of one manager and gives back the cgroups of those that run.
fn units(user: bool, makers: &Makers, found: &(dyn Fn(Item) + Sync)) -> Vec<String> {
    let Some((names, running)) = names(user).filter(|(names, _)| !names.is_empty()) else { return Vec::new() };
    let mut args = vec!["show", PROPERTIES, "--"];
    args.extend(names.iter().map(String::as_str));
    let Some(text) = systemctl(user, &args) else { return Vec::new() };
    let asked = Asked::new(&text, user);
    let mut groups = Vec::new();
    for (mut item, file, group) in items_of(&text, user, &running) {
        // Nothing is offered that `sweep` refuses later.
        if item.locked.is_none()
            && let Some(Change::Unit { name, on, .. }) = change(&item.id, !item.on)
        {
            item.locked = asked.possible(&name, on).err();
        }
        item.publisher = makers.of(&file);
        let Some(group) = group else {
            found(item);
            continue;
        };
        found(measured(item, &group));
        groups.push(group);
    }
    groups
}

/// Reads the answer of `systemctl show`: the entries worth showing, each with its file and the cgroup when it runs.
fn items_of(text: &str, user: bool, running: &HashSet<String>) -> Vec<(Item, PathBuf, Option<String>)> {
    // Blocks of `Key=value`, an empty line between them. Units named twice come twice.
    let shown = text.split("\n\n").map(|block| block.lines().filter_map(|l| l.split_once('=')).collect::<Shown>());
    let units: BTreeMap<&str, Shown> = shown.filter_map(|unit| Some((*unit.get("Id")?, unit))).collect();
    let field = |unit: &Shown, name: &str| unit.get(name).copied().unwrap_or_default().to_owned();
    let mut out = Vec::new();
    for (id, unit) in &units {
        let state = field(unit, "UnitFileState");
        let off = matches!(state.as_str(), "disabled" | "linked");
        let switchable = off || state == "enabled";
        // The manager of a user contains everything that user runs, and autostart files are listed on their own.
        let container = ["user@", "user-runtime-dir@"].iter().any(|start| id.starts_with(start));
        let shown = field(unit, "LoadState") == "loaded" && (switchable || running.contains(*id));
        if !shown || container || id.ends_with("@autostart.service") {
            continue;
        }
        let names = field(unit, "Names");
        let names: Vec<&str> = [*id].into_iter().chain(names.split_whitespace()).collect();
        let kind = if id.ends_with(".timer") { Kind::Task } else { Kind::Service };
        let scope = if user { "user" } else { "system" };
        // ExecStart={ path=/usr/sbin/cron ; argv[]=/usr/sbin/cron -f ; … }
        let start = field(unit, "ExecStart");
        let program = start.split_once("path=").and_then(|(_, rest)| rest.split_once(" ;")).map(|(path, _)| path);
        let file = field(unit, "FragmentPath");
        // Only administrators change units of the system. Those of a user may come from anywhere, also in parts.
        let drop_ins = field(unit, "DropInPaths");
        let sure = || {
            let mut parts = drop_ins.split_whitespace().chain(program).chain([file.as_str()]);
            !user || parts.all(|part| is_of_system(Path::new(part)))
        };
        let description = Some(field(unit, "Description")).filter(|text| !text.is_empty());
        let title = Text::same(description.as_deref().unwrap_or(id));
        let rule = rules::find(kind, &names);
        let mut item = Item::new(kind, &format!("{scope}:{id}"), title).known(rule, sure);
        // The description is for people, the name is what one finds with other tools.
        let named = |what: &str| if what.is_empty() { format!("systemd: {id}") } else { format!("{what} ({id})") };
        let what = item.what.take().unwrap_or_default();
        item.what = Some(t(&named(&what.de), &named(&what.en)));
        item.path = program.map(PathBuf::from);
        item.program = id.split(['.', '@']).next().map(str::to_lowercase);
        item.on = !off && !matches!(state.as_str(), "transient" | "");
        item.running = running.contains(*id);
        item.admin = !user;
        let early = ["Before", "WantedBy", "RequiredBy"]
            .iter()
            .any(|when| field(unit, when).split_whitespace().any(|target| FOUNDATION.contains(&target)));
        let unknown = rule.is_none() && !user && early;
        if off && (unknown || item.advice == Advice::Keep) {
            item.locked = None;
            if !ONLY_HELPS.contains(id) {
                (item.advice, item.why) = (Advice::Unknown, None);
                item.locked = Some(t(
                    "Ist auf diesem Computer aus, vielleicht mit Absicht. Deshalb schaltet The Cleaner es nicht ein.",
                    "Is off on this computer, maybe on purpose. So The Cleaner does not switch it on.",
                ));
            }
        } else if unknown {
            item.advice = Advice::Keep;
            item.locked = Some(t(
                "Startet vor dem Netz oder den Laufwerken. Ohne ihn ist der Computer nach dem Neustart vielleicht \
                 nicht mehr erreichbar.",
                "Starts before the network or the drives. Without it the computer may be out of reach after the restart.",
            ));
        }
        if off && item.advice == Advice::Off {
            item.locked =
                Some(t("Ist schon aus, mehr ist nicht nötig.", "Is off already, there is nothing left to do."));
        }
        let needed: Vec<String> =
            ["RequiredBy", "RequisiteOf", "BoundBy"].iter().map(|name| field(unit, name)).collect();
        let needed_by: Vec<&str> = needed
            .iter()
            .flat_map(|names| names.split_whitespace())
            // Targets are only milestones of the start. Drives and the like are not in this list and count.
            .filter(|other| {
                let kind = other.rsplit('.').next().unwrap_or_default();
                !matches!(kind, "target" | "socket" | "timer" | "path")
                    && (kind != "service" || running.contains(*other))
            })
            .collect();
        if item.locked.is_none() {
            item.locked = lock(&state, item.on, &needed_by);
        }
        let group = Some(field(unit, "ControlGroup")).filter(|group| item.running && group.len() > 1);
        out.push((item, PathBuf::from(file), group));
    }
    out
}

fn lock(state: &str, on: bool, needed_by: &[&str]) -> Option<Text> {
    Some(match state {
        "enabled" if on && !needed_by.is_empty() => {
            let names = plain_list(needed_by);
            t(&format!("Wird gebraucht von: {names}"), &format!("Is needed by: {names}"))
        }
        "enabled" | "disabled" | "linked" => return None,
        "enabled-runtime" | "transient" => {
            t("Gibt es nur bis zum nächsten Neustart.", "Exists only until the next restart.")
        }
        "static" => t(
            "Hat keinen eigenen Schalter: Andere Teile des Systems starten ihn, wenn sie ihn brauchen.",
            "Has no switch of its own: other parts of the system start it when they need it.",
        ),
        "generated" => {
            t("Entsteht bei jedem Start neu aus anderen Einstellungen.", "Is made from other settings at every start.")
        }
        "alias" => t("Ist nur ein zweiter Name für einen anderen Eintrag.", "Is only a second name for another entry."),
        "indirect" => t("Wird über einen anderen Eintrag geschaltet.", "Is switched through another entry."),
        _ => t("systemd kann ihn nicht ein- oder ausschalten.", "systemd cannot switch it on or off."),
    })
}

/// Adds what a cgroup uses. `memory.current` would also count files the system only keeps for later, so this takes
/// what really belongs to the programs.
fn measured(mut item: Item, group: &str) -> Item {
    let folder = Path::new("/sys/fs/cgroup").join(group.trim_start_matches('/'));
    let read = |file: &str, field: &str| {
        let text = fs::read_to_string(folder.join(file)).unwrap_or_default();
        text.lines().find_map(|line| line.strip_prefix(field)?.trim().parse::<u64>().ok()).unwrap_or(0)
    };
    item.cpu = Duration::from_micros(read("cpu.stat", "usage_usec "));
    item.memory = read("memory.stat", "anon ");
    item
}

/// Is this cgroup the other one or below it?
fn is_in(cgroup: &str, other: &str) -> bool {
    cgroup.strip_prefix(other).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

struct Process {
    pid: u32,
    parent: u32,
    name: String,
    path: Option<PathBuf>,
    cgroup: String,
    cpu: Duration,
    /// Without what it shares with others
    memory: u64,
}

/// All programs that run, without the threads of the kernel.
fn processes() -> Vec<Process> {
    // SAFETY: sysconf only gives back a number.
    let (ticks, page) = unsafe { (libc::sysconf(libc::_SC_CLK_TCK), libc::sysconf(libc::_SC_PAGESIZE)) };
    let (ticks, page) = (u64::try_from(ticks).unwrap_or(0).max(1), u64::try_from(page).unwrap_or(4096));
    let numbers = fs::read_dir("/proc").into_iter().flatten().flatten();
    let numbers = numbers.filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok());
    numbers
        .filter_map(|pid| {
            let folder = PathBuf::from(format!("/proc/{pid}"));
            let read = |file: &str| fs::read(folder.join(file)).map(|text| String::from_utf8_lossy(&text).into_owned());
            let (name, parent, time) = stat(&read("stat").ok()?)?;
            let statm = read("statm").unwrap_or_default();
            let mut pages = statm.split(' ').skip(1).map_while(|n| n.trim().parse::<u64>().ok());
            let memory = pages.next().unwrap_or(0).saturating_sub(pages.next().unwrap_or(0)) * page;
            let cgroup = read("cgroup").unwrap_or_default();
            // After an update the old file is gone, the program is still the same.
            let path = fs::read_link(folder.join("exe")).ok().map(|path| {
                let text = path.to_string_lossy();
                text.strip_suffix(" (deleted)").map(PathBuf::from).unwrap_or_else(|| path.clone())
            });
            Some(Process {
                pid,
                parent,
                name,
                path,
                cgroup: cgroup.lines().find_map(|line| line.strip_prefix("0::")).unwrap_or_default().to_owned(),
                cpu: Duration::from_micros(time * 1_000_000 / ticks),
                memory,
            })
        })
        .collect()
}

/// Name, parent and processor time in ticks. `None` for a thread of the kernel.
fn stat(text: &str) -> Option<(String, u32, u64)> {
    const KERNEL_THREAD: u64 = 0x0020_0000;
    // The name is in brackets and may contain brackets and spaces itself.
    let (start, rest) = text.rsplit_once(')')?;
    let name = start.split_once('(')?.1.to_owned();
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let number = |index: usize| fields.get(index)?.parse::<u64>().ok();
    if number(6)? & KERNEL_THREAD != 0 {
        return None;
    }
    Some((name, u32::try_from(number(1)?).ok()?, number(11)? + number(12)?))
}

/// Adds these processes to an entry. What is taken already does not count.
fn claim<'a>(item: &mut Item, processes: impl Iterator<Item = &'a Process>, taken: &mut HashSet<u32>) {
    for process in processes {
        item.running = true;
        if taken.insert(process.pid) {
            item.cpu += process.cpu;
            item.memory += process.memory;
        }
    }
}

/// The folder of the user first: a file there replaces the one of the system with the same name.
fn autostart_folders(cx: &Context) -> Vec<PathBuf> {
    let user = cx.var("XDG_CONFIG_HOME").or_else(|| cx.var("HOME").map(|home| format!("{home}/.config")));
    let system = cx.var("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".to_owned());
    let folders = user.iter().map(String::as_str).chain(system.split(':'));
    folders.filter(|folder| folder.starts_with('/')).map(|folder| Path::new(folder).join("autostart")).collect()
}

/// A file that says what to start. `None` when it is no plain file, so nothing waits for a pipe, or far too large.
fn read_entry(file: &Path) -> Option<Vec<u8>> {
    const MOST: u64 = 1 << 20;
    fs::metadata(file).ok().filter(|meta| meta.is_file() && meta.len() <= MOST)?;
    let mut data = Vec::new();
    fs::File::open(file).ok()?.take(MOST).read_to_end(&mut data).ok()?;
    Some(data)
}

/// The file of the same name in the folders of the system
fn system_entry(cx: &Context, name: &str) -> Option<String> {
    let mut folders = autostart_folders(cx).into_iter().skip(1);
    folders.find_map(|folder| String::from_utf8(read_entry(&folder.join(name))?).ok())
}

fn autostart(cx: &Context, processes: &[Process], makers: &Makers, taken: &mut HashSet<u32>, found: &dyn Fn(Item)) {
    let mut seen = HashSet::new();
    for folder in autostart_folders(cx) {
        for entry in cx.listing(&folder).iter() {
            let Some(name) = entry.name.to_str().filter(|name| name.ends_with(".desktop")) else { continue };
            let file = folder.join(name);
            let Some(data) = read_entry(&file) else { continue };
            if !seen.insert(name.to_owned()) {
                continue;
            }
            let Some(mut item) = autostart_file(cx, &folder, name, &data) else { continue };
            // The desktops name the cgroup after the file: app-NAME@autostart.service, app-gnome-NAME-123.scope
            let stem = name.trim_end_matches(".desktop").replace('-', r"\x2d");
            let marks = [format!("/app-{stem}@autostart."), format!("/app-gnome-{stem}-")];
            let real = item.path.as_deref().and_then(|path| fs::canonicalize(path).ok());
            // Many programs run in a shell or in Python, so that file tells nothing.
            let real = real.filter(|path| !is_host(path));
            let own = processes.iter().filter(|process| {
                marks.iter().any(|mark| process.cgroup.contains(mark.as_str()))
                    || (real.is_some() && process.path == real)
            });
            claim(&mut item, own, taken);
            item.publisher = makers.of(&file);
            if fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_symlink()) && item.locked.is_none() {
                item.locked = Some(t(
                    "Ist nur eine Verknüpfung auf eine andere Datei, die bleibt unberührt.",
                    "Is only a link to another file, which stays untouched.",
                ));
            }
            found(item);
        }
    }
}

fn is_host(program: &Path) -> bool {
    let hosts = [
        "bash", "bwrap", "dash", "env", "flatpak", "gjs", "java", "node", "perl", "python", "ruby", "sh", "snap", "zsh",
    ];
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    // python3.12, perl5.38
    hosts.contains(&name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'))
}

/// The entry for one file. A file of the user may only say that the one of the system is off, then that one tells the
/// rest.
fn autostart_file(cx: &Context, folder: &Path, name: &str, data: &[u8]) -> Option<Item> {
    let desktop = cx.var("XDG_CURRENT_DESKTOP");
    let text = String::from_utf8_lossy(data);
    let of_system = is_of_system(folder);
    let exec = |text: &str| field(&main_group(text), "Exec").map(str::to_owned);
    let below = if of_system { None } else { system_entry(cx, name) };
    let mask = exec(&text).is_none();
    let text = if mask { below.clone()? } else { text.into_owned() };
    let sure = of_system || below.is_some_and(|below| exec(&below) == exec(&text));
    let mut item = autostart_item(cx, name, &text, desktop.as_deref(), sure)?;
    item.on &= !mask;
    if item.advice == Advice::Keep && !item.on {
        item.locked = None;
    }
    if str::from_utf8(data).is_err() {
        item.locked = Some(t(
            "Die Datei enthält ungültige Zeichen, die beim Umschalten verloren gingen.",
            "The file has invalid characters, which would be lost by switching it.",
        ));
    }
    Some(item)
}

/// A value from the lines of [`main_group`]
fn field<'a>(entry: &[&'a str], key: &str) -> Option<&'a str> {
    let pair = entry.iter().find_map(|line| line.split_once('=').filter(|(k, _)| k.trim() == key));
    pair.map(|(_, value)| value.trim())
}

/// `None` for a file that says nothing, is for another desktop, or whose program is not installed.
fn autostart_item(cx: &Context, name: &str, text: &str, desktop: Option<&str>, sure: bool) -> Option<Item> {
    let entry = main_group(text);
    let field = |key: &str| field(&entry, key);
    let is = |key: &str, word: &str| field(key).is_some_and(|value| value.eq_ignore_ascii_case(word));
    let lists = |key: &str| {
        let here = desktop?;
        let wanted = field(key)?;
        Some(here.split(':').any(|here| wanted.split(';').any(|other| other.eq_ignore_ascii_case(here))))
    };
    if lists("OnlyShowIn") == Some(false) || lists("NotShowIn") == Some(true) {
        return None;
    }
    if field("TryExec").is_some_and(|program| !program.is_empty() && find_program(cx, program).is_none()) {
        return None;
    }
    let line = field("Exec")?;
    let program = match line.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => line.split_whitespace().next()?,
    };
    let stem = name.trim_end_matches(".desktop");
    let title = field("Name").unwrap_or(stem);
    let title = t(field("Name[de]").unwrap_or(title), title);
    let file_name = program.rsplit('/').next().unwrap_or(program);
    let rule = rules::find(Kind::Autostart, &[name, file_name]);
    let mut item = Item::new(Kind::Autostart, name, title).known(rule, || sure);
    if item.what.is_none()
        && let Some(comment) = field("Comment").filter(|comment| !comment.is_empty())
    {
        item.what = Some(t(field("Comment[de]").unwrap_or(comment), comment));
    }
    item.path = find_program(cx, program);
    item.program = Some(file_name.to_lowercase());
    item.on = !is("Hidden", "true") && !is("X-GNOME-Autostart-enabled", "false");
    Some(item)
}

fn find_program(cx: &Context, program: &str) -> Option<PathBuf> {
    if program.starts_with('/') {
        return Some(PathBuf::from(program)).filter(|path| path.is_file());
    }
    let path = cx.var("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".to_owned());
    path.split(':').map(|folder| Path::new(folder).join(program)).find(|path| path.is_file())
}

const HEADER: &str = "[Desktop Entry]";

/// The lines below `[Desktop Entry]`, up to the next group.
fn main_group(text: &str) -> Vec<&str> {
    let lines = text.lines().skip_while(|line| line.trim() != HEADER).skip(1);
    lines.take_while(|line| !line.trim_start().starts_with('[')).collect()
}

/// Off is written into the folder of the user, the file of the system stays as it is.
fn autostart_change(cx: &Context, name: &str, on: bool) -> Option<Change> {
    if name.contains('/') || !name.ends_with(".desktop") {
        return None;
    }
    let folders = autostart_folders(cx);
    let path = folders.first()?.join(name);
    let before = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    // A file that only says "off" is no template for switching on.
    let own = before.clone().filter(|text| field(&main_group(text), "Exec").is_some());
    let text = own.or_else(|| system_entry(cx, name))?;
    let after = with_state(&text, on)?;
    Some(Change::WriteText { path, before, after })
}

/// The same file, switched. `None` when it is no such file.
fn with_state(text: &str, on: bool) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 12);
    let (mut inside, mut done) = (false, false);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == HEADER && !done;
        }
        let key = line.split('=').next().unwrap_or_default().trim();
        if inside && matches!(key, "Hidden" | "X-GNOME-Autostart-enabled") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
        if inside && !done {
            done = true;
            if !on {
                out.push_str("Hidden=true\n");
            }
        }
    }
    done.then_some(out)
}

/// Jobs of cron, only to look at: one line can be any command.
fn cron(makers: &Makers, found: &(dyn Fn(Item) + Sync)) {
    let mut seen = HashSet::new();
    let mut report = |source: &str, when: &str, command: &str, file: Option<PathBuf>, admin: bool| {
        let program = command.split_whitespace().next().unwrap_or(command);
        let title = program.rsplit('/').next().unwrap_or(program);
        let mut item = Item::new(Kind::Task, &format!("cron:{source}:{when} {command}"), Text::same(title));
        item.publisher = makers.of(file.as_deref().unwrap_or(Path::new(source)));
        item.path = file.or_else(|| program.starts_with('/').then(|| PathBuf::from(program)));
        item.what =
            Some(t(&format!("Auftrag von cron ({when}): {command}"), &format!("Job of cron ({when}): {command}")));
        item.program = Some(title.to_lowercase());
        item.on = true;
        item.admin = admin;
        item.locked = Some(t(
            &format!("Wird hier nur gezeigt. Er steht in: {source}"),
            &format!("Is only shown here. It is in: {source}"),
        ));
        if seen.insert(item.id.clone()) {
            found(item);
        }
    };
    let files = |folder: &str| {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
        // cron itself skips names with a dot, such as .placeholder and what a package left behind.
        let wanted =
            |path: &PathBuf| path.is_file() && !path.file_name().is_some_and(|n| n.to_string_lossy().contains('.'));
        entries.filter(wanted).collect::<Vec<_>>()
    };
    for path in [PathBuf::from("/etc/crontab")].into_iter().chain(files("/etc/cron.d")) {
        for (when, command) in jobs(&fs::read_to_string(&path).unwrap_or_default(), 5, 1) {
            report(&path.display().to_string(), &when, &command, None, true);
        }
    }
    for (when, command) in jobs(&fs::read_to_string("/etc/anacrontab").unwrap_or_default(), 2, 1) {
        report("/etc/anacrontab", &when, &command, None, true);
    }
    for when in ["hourly", "daily", "weekly", "monthly"] {
        let folder = format!("/etc/cron.{when}");
        for path in files(&folder) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            report(&folder, when, &name, Some(path), true);
        }
    }
    let own = ask(&["/usr/bin/crontab", "/bin/crontab"], &["-l"]).map(|out| out.stdout).unwrap_or_default();
    for (when, command) in jobs(&own, 5, 0) {
        report("crontab -e", &when, &command, None, false);
    }
}

/// Time and command of every job. The time has `times` fields, or is a word like `@daily`; `skip` fields (the user)
/// stand between them.
fn jobs(text: &str, times: usize, skip: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let mut fields = line.split_whitespace();
        let times = if line.starts_with('@') { 1 } else { times };
        let when: Vec<&str> = fields.by_ref().take(times).collect();
        // NAME=value, with or without spaces around it
        if when[0].contains('=') || when.get(1).is_some_and(|second| second.starts_with('=')) {
            continue;
        }
        let command = fields.skip(skip).collect::<Vec<_>>().join(" ");
        if !command.is_empty() {
            out.push((when.join(" "), command));
        }
    }
    out
}

/// A service of OpenRC or runit. It is shown with what is known about the unit of the same name.
fn plain_service(system: &str, name: &str, tool: &str) -> Item {
    let rule = rules::find(Kind::Service, &[&format!("{name}.service")]);
    let mut item = Item::new(Kind::Service, &format!("{system}:{name}"), Text::same(name)).known(rule, || true);
    item.program = Some(name.to_lowercase());
    item.admin = true;
    item.locked.get_or_insert_with(|| {
        t(
            &format!("Wird hier nur gezeigt. Schalten geht mit: {tool}"),
            &format!("Is only shown here. Switch it with: {tool}"),
        )
    });
    item
}

/// OpenRC: a link in a runlevel means that it starts by itself.
fn openrc(cx: &Context, processes: &[Process], taken: &mut HashSet<u32>, found: &dyn Fn(Item)) {
    let names = |folder: &Path| -> HashSet<String> {
        cx.listing(folder).iter().map(|entry| entry.name.to_string_lossy().into_owned()).collect()
    };
    // The package may be there without being in charge.
    if !Path::new("/run/openrc").is_dir() {
        return;
    }
    let levels = Path::new("/etc/runlevels");
    let on: HashSet<String> = names(levels).iter().flat_map(|level| names(&levels.join(level))).collect();
    let started = names(Path::new("/run/openrc/started"));
    for name in on.union(&started) {
        let mut item = plain_service("openrc", name, "rc-update");
        item.on = on.contains(name);
        item.path = Some(Path::new("/etc/init.d").join(name));
        let group = format!("/openrc.{name}");
        claim(&mut item, processes.iter().filter(|process| is_in(&process.cgroup, &group)), taken);
        found(item);
    }
}

/// runit: a link to a folder in /etc/sv means that it starts by itself. `runsv` looks after each one.
fn runit(cx: &Context, processes: &[Process], taken: &mut HashSet<u32>, found: &dyn Fn(Item)) {
    // Packages of Debian bring their folders along, also where systemd is in charge.
    if !Path::new("/run/runit").is_dir() {
        return;
    }
    let on = cx.listing(Path::new("/var/service"));
    let watchers: HashMap<String, u32> = processes
        .iter()
        .filter(|process| process.name == "runsv")
        .filter_map(|process| {
            let line = fs::read_to_string(format!("/proc/{}/cmdline", process.pid)).ok()?;
            Some((line.split('\0').nth(1)?.to_owned(), process.pid))
        })
        .collect();
    for entry in cx.listing(Path::new("/etc/sv")).iter() {
        let name = entry.name.to_string_lossy();
        let mut item = plain_service("runit", &name, "ln -s /etc/sv/… /var/service/");
        item.on = on.iter().any(|link| link.name == entry.name);
        if let Some(watcher) = watchers.get(name.as_ref()) {
            claim(&mut item, processes.iter().filter(|process| process.parent == *watcher), taken);
        }
        found(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const SHOWN: &str = "Id=cups.service\nNames=cups.service\nDescription=CUPS Scheduler\nLoadState=loaded\n\
        ActiveState=active\nSubState=running\nUnitFileState=enabled\nControlGroup=/system.slice/cups.service\n\
        RequiredBy=\nExecStart={ path=/usr/sbin/cupsd ; argv[]=/usr/sbin/cupsd -l ; ignore_errors=no }\n\n\
        Id=base.service\nNames=base.service\nDescription=Base\nLoadState=loaded\nActiveState=active\nSubState=exited\n\
        UnitFileState=enabled\nRequiredBy=cups.service multi-user.target\n\n\
        Id=quiet.service\nLoadState=loaded\nActiveState=inactive\nSubState=dead\nUnitFileState=disabled\n\n\
        Id=done.service\nLoadState=loaded\nActiveState=active\nSubState=exited\nUnitFileState=static\n\n\
        Id=helper.service\nLoadState=loaded\nActiveState=active\nSubState=running\nUnitFileState=static\n\
        ControlGroup=/system.slice/helper.service\n\n\
        Id=user@1000.service\nLoadState=loaded\nActiveState=active\nSubState=running\nUnitFileState=static\n\n\
        Id=fstrim.timer\nLoadState=loaded\nActiveState=active\nSubState=waiting\nUnitFileState=enabled\n\n\
        Id=gone.service\nLoadState=not-found\nActiveState=inactive\nSubState=dead\nUnitFileState=\n";

    #[test]
    fn units_are_read_and_locked_with_a_reason() {
        let running = ["cups.service", "helper.service"].map(String::from).into();
        let items = items_of(SHOWN, false, &running);
        assert!(runs("a.service", "active", "running") && !runs("a.service", "active", "exited"));
        assert!(!runs("a.service", "inactive", "dead") && !runs("a.socket", "active", "running"));
        let names: Vec<&str> = items.iter().filter_map(|(item, ..)| item.id.rsplit(':').next()).collect();
        assert_eq!(names, ["base.service", "cups.service", "fstrim.timer", "helper.service", "quiet.service"]);
        let one = |name: &str| {
            let (item, _, group) = items.iter().find(|(item, ..)| item.id.ends_with(&format!(":{name}"))).unwrap();
            (item, group)
        };

        let (cups, group) = one("cups.service");
        assert_eq!(cups.id, "background:service:system:cups.service");
        assert!(cups.on && cups.running && cups.admin && cups.locked.is_none());
        assert_eq!(cups.path.as_deref(), Some(Path::new("/usr/sbin/cupsd")));
        assert_eq!(cups.title.en, "CUPS Scheduler");
        assert!(cups.what.as_ref().unwrap().en.ends_with("(cups.service)"));
        assert_eq!(group.as_deref(), Some("/system.slice/cups.service"));
        let (base, group) = one("base.service");
        assert!(base.on && !base.running && group.is_none(), "it did its work and is gone");
        assert_eq!(base.locked.as_ref().unwrap().en, "Is needed by: cups.service");
        let (quiet, _) = one("quiet.service");
        assert!(!quiet.on && quiet.locked.is_none());
        assert!(one("helper.service").0.locked.as_ref().unwrap().en.contains("no switch of its own"));
        let (timer, _) = one("fstrim.timer");
        assert!(timer.kind == Kind::Task && !timer.running && timer.locked.is_some());
        assert_eq!(change(&cups.id, false), Some(Change::Unit { name: "cups.service".into(), user: false, on: false }));
    }

    #[test]
    fn a_unit_that_is_only_linked_does_not_hide() {
        let dir = tempfile::tempdir().unwrap();
        let [units, more, away] = ["units", "more", "away"].map(|name| dir.path().join(name));
        for folder in [&units, &more, &away] {
            fs::create_dir(folder).unwrap();
        }
        // Kept open until the end, then they go with the folder.
        let file = |folder: &Path, name: &str, text: &str| {
            let mut file = tempfile::Builder::new().prefix(name).rand_bytes(0).tempfile_in(folder).unwrap();
            file.write_all(text.as_bytes()).unwrap();
            file
        };
        let text = "[Timer]\nOnCalendar=daily\n[Install]\nWantedBy=timers.target\n";
        let _files = [
            file(&units, "own.timer", text),
            file(&more, "real.timer", text),
            file(&away, "backup.timer", text),
            file(&units, "static.service", "[Service]\n"),
        ];
        let link = |target: &Path, name: &str| std::os::unix::fs::symlink(target, units.join(name)).unwrap();
        link(&away.join("backup.timer"), "backup.timer");
        link(&more.join("real.timer"), "alias.timer");
        link(Path::new("own.timer"), "second.timer");
        link(Path::new("/dev/null"), "masked.timer");
        link(Path::new("/surely/not/here.timer"), "dead.timer");
        let mut names = switchable(&[units, more]);
        names.sort();
        assert_eq!(names, ["backup.timer", "own.timer", "real.timer"]);

        let shown = unit("backup.timer", "Names=backup.timer\nUnitFileState=linked");
        let (item, ..) = items_of(&shown, false, &HashSet::new()).remove(0);
        assert!(!item.on && item.locked.is_none(), "its file lies elsewhere, and nothing starts it");
    }

    fn unit(id: &str, more: &str) -> String {
        format!("Id={id}\nLoadState=loaded\nActiveState=inactive\nSubState=dead\n{more}\n\n")
    }

    #[test]
    fn what_brings_up_the_computer_is_not_offered() {
        let on = |id: &str, more: &str| unit(id, &format!("UnitFileState=enabled\n{more}"));
        let text = [
            on("netz-x.service", "Before=network.target shutdown.target"),
            on("daten-x.service", "WantedBy=zfs.target"),
            on("app-x.service", "Before=shutdown.target\nWantedBy=multi-user.target"),
            on("wicked.service", ""),
            on("zfs-mount.service", ""),
            unit("ssh.service", "UnitFileState=disabled"),
            unit("fstrim.timer", "UnitFileState=disabled"),
            unit("netz-y.service", "UnitFileState=disabled\nBefore=network.target"),
            unit("debug-shell.service", "UnitFileState=disabled"),
        ]
        .concat();
        let items = items_of(&text, false, &HashSet::new());
        let one = |id: &str| &items.iter().find(|(item, ..)| item.id.ends_with(&format!(":{id}"))).unwrap().0;
        for id in ["netz-x.service", "daten-x.service", "wicked.service", "zfs-mount.service"] {
            assert!(one(id).advice == Advice::Keep && one(id).locked.is_some(), "{id}");
        }
        assert!(one("app-x.service").advice == Advice::Unknown && one("app-x.service").locked.is_none());
        for id in ["ssh.service", "netz-y.service", "debug-shell.service"] {
            assert!(one(id).locked.is_some(), "{id}: one click must not let others in");
        }
        assert!(one("fstrim.timer").locked.is_none());
    }

    #[test]
    fn a_unit_of_the_user_is_not_protected_by_its_name() {
        let on = |id: &str, file: &str, program: &str, more: &str| {
            unit(id, &format!("UnitFileState=enabled\nFragmentPath={file}\nExecStart={{ path={program} ; x }}\n{more}"))
        };
        let home = "/home/x/.config/systemd/user";
        let text = [
            on("pipewire.service", "/usr/lib/systemd/user/pipewire.service", "/usr/bin/pipewire", ""),
            on("pipewire-x.service", &format!("{home}/pipewire-x.service"), "/usr/bin/x", ""),
            on("pipewire-y.service", "/usr/lib/systemd/user/pipewire-y.service", "/tmp/y", ""),
            on("pipewire-z.service", "/usr/lib/systemd/user/z", "/usr/bin/z", &format!("DropInPaths={home}/z.conf")),
        ]
        .concat();
        let kept = items_of(&text, true, &HashSet::new()).into_iter().filter(|(item, ..)| item.locked.is_some());
        let kept: Vec<String> = kept.map(|(item, ..)| item.id).collect();
        assert_eq!(kept, ["background:service:user:pipewire.service"]);
        assert!(!is_of_system(Path::new("/usr/../home/x")) && !is_of_system(Path::new("/usrx")));
    }

    #[test]
    fn a_pipe_does_not_stop_the_list() {
        let folder = tempfile::tempdir().unwrap();
        let pipe = folder.path().join("x.desktop");
        let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        // SAFETY: `name` ends with zero and lives during the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(read_entry(&pipe), None);
        assert_eq!(read_entry(Path::new("/dev/zero")), None);
    }

    #[test]
    fn autostart_is_switched_only_in_the_folder_of_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let (home, system) = (dir.path().join("home"), dir.path().join("etc"));
        for folder in [&home, &system] {
            fs::create_dir_all(folder.join("autostart")).unwrap();
        }
        let text = "[Desktop Entry]\nName=Tool\nName[de]=Werkzeug\nExec=/bin/sh -c x\nOnlyShowIn=GNOME;\n\
                    X-GNOME-Autostart-enabled=true\n[Desktop Action a]\nHidden=other\n";
        // Kept open until the end, then it goes with the folder.
        let mut name = tempfile::Builder::new();
        name.prefix("tool").suffix(".desktop").rand_bytes(0);
        let mut file = name.tempfile_in(system.join("autostart")).unwrap();
        file.write_all(text.as_bytes()).unwrap();
        let cx = Context::fake(
            &[("XDG_CONFIG_HOME", home.to_str().unwrap()), ("XDG_CONFIG_DIRS", system.to_str().unwrap())],
            &[],
        );
        let item = autostart_item(&cx, "tool.desktop", text, Some("ubuntu:GNOME"), true).unwrap();
        assert!(item.on && item.title.de == "Werkzeug" && item.path.as_deref() == Some(Path::new("/bin/sh")));
        assert!(autostart_item(&cx, "tool.desktop", text, Some("KDE"), true).is_none(), "for another desktop");

        let Some(Change::WriteText { path, before: None, after }) = autostart_change(&cx, "tool.desktop", false) else {
            panic!("no change");
        };
        assert_eq!(path, home.join("autostart/tool.desktop"));
        assert!(after.starts_with("[Desktop Entry]\nHidden=true\nName=Tool\n") && after.ends_with("Hidden=other\n"));
        assert!(!autostart_item(&cx, "tool.desktop", &after, None, true).unwrap().on);
        let again = with_state(&after, true).unwrap();
        assert!(!again.contains("Hidden=true") && autostart_item(&cx, "tool.desktop", &again, None, true).unwrap().on);

        // Only a mask: shown as off with what the system says, and switching on starts from there.
        let own = home.join("autostart");
        let mut mask = name.tempfile_in(&own).unwrap();
        mask.write_all(b"[Desktop Entry]\nHidden=true\n").unwrap();
        let shown = autostart_file(&cx, &own, "tool.desktop", b"[Desktop Entry]\nHidden=true\n").unwrap();
        assert!(!shown.on && shown.locked.is_none() && shown.title.de == "Werkzeug");
        let Some(Change::WriteText { before: Some(_), after, .. }) = autostart_change(&cx, "tool.desktop", true) else {
            panic!("no change");
        };
        assert!(after.contains("Exec=/bin/sh") && !after.contains("Hidden=true"));
        // Latin-1
        let odd =
            autostart_file(&cx, &own, "odd.desktop", b"[Desktop Entry]\nName=Gr\xF6\xDFe\nExec=/bin/sh\n").unwrap();
        assert!(odd.on && odd.locked.is_some());
        assert_eq!(autostart_change(&cx, "../tool.desktop", false), None);
        assert_eq!(with_state("nothing", false), None);
    }

    #[test]
    fn jobs_are_told_from_settings() {
        let text = "# m h dom mon dow user command\nSHELL=/bin/sh\nPATH = /bin\n\n17 *\t* * *\troot  cd / && run-parts x\n\
                    @daily root /usr/bin/tidy\n";
        assert_eq!(
            jobs(text, 5, 1),
            [("17 * * * *".into(), "cd / && run-parts x".into()), ("@daily".into(), "/usr/bin/tidy".into())]
        );
        assert_eq!(jobs("0 3 * * * backup now\n", 5, 0), [("0 3 * * *".into(), "backup now".into())]);
    }

    #[test]
    fn a_process_is_read_even_with_an_odd_name() {
        let line = "42 (a) b) S 7 42 42 0 -1 4194560 1 2 3 4 150 50 0 0 20 0 1 0 100 1 1";
        assert_eq!(stat(line), Some(("a) b".into(), 7, 200)));
        assert_eq!(stat("2 (kthreadd) S 0 0 0 0 -1 2129984 0 0 0 0 0 3 0 0"), None, "a thread of the kernel");
    }
}
