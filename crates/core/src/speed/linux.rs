//! What Linux says about itself: `/proc` and `/sys` first, and a few programs that every user may ask.

use super::{Card, Help, Level, card, drive_full, drive_sick, hard_disk, is_virtual, memory_full, nvme_health};
use super::{choice, fill, power_saving, remedy, restart_due, runs_file, trim_off};
use crate::background::Item;
use crate::context::Context;
use crate::finding::{Change, Plan};
use crate::system::{ask_with, command, compare};
use crate::text::{Text, t};
use serde_json::Value;
use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime};

/// Everything here only reads small files of the kernel.
pub(super) fn quick(_cx: &Context, found: &(dyn Fn(Card) + Sync)) {
    let mounts = mounts(&read("/proc/self/mountinfo"));
    full_drives(&mounts, found);
    // The drives of a virtual computer say nothing about the real ones.
    if !read("/proc/cpuinfo").contains(" hypervisor")
        && let Some(root) = mounts.iter().find(|mount| mount.point == "/")
        && let Some(volume) = block_device(root)
    {
        let disk = real_disk(&volume);
        let model = read(disk.join("device/model"));
        if number(disk.join("queue/rotational")) == Some(1) {
            if !is_virtual(&model) {
                found(hard_disk(model.trim()));
            }
        } else {
            trim(root, &volume).map(found);
        }
    }
    memory(&read("/proc/meminfo"), &read("/proc/pressure/memory")).map(found);
}

/// Everything that asks a program, side by side.
pub(super) fn slow(_cx: &Context, found: &(dyn Fn(Card) + Sync)) {
    thread::scope(|scope| {
        scope.spawn(|| restart().map(found));
        scope.spawn(|| power().map(found));
        scope.spawn(|| health().into_iter().for_each(found));
        start_time().map(found);
    });
}

/// GNOME and what is built on it. The others keep this in files of their own.
pub(super) fn choices(found: &(dyn Fn(Card) + Sync)) {
    const SETTINGS: &str = "/usr/bin/gsettings";
    const ANIMATIONS: [&str; 2] = ["org.gnome.desktop.interface", "enable-animations"];
    if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|name| name.contains("GNOME"))
        && ask(SETTINGS, &["get", ANIMATIONS[0], ANIMATIONS[1]]).is_some_and(|answer| answer.trim() == "true")
    {
        let set = command(SETTINGS, &["set", ANIMATIONS[0], ANIMATIONS[1], "false"]);
        let help = remedy(
            "animations",
            t("Animationen abschalten", "Switch off animations"),
            t("Fenster und Menüs erscheinen sofort.", "Windows and menus appear at once."),
            t(
                "Zurück geht es in den Einstellungen unter „Barrierefreiheit“.",
                "The settings bring them back under “Accessibility”.",
            ),
            false,
            Plan::Command(vec![set]),
        );
        found(choice(
            "animations",
            t("Animationen", "Animations"),
            t(
                "Ohne sie reagieren Fenster und Menüs auf schwachen Computern spürbar schneller. Auf schnellen sieht man nur, dass etwas fehlt.",
                "Without them windows and menus react noticeably faster on weak computers. On fast ones it only looks plainer.",
            ),
            None,
            help,
        ));
    }
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn number(path: impl AsRef<Path>) -> Option<u64> {
    read(path).trim().parse().ok()
}

/// The answer of a program, or `None` when it is missing, fails or takes too long for this check.
fn ask(program: &str, args: &[&str]) -> Option<String> {
    ask_with(&[0], PATIENCE, program, args)
}

const PATIENCE: Duration = Duration::from_millis(400);

pub(super) fn uptime() -> Duration {
    let seconds = read("/proc/uptime").split(['.', ' ']).next().and_then(|s| s.parse().ok());
    Duration::from_secs(seconds.unwrap_or(0))
}

// --- drives ---

#[derive(Clone, Debug, PartialEq, Eq)]
struct Mount {
    /// `8:1`
    device: String,
    point: String,
    options: String,
    kind: String,
    source: String,
}

/// Lines of `/proc/self/mountinfo` that lie on a drive of this computer. Spaces in names are written as `\040`.
fn mounts(text: &str) -> Vec<Mount> {
    let line = |line: &str| {
        let (left, right) = line.split_once(" - ")?;
        let left: Vec<&str> = left.split(' ').collect();
        let right: Vec<&str> = right.split(' ').collect();
        let source = (*right.get(1)?).to_owned();
        let kind = (*right.first()?).to_owned();
        let on_drive = source.starts_with("/dev/") && !source.starts_with("/dev/loop");
        (on_drive || kind == "zfs").then(|| Mount {
            device: (*left.get(2).unwrap_or(&"")).to_owned(),
            point: left.get(4).unwrap_or(&"").replace("\\040", " "),
            options: format!("{},{}", left.get(5).unwrap_or(&""), right.get(2).unwrap_or(&"")),
            kind,
            source,
        })
    };
    text.lines().filter_map(line).collect()
}

impl Mount {
    fn has(&self, option: &str) -> bool {
        self.options.split(',').any(|own| own.split('=').next() == Some(option))
    }
}

fn full_drives(mounts: &[Mount], found: &(dyn Fn(Card) + Sync)) {
    const SYSTEM: &[&str] = &["/", "/boot", "/home", "/usr", "/var"];
    // One drive can be mounted many times, with btrfs even at every start.
    let mut seen = HashSet::new();
    for mount in mounts {
        let small_or_fixed = matches!(mount.kind.as_str(), "vfat" | "squashfs" | "erofs" | "iso9660" | "udf");
        if small_or_fixed || mount.has("ro") || !seen.insert(&mount.source) {
            continue;
        }
        if let Some((free, total)) = space(&mount.point) {
            drive_full(&mount.point, SYSTEM.contains(&mount.point.as_str()), free, total).map(found);
        }
    }
}

/// Free for this user, and the whole size.
fn space(point: &str) -> Option<(u64, u64)> {
    let point = CString::new(point).ok()?;
    // SAFETY: zero is a valid value for every field of this structure.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `point` ends with zero, `stat` is valid memory for the result.
    if unsafe { libc::statvfs(point.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    // The types differ between processors.
    #[allow(clippy::unnecessary_cast, reason = "32 bits elsewhere")]
    let (size, free, total) = (stat.f_frsize as u64, stat.f_bavail as u64, stat.f_blocks as u64);
    Some((free * size, total * size))
}

/// The folder in `/sys` of the drive or volume a mount lies on.
fn block_device(mount: &Mount) -> Option<PathBuf> {
    // btrfs and zfs have no device number of their own, there the name has to do.
    if !mount.device.starts_with("0:") {
        return fs::canonicalize(format!("/sys/dev/block/{}", mount.device)).ok();
    }
    let device = fs::canonicalize(&mount.source).ok()?;
    fs::canonicalize(Path::new("/sys/class/block").join(device.file_name()?)).ok()
}

/// Goes from an encrypted or joined volume and from a partition down to the drive itself.
fn real_disk(volume: &Path) -> PathBuf {
    let mut at = volume.to_path_buf();
    // Nobody stacks this many layers.
    for _ in 0..8 {
        let below = fs::read_dir(at.join("slaves")).ok().and_then(|mut dir| dir.next()).and_then(Result::ok);
        if let Some(real) = below.and_then(|entry| fs::canonicalize(entry.path()).ok()) {
            at = real;
        } else if at.join("partition").exists() {
            at.pop();
        } else {
            break;
        }
    }
    at
}

/// Without the weekly timer and without the option `discard` nobody tells the SSD what is free.
fn trim(root: &Mount, volume: &Path) -> Option<Card> {
    const TIMER: &str = "fstrim.timer";
    const UNITS: [&str; 2] = ["/usr/lib/systemd/system", "/lib/systemd/system"];
    let queue = if volume.join("partition").exists() { volume.join("../queue") } else { volume.join("queue") };
    let works = number(queue.join("discard_granularity")).is_some_and(|size| size > 0);
    let there = UNITS.iter().any(|folder| Path::new(folder).join(TIMER).exists());
    let on = UNITS
        .iter()
        .chain(&["/etc/systemd/system"])
        .any(|folder| Path::new(folder).join("timers.target.wants").join(TIMER).symlink_metadata().is_ok());
    let by_cron = Path::new("/etc/cron.weekly/fstrim").exists();
    if !works || !there || on || by_cron || root.has("discard") {
        return None;
    }
    let help = remedy(
        "trim",
        t("TRIM einschalten", "Switch on TRIM"),
        t("Meldet der SSD einmal in der Woche, was frei ist", "Tells the SSD once a week what is free"),
        t(
            "Gelöschte Dateien lassen sich danach kaum noch zurückholen.",
            "Deleted files can hardly be recovered after that.",
        ),
        true,
        Plan::Changes(vec![Change::Unit { name: TIMER.to_owned(), user: false, on: true }]),
    );
    Some(trim_off(t("fstrim.timer ist aus", "fstrim.timer is off"), help))
}

/// What the drives say about themselves, through the service that asks them as root anyway.
fn health() -> Vec<Card> {
    // Without `--auto-start=no` the question alone would start the service on a server.
    let args = [
        "--system",
        "--auto-start=no",
        "--json=short",
        "call",
        "org.freedesktop.UDisks2",
        "/org/freedesktop/UDisks2",
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
    ];
    ask("/usr/bin/busctl", &args).map(|text| sick_drives(&text)).unwrap_or_default()
}

fn sick_drives(json: &str) -> Vec<Card> {
    let Ok(all) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let Some(objects) = all["data"][0].as_object() else { return Vec::new() };
    let drive = |(path, about): (&String, &Value)| {
        let get = |part: &str, name: &str| about[format!("org.freedesktop.UDisks2.{part}")][name]["data"].clone();
        let id = path.rsplit('/').next().unwrap_or(path);
        let model = get("Drive", "Model").as_str().unwrap_or(id).to_owned();
        if get("Drive.Ata", "SmartFailing") == Value::Bool(true) {
            let sign = t("sagt einen Ausfall voraus (SMART)", "predicts a failure (SMART)");
            return Some(drive_sick(id, &model, sign));
        }
        let warnings = get("NVMe.Controller", "SmartCriticalWarning");
        let bit = |warning: &Value| match warning.as_str() {
            Some("spare") => 0b0001,
            Some("degraded") => 0b0100,
            Some("readonly" | "pmr_readonly") => 0b1000,
            Some("volatile_mem") => 0b1_0000,
            _ => 0,
        };
        let warning = warnings.as_array()?.iter().map(bit).fold(0, |all, one| all | one);
        nvme_health(id, &model, warning, 0)
    };
    objects.iter().filter_map(drive).collect()
}

// --- memory ---

/// `pressure` says for how much of the last five minutes programs had to wait for memory. Some systems switch it off,
/// then what was moved to the drive has to do.
fn memory(info: &str, pressure: &str) -> Option<Card> {
    let field = |name: &str| {
        let line = info.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        line.split_whitespace().next()?.parse::<u64>().ok().map(|kb| kb * 1024)
    };
    let (total, free) = (field("MemTotal")?, field("MemAvailable")?);
    let swapped = field("SwapTotal")?.saturating_sub(field("SwapFree")?);
    let waited = pressure
        .lines()
        .find(|line| line.starts_with("some "))
        .and_then(|line| line.split("avg300=").nth(1)?.split(' ').next()?.parse::<f64>().ok());
    let full = match waited {
        Some(percent) => percent >= 10.0,
        None => free < total / 10 && swapped > total / 4,
    };
    full.then(|| memory_full(free, total, swapped))
}

// --- power ---

fn power() -> Option<Card> {
    if on_battery() {
        return None;
    }
    let profile = PROFILES.iter().find_map(|(name, path)| {
        let args = ["--system", "--auto-start=no", "get-property", name, path, name, "ActiveProfile"];
        Some((*name, *path, ask("/usr/bin/busctl", &args)?))
    });
    let cpu = |file: &str| read(format!("/sys/devices/system/cpu/cpu0/cpufreq/{file}")).trim().to_owned();
    let (saver, measured) = saving(
        profile.as_ref().map(|(.., answer)| answer.as_str()),
        read("/etc/tuned/active_profile").trim(),
        (&cpu("scaling_driver"), &cpu("scaling_governor")),
        (cpu("scaling_max_freq").parse().ok(), cpu("cpuinfo_max_freq").parse().ok()),
    )?;
    let help = match (saver, profile) {
        (Saver::Profile, Some((name, path, _))) => Some(balanced(name, path)),
        (Saver::Tuned, _) => TUNED.iter().find(|tool| Path::new(tool).exists()).map(|tool| recommended(tool)),
        _ => None,
    };
    let mut card = power_saving(measured, help);
    if card.help.is_none() {
        // A change by us would be gone with the next start, and the tool would set it again. So: where to look.
        let place = t(
            "Eingestellt hat das meist ein Werkzeug wie TLP (/etc/tlp.conf), auto-cpufreq oder cpupower, dort lässt es sich ändern.",
            "Usually a tool such as TLP (/etc/tlp.conf), auto-cpufreq or cpupower has set this, and there it can be changed.",
        );
        card.what = fill("{} {}", "{} {}", &[&card.what, &place]);
    }
    Some(card)
}

/// The service for power profiles, `power-profiles-daemon` or the one of tuned (`tuned-ppd`), which has no program of
/// its own. The new name first, then the one of older systems.
const PROFILES: [(&str, &str); 2] = [
    ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles"),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];
/// Fedora has it in `bin` since it has only one folder for programs.
const TUNED: [&str; 2] = ["/usr/sbin/tuned-adm", "/usr/bin/tuned-adm"];

const MORE_POWER: (&str, &str) =
    ("Der Computer braucht unter Last mehr Strom.", "The computer uses more power under load.");

/// Whoever sits at the computer may switch the profile.
fn balanced(name: &str, path: &str) -> Help {
    let args = ["--system", "set-property", name, path, name, "ActiveProfile", "s", "balanced"];
    remedy(
        "power",
        t("Energieprofil „Ausgewogen“", "Power profile “Balanced”"),
        t("Der Prozessor darf wieder schneller laufen", "The processor may run faster again"),
        t(MORE_POWER.0, MORE_POWER.1),
        false,
        Plan::Command(vec![command("/usr/bin/busctl", &args)]),
    )
}

/// What tuned itself recommends for this computer.
fn recommended(tool: &str) -> Help {
    remedy(
        "power",
        t("Von tuned empfohlenes Profil", "The profile tuned recommends"),
        t(
            "tuned wählt wieder selbst das Profil, das zu diesem Computer passt",
            "tuned chooses the profile that fits this computer itself again",
        ),
        t(MORE_POWER.0, MORE_POWER.1),
        true,
        Plan::Command(vec![command(tool, &["auto_profile"])]),
    )
}

/// Is there a battery, and is nothing plugged in?
fn on_battery() -> bool {
    let supplies: Vec<PathBuf> =
        fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    let is = |supply: &PathBuf, kind: &str| read(supply.join("type")).trim() == kind;
    // The batteries of a mouse say "Device".
    let own = |supply: &PathBuf| is(supply, "Battery") && read(supply.join("scope")).trim() != "Device";
    supplies.iter().any(own)
        && !supplies.iter().any(|supply| !is(supply, "Battery") && number(supply.join("online")) == Some(1))
}

/// Who slows the processor down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Saver {
    Profile,
    Tuned,
    /// The kernel was told to, by whatever tool
    Kernel,
}

/// `speeds` is what the processor is allowed and what it could do.
fn saving(
    profile: Option<&str>,
    tuned: &str,
    (driver, governor): (&str, &str),
    speeds: (Option<u64>, Option<u64>),
) -> Option<(Saver, Text)> {
    if profile.is_some_and(|answer| answer.contains("\"power-saver\"")) {
        return Some((Saver::Profile, t("Energieprofil „Energiesparen“", "Power profile “Power saver”")));
    }
    if tuned.contains("powersave") {
        return Some((Saver::Tuned, t(&format!("tuned-Profil {tuned}"), &format!("tuned profile {tuned}"))));
    }
    // The drivers of Intel and AMD call their normal setting "powersave" too.
    if governor == "powersave" && !driver.contains("pstate") {
        let text = t("Der Regler des Prozessors steht auf „powersave“", "The processor governor is “powersave”");
        return Some((Saver::Kernel, text));
    }
    let (allowed, possible) = (speeds.0?, speeds.1?);
    let percent = allowed * 100 / possible.max(1);
    (percent < 90).then(|| {
        let text = t(
            &format!("Der Prozessor darf höchstens {percent} Prozent"),
            &format!("The processor may use {percent} percent at most"),
        );
        (Saver::Kernel, text)
    })
}

// --- restart and start ---

fn restart() -> Option<Card> {
    // Debian and Ubuntu, openSUSE, and Fedora Silverblue and its relatives leave a mark.
    let marks = ["/run/reboot-required", "/run/reboot-needed", "/run/ostree/staged-deployment"];
    let marked = marks.iter().any(|mark| Path::new(mark).exists());
    let modules = Path::new("/usr/lib/modules");
    let running = read("/proc/sys/kernel/osrelease");
    // The kernel of WSL comes from Windows.
    let of_us = !running.contains("microsoft") && !running.trim().is_empty();
    let started = SystemTime::now().checked_sub(uptime());
    let new_kernel = || started.is_some_and(|started| newer_kernel(modules, running.trim(), started));
    if !marked && !(of_us && (kernel_gone(modules, running.trim()) || new_kernel())) && !updated_since_start() {
        return None;
    }
    let why = t(
        "Ein Update ist erst nach dem Neustart fertig. Bis dahin laufen die alten Teile weiter.",
        "An update is only finished after the restart. Until then the old parts keep running.",
    );
    Some(restart_due(uptime(), why, None))
}

/// Arch replaces the kernel on the spot. Until the restart new drivers can no longer be loaded.
fn kernel_gone(modules: &Path, running: &str) -> bool {
    kernels(modules).next().is_some() && !modules.join(running).exists()
}

/// Debian and Void put the new kernel beside the old one and leave no mark. One that was there before the start does
/// not count: then the user has chosen the older one.
fn newer_kernel(modules: &Path, running: &str, started: SystemTime) -> bool {
    // "-cloud-amd64" and "-amd64" are two different ones, side by side for good.
    let kind = |version: &str| version.find(|c: char| c.is_ascii_alphabetic()).map(|at| version[at..].to_owned());
    kernels(modules).any(|(version, installed)| {
        installed > started && kind(&version) == kind(running) && compare(&version, running).is_gt()
    })
}

/// The kernels with their drivers, and when those were last put in order. That happens when a kernel is installed.
fn kernels(modules: &Path) -> impl Iterator<Item = (String, SystemTime)> {
    fs::read_dir(modules)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("kernel").is_dir())
        .filter_map(|entry| {
            let changed = entry.metadata().and_then(|meta| meta.modified()).ok()?;
            Some((entry.file_name().into_string().ok()?, changed))
        })
}

/// The same question `dnf needs-restarting -r` asks, but in milliseconds: was one of the parts that only a restart
/// replaces installed after the start?
fn updated_since_start() -> bool {
    let started = read("/proc/stat").lines().find_map(|line| line.strip_prefix("btime ")?.trim().parse::<u64>().ok());
    let Some(started) = started.filter(|_| !Path::new("/run/ostree-booted").exists()) else { return false };
    let format = "--qf=%{INSTALLTIME}\\n";
    let parts = [
        "kernel",
        "kernel-core",
        "kernel-default",
        "kernel-rt-core",
        "glibc",
        "linux-firmware",
        "systemd",
        "dbus-broker",
    ];
    // The exit code of rpm is the number of those that are not installed.
    let missing: Vec<i32> = (0..=parts.len() as i32).collect();
    let args: Vec<&str> = ["-q", format].into_iter().chain(parts).collect();
    let times = ask_with(&missing, PATIENCE, "/usr/bin/rpm", &args).unwrap_or_default();
    times.lines().filter_map(|line| line.trim().parse::<u64>().ok()).any(|time| time > started)
}

fn start_time() -> Option<Card> {
    let took = until_ready(&ask("/usr/bin/systemd-analyze", &["time"])?)?;
    // Up to here nothing is wrong, servers with many services need it.
    if took < Duration::from_secs(45) {
        return None;
    }
    let seconds = took.as_secs();
    let blame = ask("/usr/bin/systemd-analyze", &["blame", "--no-pager"]).unwrap_or_default();
    let slowest = blame.lines().next().and_then(|line| line.trim().rsplit_once(' '));
    let measured = match slowest {
        Some((longest, unit)) => t(
            &format!("{seconds} Sekunden, am längsten {unit} ({longest})"),
            &format!("{seconds} seconds, longest {unit} ({longest})"),
        ),
        None => t(&format!("{seconds} Sekunden"), &format!("{seconds} seconds")),
    };
    Some(card(
        "start",
        Level::Hint,
        t("Der Start dauert lange", "Starting takes long"),
        t(
            "Dienste starten gleichzeitig und warten aufeinander, der langsamste ist deshalb nur ein Hinweis. Schalten Sie ab, was Sie nicht brauchen.",
            "Services start at the same time and wait for each other, so the slowest one is only a hint. Switch off what you do not need.",
        ),
        Some(measured),
        Some(Help::Tab("background")),
    ))
}

/// From "graphical.target reached after 1min 4.298s in userspace." The sum in the first line also counts services that
/// were only started much later, so it is of no use.
fn until_ready(text: &str) -> Option<Duration> {
    let took = text.split(" reached after ").nth(1)?.split(" in userspace").next()?;
    let mut seconds = 0.0;
    for piece in took.split_whitespace() {
        let units = [("min", 60.0), ("ms", 0.001), ("h", 3600.0), ("s", 1.0)];
        let (value, unit) = units.iter().find_map(|(name, unit)| Some((piece.strip_suffix(name)?, unit)))?;
        seconds += value.parse::<f64>().ok()? * unit;
    }
    Duration::try_from_secs_f64(seconds).ok()
}

// --- build folders ---

pub(super) fn project_roots(cx: &Context) -> Vec<PathBuf> {
    cx.var("HOME").map(PathBuf::from).into_iter().collect()
}

pub(super) fn supports_dev_drive() -> bool {
    false
}

pub(super) fn on_dev_drive(_folder: &Path) -> bool {
    false
}

/// The search of GNOME and KDE leaves out most build folders by itself, so only what it really used counts.
pub(super) fn search_index(_cx: &Context, items: &[Item], _folders: &[PathBuf]) -> Option<Card> {
    const INDEXERS: &[&str] = &[
        "baloo_file",
        "baloo_file_extractor",
        "tracker-miner-fs-3",
        "tracker-extract-3",
        "localsearch-3",
        "localsearch-extractor-3",
    ];
    let cpu: Duration = items.iter().filter(|item| runs_file(item, INDEXERS)).map(|item| item.cpu).sum();
    if cpu < Duration::from_secs(600) || cpu * 50 < uptime() {
        return None;
    }
    let minutes = cpu.as_secs() / 60;
    Some(card(
        "search-index",
        Level::Hint,
        t("Die Suche im Hintergrund arbeitet viel", "The search in the background works a lot"),
        t(
            "Sie liest jede geänderte Datei neu. Nehmen Sie Ordner mit vielen Änderungen in den Einstellungen der Suche aus, zum Beispiel Ihre Projekte.",
            "It reads every changed file again. Exclude folders with many changes in the settings of the search, such as your projects.",
        ),
        Some(t(
            &format!("{minutes} Minuten Rechenzeit seit dem Start"),
            &format!("{minutes} minutes of processor time since the start"),
        )),
        Some(Help::Tab("background")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTS: &str = "28 1 8:1 / / rw,relatime shared:1 - ext4 /dev/root rw,discard,errors=remount-ro\n\
        30 28 0:25 / /proc rw,nosuid shared:5 - proc proc rw\n\
        52 50 8:15 / /mnt/my\\040disk rw,relatime - xfs /dev/sdb1 rw\n\
        60 28 7:4 / /snap/jq/32 ro,nodev - squashfs /dev/loop4 ro\n";

    #[test]
    fn mounts_on_drives_are_told_from_the_rest() {
        let all = mounts(MOUNTS);
        assert_eq!(all.iter().map(|mount| mount.point.as_str()).collect::<Vec<_>>(), ["/", "/mnt/my disk"]);
        assert!(all[0].has("discard") && all[0].has("errors") && !all[1].has("discard"));
    }

    #[test]
    fn memory_is_full_when_programs_wait_for_it() {
        let info = "MemTotal: 16000000 kB\nMemAvailable: 1000000 kB\nSwapTotal: 8000000 kB\nSwapFree: 2000000 kB\n";
        let waits = |percent: &str| format!("some avg10=0.00 avg60=0.00 avg300={percent} total=0\nfull avg10=0.00\n");
        assert!(memory(info, &waits("23.51")).is_some());
        assert!(memory(info, &waits("0.40")).is_none(), "full, but nobody waits");
        assert!(memory(info, "").is_some(), "the kernel does not tell, so swap decides");
        assert!(memory(&info.replace("SwapFree: 2", "SwapFree: 7"), "").is_none());
    }

    #[test]
    fn drives_of_udisks_are_judged_by_their_own_word() {
        let json = r#"{"type":"a{oa{sa{sv}}}","data":[{
            "/org/freedesktop/UDisks2/drives/Good":{"org.freedesktop.UDisks2.Drive":{"Model":{"type":"s","data":"Good"}},
                "org.freedesktop.UDisks2.Drive.Ata":{"SmartFailing":{"type":"b","data":false}}},
            "/org/freedesktop/UDisks2/drives/Old":{"org.freedesktop.UDisks2.Drive":{"Model":{"type":"s","data":"Old"}},
                "org.freedesktop.UDisks2.Drive.Ata":{"SmartFailing":{"type":"b","data":true}}},
            "/org/freedesktop/UDisks2/drives/Warm":{"org.freedesktop.UDisks2.Drive":{"Model":{"type":"s","data":"Warm"}},
                "org.freedesktop.UDisks2.NVMe.Controller":{"SmartCriticalWarning":{"type":"as","data":["temperature"]}}},
            "/org/freedesktop/UDisks2/drives/Spent":{"org.freedesktop.UDisks2.Drive":{"Model":{"type":"s","data":"Spent"}},
                "org.freedesktop.UDisks2.NVMe.Controller":{"SmartCriticalWarning":{"type":"as","data":["temperature","spare"]}}}
        }]}"#;
        let ids: Vec<String> = sick_drives(json).into_iter().map(|card| card.id).collect();
        assert_eq!(ids, ["speed:disk-health:Old", "speed:disk-health:Spent"]);
        assert!(sick_drives("Call failed: Unit not found").is_empty());
    }

    #[test]
    fn the_normal_setting_of_intel_and_amd_is_no_saving() {
        let full = (Some(4_000_000), Some(4_000_000));
        assert_eq!(saving(Some("s \"balanced\"\n"), "", ("intel_pstate", "powersave"), full), None);
        let who = |profile, tuned, cpu, speeds| saving(profile, tuned, cpu, speeds).map(|(saver, _)| saver);
        // tuned sets both then, and its profile is the one to change.
        let ppd = who(Some("s \"power-saver\"\n"), "powersave", ("intel_pstate", "powersave"), full);
        assert_eq!(ppd, Some(Saver::Profile));
        assert_eq!(who(None, "powersave", ("", ""), (None, None)), Some(Saver::Tuned));
        assert_eq!(who(None, "", ("acpi-cpufreq", "powersave"), full), Some(Saver::Kernel));
        let half = saving(None, "balanced", ("amd-pstate-epp", "powersave"), (Some(2_000_000), Some(4_000_000)));
        assert!(half.is_some_and(|(saver, text)| saver == Saver::Kernel && text.en.contains("50 percent")));
    }

    /// Needs a service for power profiles or tuned, so it only says something where one of them runs.
    #[test]
    fn system_what_the_power_card_offers_helps() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let _turn = super::super::TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let ask = |program: &str, args: &[&str]| ask_with(&[0], Duration::from_secs(30), program, args);
        let by_profile = PROFILES.into_iter().any(|(name, path)| {
            let set = ["--system", "set-property", name, path, name, "ActiveProfile", "s", "power-saver"];
            ask("/usr/bin/busctl", &set).is_some()
        });
        if !by_profile && !TUNED.iter().any(|tool| ask(tool, &["profile", "powersave"]).is_some()) {
            return;
        }
        let offer = super::super::finding(&Context::new(), "speed:power").expect("the card has a way out");
        assert_eq!(offer.admin, !by_profile);
        let folder = tempfile::tempdir().unwrap();
        let journal = crate::journal::Journal::at(folder.path().to_path_buf(), true);
        let report = crate::sweep(&[offer], &journal, &crate::Progress::new());
        assert!(report.open.is_empty(), "{report:?}");
        // A service that was only started by the question needs a moment.
        let changed = (0..20).any(|_| {
            let changed = power().is_none();
            if !changed {
                thread::sleep(PATIENCE);
            }
            changed
        });
        assert!(changed, "still saving");
        println!("changed the power profile, by a service: {by_profile}");
    }

    #[test]
    fn the_start_is_measured_until_the_computer_is_ready() {
        let text = "Startup finished in 1.079s (kernel) + 1min 38.494s (userspace) = 1min 39.574s \n\
                    graphical.target reached after 1min 11.298s in userspace.\n";
        assert_eq!(until_ready(text), Some(Duration::from_millis(71_298)));
        assert_eq!(until_ready("Bootup is not yet finished.\n"), None);
    }

    #[test]
    fn a_kernel_installed_after_the_start_waits_for_the_restart() {
        let dir = tempfile::tempdir().unwrap();
        let before = SystemTime::now() - Duration::from_secs(60);
        let after = SystemTime::now() + Duration::from_secs(60);
        let there = |running: &str, started| newer_kernel(dir.path(), running, started);
        for version in ["6.1.0-9-amd64", "6.1.0-28-amd64", "6.1.0-30-cloud-amd64"] {
            fs::create_dir_all(dir.path().join(version).join("kernel")).unwrap();
        }
        assert!(there("6.1.0-9-amd64", before));
        assert!(!there("6.1.0-28-amd64", before), "the other one is of another kind");
        assert!(!there("6.1.0-9-amd64", after), "it was there at the start, so the old one was chosen");
        assert!(kernel_gone(dir.path(), "6.1.0-8-amd64") && !kernel_gone(dir.path(), "6.1.0-9-amd64"));
    }
}
