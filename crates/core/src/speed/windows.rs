//! What Windows says about itself. All of it works without administrator rights: drives are opened without any access,
//! only to ask for their properties.

use super::{
    Card, Help, Level, card, drive_full, drive_sick, hard_disk, is_virtual, memory_short, nvme_health, power_saving,
};
use super::{choice, remedy, restart_due, trim_off};
use crate::background::Item;
use crate::context::{self, Context};
use crate::finding::{Change, Fixed, Plan, RegData};
use crate::key::{Key, wide};
use crate::system::{self, command, system32};
use crate::text::{Text, t};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemPerformanceInformation};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW,
    GetDriveTypeW, GetLogicalDrives, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_QUERY_PERSISTENT_VOLUME_STATE, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_PREDICT_FAILURE,
    IOCTL_STORAGE_QUERY_PROPERTY, NVMeDataTypeLogPage, PERSISTENT_VOLUME_STATE_DEV_VOLUME, ProtocolTypeNvme,
    STORAGE_PROPERTY_ID, StorageDeviceProperty, StorageDeviceProtocolSpecificProperty,
    StorageDeviceSeekPenaltyProperty, StorageDeviceTrimProperty,
};
use windows::Win32::System::Power::SYSTEM_POWER_STATUS;
use windows::Win32::System::Power::{GetSystemPowerStatus, PowerGetActiveScheme, PowerReadACValueIndex};
use windows::Win32::System::ProcessStatus::{
    ENUM_PAGE_FILE_INFORMATION, EnumPageFilesW, GetPerformanceInfo, PERFORMANCE_INFORMATION,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::SystemServices::{
    GUID_MAX_POWER_SAVINGS, GUID_PROCESSOR_SETTINGS_SUBGROUP, GUID_PROCESSOR_THROTTLE_MAXIMUM,
};
use windows::core::{BOOL, GUID, PCWSTR};

/// Everything here takes some milliseconds together.
pub(super) fn quick(_cx: &Context, found: &(dyn Fn(Card) + Sync)) {
    drives(system::drive(), found);
    trim().map(found);
    power().map(found);
    memory().map(found);
    restart().map(found);
}

/// Windows has no program that would have to be asked.
pub(super) fn slow(_cx: &Context, _found: &(dyn Fn(Card) + Sync)) {}

pub(super) fn uptime() -> Duration {
    // SAFETY: takes nothing.
    Duration::from_millis(unsafe { GetTickCount64() })
}

// --- drives ---

/// The letters of all drives that are built in, such as `C:`.
fn fixed_drives() -> Vec<String> {
    const FIXED: u32 = 3;
    // SAFETY: takes nothing.
    let there = unsafe { GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(|(bit, _)| there & (1 << bit) != 0)
        .map(|(_, letter)| format!("{letter}:"))
        .filter(|drive| {
            let root = wide(&format!("{drive}\\"));
            // SAFETY: `root` ends with zero and lives during the call.
            unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == FIXED }
        })
        .collect()
}

fn drives(system: &str, found: &(dyn Fn(Card) + Sync)) {
    // Several letters can lie on one drive.
    let mut disks: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for drive in fixed_drives() {
        let is_system = drive.eq_ignore_ascii_case(system);
        let root = wide(&format!("{drive}\\"));
        let (mut free, mut total) = (0, 0);
        // SAFETY: `root` ends with zero, both numbers are valid memory for the results.
        let asked = unsafe { GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), None, Some(&mut total), Some(&mut free)) };
        if asked.is_ok() {
            drive_full(&drive, is_system, free, total).map(found);
        }
        let Some(disk) = Disk::open(&drive) else { continue };
        if is_system && disk.flag(StorageDeviceSeekPenaltyProperty) == Some(true) {
            let model = disk.model();
            if !is_virtual(&model) {
                found(hard_disk(&model));
            }
        }
        if let Some(number) = disk.number() {
            disks.entry(number).or_default().push(drive);
        }
    }
    for (number, letters) in disks {
        let Some(disk) = Disk::open(&format!("PhysicalDrive{number}")) else { continue };
        let name = format!("{} ({})", disk.model(), letters.join(" "));
        let card = match disk.nvme_log() {
            Some((warning, spent)) => nvme_health(&letters[0][..1], &name, warning, spent),
            None if disk.fails_soon() => {
                let sign = t("sagt einen Ausfall voraus (SMART)", "predicts a failure (SMART)");
                Some(drive_sick(&letters[0][..1], &name, sign))
            }
            None => None,
        };
        card.map(found);
    }
}

struct Disk(HANDLE);

impl Drop for Disk {
    fn drop(&mut self) {
        // SAFETY: the handle comes from CreateFileW and is closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Disk {
    /// `C:` or `PhysicalDrive0`. No access is asked for, so everybody may do it, and only questions are possible.
    fn open(name: &str) -> Option<Self> {
        Self::at(&format!(r"\\.\{name}"))
    }

    fn at(path: &str) -> Option<Self> {
        let path = wide(path);
        // SAFETY: `path` ends with zero and lives during the call.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                // Only folders need this, for drives it means nothing.
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        };
        handle.ok().map(Self)
    }

    /// Asks the driver. The answer has as many bytes as it wrote, at most 1024.
    fn ask(&self, code: u32, input: &[u8]) -> Option<Vec<u8>> {
        let mut out = vec![0u8; 1024];
        let mut got = 0;
        let from: Option<*const c_void> = (!input.is_empty()).then(|| input.as_ptr().cast());
        // SAFETY: both buffers are passed with their length and live during the call, which waits for the answer.
        let asked = unsafe {
            DeviceIoControl(
                self.0,
                code,
                from,
                input.len() as u32,
                Some(out.as_mut_ptr().cast()),
                out.len() as u32,
                Some(&mut got),
                None,
            )
        };
        out.truncate(got as usize);
        asked.is_ok().then_some(out)
    }

    /// `STORAGE_PROPERTY_QUERY`: the property, the kind of query (0, the standard one), and what belongs to it.
    fn property(&self, id: STORAGE_PROPERTY_ID, more: &[u8]) -> Option<Vec<u8>> {
        let mut query = Vec::with_capacity(8 + more.len().max(4));
        query.extend(id.0.to_le_bytes());
        query.extend(0u32.to_le_bytes());
        query.extend(more);
        query.resize(query.len().max(12), 0);
        self.ask(IOCTL_STORAGE_QUERY_PROPERTY, &query)
    }

    /// Seek penalty and TRIM answer with version, size and one byte for yes or no.
    fn flag(&self, id: STORAGE_PROPERTY_ID) -> Option<bool> {
        self.property(id, &[])?.get(8).map(|byte| *byte != 0)
    }

    /// The name of the maker and of the model from `STORAGE_DEVICE_DESCRIPTOR`.
    fn model(&self) -> String {
        let Some(answer) = self.property(StorageDeviceProperty, &[]) else { return String::new() };
        let text = |field: usize| {
            let at = u32_at(&answer, field).filter(|at| *at != 0)? as usize;
            let bytes = answer.get(at..)?.split(|byte| *byte == 0).next()?;
            Some(String::from_utf8_lossy(bytes).trim().to_owned())
        };
        // Many SATA drives only have a model. "ATA" and "NVMe" name the plug, not the maker.
        let maker = text(12).filter(|maker| !["", "ATA", "NVMe"].contains(&maker.as_str()));
        maker.into_iter().chain(text(16)).collect::<Vec<_>>().join(" ")
    }

    /// The number in `PhysicalDrive0`, from `STORAGE_DEVICE_NUMBER`.
    fn number(&self) -> Option<u32> {
        u32_at(&self.ask(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[])?, 4)
    }

    /// What the drive itself concludes from its SMART values. NVMe drives do not answer this one.
    fn fails_soon(&self) -> bool {
        self.ask(IOCTL_STORAGE_PREDICT_FAILURE, &[]).and_then(|answer| u32_at(&answer, 0)).is_some_and(|sign| sign != 0)
    }

    /// Warnings and the share of the promised life that is spent, from the health log of an NVMe drive.
    fn nvme_log(&self) -> Option<(u8, u8)> {
        const HEALTH: u32 = 2;
        const HEAD: u32 = 40;
        const LOG: u32 = 512;
        // STORAGE_PROTOCOL_SPECIFIC_DATA: protocol, kind, page, sub value, where the log goes, its length, four unused
        let query = [ProtocolTypeNvme.0 as u32, NVMeDataTypeLogPage.0 as u32, HEALTH, 0, HEAD, LOG, 0, 0, 0, 0];
        let mut bytes: Vec<u8> = query.iter().flat_map(|number| number.to_le_bytes()).collect();
        // The driver wants room for the log in the question as well.
        bytes.resize((HEAD + LOG) as usize, 0);
        let answer = self.property(StorageDeviceProtocolSpecificProperty, &bytes)?;
        let log = answer.get(8 + HEAD as usize..).filter(|log| log.len() >= LOG as usize)?;
        // No drive is at zero degrees Kelvin: then the log was not filled.
        (log[1] != 0 || log[2] != 0).then(|| (log[0], log[5]))
    }
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn trim() -> Option<Card> {
    let off = Key::open(r"HKLM\SYSTEM\CurrentControlSet\Control\FileSystem")?.number("DisableDeleteNotification")? == 1;
    let supported =
        |drive: &String| Disk::open(drive).and_then(|disk| disk.flag(StorageDeviceTrimProperty)) == Some(true);
    let drives: Vec<String> = if off { fixed_drives().into_iter().filter(supported).collect() } else { Vec::new() };
    if drives.is_empty() {
        return None;
    }
    let on = command(system32().join("fsutil.exe"), &["behavior", "set", "disabledeletenotify", "0"]);
    let help = remedy(
        "trim",
        t("TRIM einschalten", "Switch on TRIM"),
        t("Windows meldet der SSD wieder, was gelöscht ist", "Windows tells the SSD again what was deleted"),
        t(
            "Gelöschte Dateien lassen sich mit Rettungsprogrammen kaum noch zurückholen. Das ist der Zustand ab Werk.",
            "Recovery programs can hardly bring back deleted files any more. This is how Windows comes.",
        ),
        true,
        Plan::Command(vec![on]),
    );
    let list = drives.join(" ");
    Some(trim_off(t(&format!("SSD {list}"), &format!("SSD {list}")), help))
}

// --- what can be done without ---

const CAPTURE: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\GameDVR";
const EDGE: &str = r"HKLM\SOFTWARE\Policies\Microsoft\Edge";
const WIDGETS: &str = r"HKLM\SOFTWARE\Policies\Microsoft\Dsh";
/// "Best performance", the highest place of the same slider as [`BEST_EFFICIENCY`]
const BEST_PERFORMANCE: &str = "ded574b5-45a0-4f42-8737-46345c09c238";

/// Only what has an effect somebody has measured, or that Microsoft names itself. Nothing about the many switches whose
/// effect nobody has ever shown.
/// <https://support.microsoft.com/windows/b3b3ef5b-5953-fb6a-2528-4bbed82fba96>
pub(super) fn choices(found: &(dyn Fn(Card) + Sync)) {
    let number = |key: &str, name: &str| Key::open(key)?.number(name);
    let version = Key::open(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let build = version.and_then(|key| key.text("CurrentBuildNumber")?.parse::<u32>().ok()).unwrap_or(0);
    // Built in since version 1709, and it is on until somebody says no.
    if number(CAPTURE, "AppCaptureEnabled") != Some(0) {
        let always = number(CAPTURE, "HistoricalCaptureEnabled") == Some(1);
        found(choice(
            "game-capture",
            t("Spiele aufzeichnen", "Recording games"),
            t(
                "Windows hält die Aufnahme von Spielen bereit. Läuft sie im Hintergrund mit, kostet das Bilder pro Sekunde. Ohne sie gibt es keine Mitschnitte über die Game Bar (Windows-Taste und G) mehr.",
                "Windows keeps the recording of games ready. When it runs along in the background it costs frames per second. Without it there are no more recordings through the Game Bar (Windows key and G).",
            ),
            always.then(|| t("Nimmt im Hintergrund auf", "Records in the background")),
            off(
                "game-capture",
                t("Aufzeichnen von Spielen abschalten", "Switch off recording games"),
                false,
                &[(CAPTURE, "AppCaptureEnabled"), (CAPTURE, "HistoricalCaptureEnabled")],
            ),
        ));
    }
    let has_edge = Key::open(r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\msedge.exe").is_some();
    if has_edge && ["StartupBoostEnabled", "BackgroundModeEnabled"].iter().any(|name| number(EDGE, name) != Some(0)) {
        found(choice(
            "edge-background",
            t("Microsoft Edge läuft im Hintergrund", "Microsoft Edge runs in the background"),
            t(
                "Edge startet mit Windows und bleibt nach dem Schließen im Speicher, damit es schneller aufgeht. Wer einen anderen Browser nutzt, hat davon nichts. Danach öffnet Edge etwas langsamer und zeigt „Von Ihrer Organisation verwaltet“ an.",
                "Edge starts with Windows and stays in memory after closing, so it opens faster. Whoever uses another browser gains nothing. Afterwards Edge opens a little slower and shows “Managed by your organization”.",
            ),
            None,
            off(
                "edge-background",
                t("Edge nicht mehr im Hintergrund", "No more Edge in the background"),
                true,
                &[(EDGE, "StartupBoostEnabled"), (EDGE, "BackgroundModeEnabled")],
            ),
        ));
    }
    // Windows 11
    if build >= 22_000 && number(WIDGETS, "AllowNewsAndInterests") != Some(0) {
        found(choice(
            "widgets",
            t("Widgets in der Taskleiste", "Widgets in the taskbar"),
            t(
                "Wetter und Nachrichten laden ständig nach und belegen Speicher. Danach fehlt das Widget-Feld in der Taskleiste.",
                "Weather and news keep loading and use memory. Afterwards the widgets board is missing in the taskbar.",
            ),
            None,
            off("widgets", t("Widgets abschalten", "Switch off widgets"), true, &[(WIDGETS, "AllowNewsAndInterests")]),
        ));
    }
    let effects = number(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "EnableTransparency");
    if effects != Some(0) {
        found(choice(
            "effects",
            t("Animationen und Transparenz", "Animations and transparency"),
            t(
                "Ohne sie reagieren Fenster und Menüs auf schwachen Computern spürbar schneller. Auf schnellen sieht man nur, dass etwas fehlt.",
                "Without them windows and menus react noticeably faster on weak computers. On fast ones it only looks plainer.",
            ),
            None,
            Help::Settings(if build >= 22_000 {
                "ms-settings:easeofaccess-visualeffects"
            } else {
                "ms-settings:easeofaccess-display"
            }),
        ));
    }
    let overlay = Key::open(r"HKLM\SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes")
        .and_then(|key| key.text("ActiveOverlayAcPowerScheme"));
    if overlay.is_none_or(|mode| !mode.eq_ignore_ascii_case(BEST_PERFORMANCE)) {
        found(choice(
            "power-mode",
            t("Energiemodus „Beste Leistung“", "Power mode “Best performance”"),
            t(
                "Der Prozessor taktet schneller hoch. Das kostet Strom, und der Lüfter wird lauter. Für Büro und Internet merkt man es kaum.",
                "The processor speeds up faster. That costs power, and the fan gets louder. For office and internet it is hardly noticeable.",
            ),
            None,
            Help::Settings("ms-settings:powersleep"),
        ));
    }
    let integrity = r"HKLM\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity";
    if number(integrity, "Enabled") == Some(1) {
        found(choice(
            "memory-integrity",
            t("Speicherintegrität", "Memory integrity"),
            t(
                "Schützt den Kern von Windows vor Schadprogrammen und kostet in Spielen je nach Computer wenige Prozent. Wir raten, sie anzulassen. Abschalten lässt sie sich unter „Gerätesicherheit“, „Kernisolierung“.",
                "Protects the core of Windows from malware and costs a few percent in games, depending on the computer. We advise to leave it on. It can be switched off under “Device security”, “Core isolation”.",
            ),
            None,
            Help::Settings("ms-settings:windowsdefender"),
        ));
    }
}

/// Sets these values to 0. The history brings back what was there.
fn off(id: &str, title: Text, admin: bool, values: &[(&str, &str)]) -> Help {
    let changes = values.iter().filter_map(|(key, name)| {
        let before = Key::open(key).and_then(|key| key.value(name));
        let after = RegData { kind: 4, data: vec![0; 4] };
        let change = Change::RegSet { key: (*key).to_owned(), name: (*name).to_owned(), before, after };
        (!matches!(&change, Change::RegSet { before, after, .. } if before.as_ref() == Some(after))).then_some(change)
    });
    let changes = Plan::Changes(changes.collect());
    let what = t("Schaltet das für diesen Computer ab.", "Switches this off on this computer.");
    let after = t("Manches gilt erst nach der nächsten Anmeldung.", "Some of it only counts after signing in again.");
    remedy(id, title, what, after, admin, changes)
}

// --- power ---

/// "Best power efficiency", the lowest place of the slider that Windows 10 and 11 lay over the power plan.
const BEST_EFFICIENCY: &str = "961cc777-2547-4f9d-8174-7d86181b8a7a";

/// Only when plugged in. On battery saving is what one wants.
fn power() -> Option<Card> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is valid memory for the result.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    if status.ACLineStatus != 1 {
        return None;
    }
    let overlay = Key::open(r"HKLM\SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes")
        .and_then(|key| key.text("ActiveOverlayAcPowerScheme"));
    let (saver_plan, most) = active_plan()?;
    let measured = saving(status.SystemStatusFlag == 1, saver_plan, overlay.as_deref(), most)?;
    // The settings only know the saver and the mode. The power plan and what is in it can only be changed in the old
    // control panel, so that is offered here.
    let help = match status.SystemStatusFlag != 1 && (saver_plan || most < 100) {
        true => faster(saver_plan, !users_may_change_plans()),
        false => Help::Settings("ms-settings:powersleep"),
    };
    Some(power_saving(measured, Some(help)))
}

/// The plan "Balanced", or the full speed of the processor in the plan that is active.
fn faster(saver_plan: bool, admin: bool) -> Help {
    const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
    let powercfg = |args: &[&str]| -> Fixed { command(system32().join("powercfg.exe"), args) };
    let (title, commands) = if saver_plan {
        (t("Energiesparplan „Ausbalanciert“", "Power plan “Balanced”"), vec![powercfg(&["/setactive", BALANCED])])
    } else {
        let full = ["/setacvalueindex", "SCHEME_CURRENT", "SUB_PROCESSOR", "PROCTHROTTLEMAX", "100"];
        (
            t("Den Prozessor nicht mehr begrenzen", "No longer limit the processor"),
            // A changed plan only counts once it is made the active one again.
            vec![powercfg(&full), powercfg(&["/setactive", "SCHEME_CURRENT"])],
        )
    };
    remedy(
        "power",
        title,
        t(
            "Der Prozessor darf am Netzteil wieder schneller laufen",
            "When plugged in the processor may run faster again",
        ),
        t(
            "Der Computer braucht unter Last mehr Strom. Zurück geht es in der Systemsteuerung unter „Energieoptionen“.",
            "The computer uses more power under load. “Power Options” in the control panel brings it back.",
        ),
        admin,
        Plan::Command(commands),
    )
}

/// On Windows 10 and 11 everybody may, on a server only administrators. The service of Windows goes by this list, the
/// same one `powercfg /getsecuritydescriptor` shows. When it cannot be read, asking for the rights does no harm.
fn users_may_change_plans() -> bool {
    let key = Key::open(r"HKLM\SYSTEM\CurrentControlSet\Control\Power\SecurityDescriptors");
    key.and_then(|key| key.text("Default")).is_some_and(|rights| users_may_write(&rights))
}

/// An entry such as `(A;CI;KRKW;;;BU)`: allowed, reading and writing keys, built-in users
fn users_may_write(rights: &str) -> bool {
    let entries = rights.split(['(', ')']).map(|entry| entry.split(';').collect::<Vec<_>>());
    entries.filter(|entry| entry.len() == 6 && entry[0] == "A" && entry[5] == "BU").any(|entry| entry[2].contains("KW"))
}

fn saving(energy_saver: bool, saver_plan: bool, overlay: Option<&str>, most: u32) -> Option<Text> {
    if energy_saver {
        Some(t("Der Energiesparmodus ist an", "Energy saver is on"))
    } else if (1..100).contains(&most) {
        Some(t(
            &format!("Der Energiesparplan erlaubt höchstens {most} Prozent"),
            &format!("The power plan allows {most} percent at most"),
        ))
    } else if saver_plan {
        Some(t("Energiesparplan „Energiesparmodus“", "Power plan “Power saver”"))
    } else if overlay.is_some_and(|guid| guid.eq_ignore_ascii_case(BEST_EFFICIENCY)) {
        Some(t("Energiemodus „Beste Energieeffizienz“", "Power mode “Best power efficiency”"))
    } else {
        None
    }
}

/// Is the active plan the one for saving, and how fast may the processor run at most, in percent?
fn active_plan() -> Option<(bool, u32)> {
    let mut plan: *mut GUID = std::ptr::null_mut();
    // SAFETY: `plan` is valid memory for the result. Windows allocates the GUID, it is freed below.
    let rc = unsafe { PowerGetActiveScheme(None, &mut plan) };
    // SAFETY: after a success `plan` points to that GUID, otherwise it is null.
    let guid = unsafe { plan.as_ref() }.filter(|_| rc.0 == 0).copied()?;
    // SAFETY: Windows allocated it, `guid` is a copy, nobody uses `plan` after this.
    unsafe { LocalFree(Some(HLOCAL(plan.cast()))) };
    let mut most = 100;
    // SAFETY: all of them live during the call, `most` is valid memory for the result.
    let rc = unsafe {
        PowerReadACValueIndex(
            None,
            Some(&guid),
            Some(&GUID_PROCESSOR_SETTINGS_SUBGROUP),
            Some(&GUID_PROCESSOR_THROTTLE_MAXIMUM),
            &mut most,
        )
    };
    Some((guid == GUID_MAX_POWER_SAVINGS, if rc.0 == 0 { most } else { 100 }))
}

// --- memory and restart ---

#[derive(Debug)]
struct Memory {
    total: u64,
    /// What all programs have asked for. It can be more than there is, the rest then lies on the drive.
    promised: u64,
    /// What lies in the page files right now, and what was written there since the start
    swapped: u64,
    moved: u64,
}

fn memory_now() -> Option<Memory> {
    let mut info = PERFORMANCE_INFORMATION::default();
    // SAFETY: `info` is valid memory of the size that is passed.
    unsafe { GetPerformanceInfo(&mut info, size_of::<PERFORMANCE_INFORMATION>() as u32) }.ok()?;
    let mut pages = 0usize;
    // SAFETY: `sum` gets the pointer to `pages`, which lives until the call returns.
    let _ = unsafe { EnumPageFilesW(Some(sum), (&raw mut pages).cast()) };
    let size = info.PageSize as u64;
    Some(Memory {
        total: info.PhysicalTotal as u64 * size,
        promised: info.CommitTotal as u64 * size,
        swapped: pages as u64 * size,
        moved: u64::from(pages_moved()?) * size,
    })
}

/// The pages written to page files since the start, the counter behind "Memory: Pages Output/sec".
fn pages_moved() -> Option<u32> {
    let mut answer = [0u8; 1024];
    let mut len = 0;
    // SAFETY: the buffer is passed with its length, `len` is valid memory for the result.
    let asked = unsafe {
        let (into, size) = (answer.as_mut_ptr().cast(), answer.len() as u32);
        NtQuerySystemInformation(SystemPerformanceInformation, into, size, &mut len)
    };
    // SYSTEM_PERFORMANCE_INFORMATION: four times 8 bytes, then counters of 4 bytes. DirtyPagesWriteCount is the 17th.
    // The test below compares it with what WMI says.
    asked.is_ok().then(|| u32_at(answer.get(..len as usize)?, 96))?
}

/// Called by Windows for every page file.
///
/// # Safety
/// `into` is the pointer given to EnumPageFilesW and points to a `usize`.
unsafe extern "system" fn sum(into: *mut c_void, info: *mut ENUM_PAGE_FILE_INFORMATION, _name: PCWSTR) -> BOOL {
    // SAFETY: see above, and `info` is valid during the call.
    unsafe { *into.cast::<usize>() += (*info).TotalInUse };
    true.into()
}

/// One look at the free memory is only a moment, a second later it can be the other way round. What lasts: the programs
/// have asked for more than there is, and on average Windows has moved the whole memory to the drive once a day.
fn memory() -> Option<Card> {
    let (now, uptime) = (memory_now()?, uptime());
    is_short(&now, uptime).then(|| memory_short(now.moved, now.total, uptime))
}

fn is_short(now: &Memory, uptime: Duration) -> bool {
    let days = (uptime.as_secs_f64() / 86_400.0).max(1.0);
    now.promised > now.total && now.swapped > now.total / 20 && now.moved as f64 > now.total as f64 * days
}

fn restart() -> Option<Card> {
    // Both keys only exist while a restart is due.
    let components = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending";
    let updates = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired";
    if Key::open(components).is_none() && Key::open(updates).is_none() {
        return None;
    }
    let why = t(
        "Ein Update ist erst nach dem Neustart fertig. Bis dahin laufen alte Teile weiter, und Windows arbeitet im Hintergrund daran.",
        "An update is only finished after the restart. Until then old parts keep running, and Windows works on it in the background.",
    );
    Some(restart_due(uptime(), why, Some(Help::Settings("ms-settings:windowsupdate"))))
}

// --- build folders ---

pub(super) fn project_roots(cx: &Context) -> Vec<PathBuf> {
    let drives = fixed_drives().into_iter().map(|drive| PathBuf::from(format!("{drive}\\")));
    cx.var("USERPROFILE").map(PathBuf::from).into_iter().chain(drives).collect()
}

/// Windows 11 since 22H2, with the updates of 2023
pub(super) fn supports_dev_drive() -> bool {
    let version = Key::open(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let build = version.and_then(|key| key.text("CurrentBuild")?.parse::<u32>().ok());
    build.is_some_and(|build| build >= 22_621)
}

pub(super) fn on_dev_drive(folder: &Path) -> bool {
    // FILE_FS_PERSISTENT_VOLUME_INFORMATION: flags, which ones are asked for, version 1, unused. NTFS does not know this
    // flag and refuses the question.
    let query = [0, PERSISTENT_VOLUME_STATE_DEV_VOLUME, 1, 0].map(u32::to_le_bytes).concat();
    let ask = || u32_at(&Disk::at(folder.to_str()?)?.ask(FSCTL_QUERY_PERSISTENT_VOLUME_STATE, &query)?, 0);
    ask().is_some_and(|state| state & PERSISTENT_VOLUME_STATE_DEV_VOLUME != 0)
}

/// The build folders the search of Windows reads, by its own list of places. Folders whose content is marked as not
/// to be indexed do not count, Cargo does that for `target`.
pub(super) fn search_index(cx: &Context, _items: &[Item], folders: &[PathBuf]) -> Option<Card> {
    const NOT_CONTENT_INDEXED: u32 = 0x2000;
    if folders.is_empty() || !context::is_running(cx.running(), "SearchIndexer") {
        return None;
    }
    let rules = r"HKLM\SOFTWARE\Microsoft\Windows Search\CrawlScopeManager\Windows\SystemIndex\WorkingSetRules";
    let key = Key::open(rules)?;
    let places: Vec<(Vec<String>, bool)> = key
        .names()
        .iter()
        .filter_map(|rule| key.child(rule))
        .filter_map(|rule| Some((place(&rule.text("URL")?)?, rule.number("Include")? != 0)))
        .collect();
    let example = folders
        .iter()
        .filter(|folder| in_index(folder, &places))
        .find(|folder| folder.metadata().is_ok_and(|meta| meta.file_attributes() & NOT_CONTENT_INDEXED == 0))?
        .display();
    Some(card(
        "search-index",
        Level::Hint,
        t("Der Suchindex liest Build-Ordner mit", "The search index reads build folders"),
        t(
            "Jeder Bau ändert dort viele Dateien, und die Suche liest sie alle neu. Nehmen Sie den Ordner mit Ihren Projekten in den Einstellungen der Suche aus.",
            "Every build changes many files there, and the search reads them all again. Exclude the folder with your projects in the settings of the search.",
        ),
        Some(t(&format!("Zum Beispiel {example}"), &format!("For example {example}"))),
        Some(Help::Settings("ms-settings:cortana-windowssearch")),
    ))
}

/// The parts of a place like `file:///C:\[volume]\Users\`. Other kinds (mail, history) are `None`.
fn place(url: &str) -> Option<Vec<String>> {
    let path = url.strip_prefix("file:///")?.to_lowercase();
    Some(path.split('\\').filter(|part| !part.is_empty() && !part.starts_with('[')).map(str::to_owned).collect())
}

/// The longest place that fits decides, `*` stands for one part.
fn in_index(folder: &Path, places: &[(Vec<String>, bool)]) -> bool {
    let folder = folder.to_string_lossy().to_lowercase();
    let parts: Vec<&str> = folder.split('\\').filter(|part| !part.is_empty()).collect();
    let fits = |place: &[String]| {
        place.len() <= parts.len() && place.iter().zip(&parts).all(|(rule, part)| crate::finding::wildcard(rule, part))
    };
    places.iter().filter(|(place, _)| fits(place)).max_by_key(|(place, _)| place.len()).is_some_and(|(_, yes)| *yes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_is_named_by_its_strongest_sign() {
        assert_eq!(saving(false, false, Some("00000000-0000-0000-0000-000000000000"), 100), None);
        assert!(saving(true, true, None, 100).unwrap().en.contains("saver"));
        assert!(saving(false, true, None, 80).unwrap().en.contains("80 percent"));
        assert!(saving(false, false, Some(&BEST_EFFICIENCY.to_uppercase()), 100).is_some());
    }

    #[test]
    fn the_longest_place_decides_what_is_indexed() {
        let rules = [
            (r"file:///C:\[12345678-9abc]\Users\", true),
            (r"file:///C:\[12345678-9abc]\Users\*\AppData\", false),
            (r"file:///C:\[12345678-9abc]\Users\alex\old\", false),
        ];
        let places: Vec<_> = rules.iter().map(|(url, yes)| (place(url).unwrap(), *yes)).collect();
        assert!(in_index(Path::new(r"C:\Users\Alex\source\app\node_modules"), &places));
        assert!(!in_index(Path::new(r"C:\Users\Alex\AppData\Local\app\build"), &places));
        assert!(!in_index(Path::new(r"C:\Users\Alex\old\app\build"), &places));
        assert!(!in_index(Path::new(r"D:\dev\app\build"), &places));
        assert_eq!(place("winrt://{S-1-5-21}/"), None);
    }

    #[test]
    fn memory_is_short_when_it_is_moved_to_the_drive_all_the_time() {
        const GB: u64 = 1 << 30;
        let day = Duration::from_secs(86_400);
        let now =
            |promised, moved| Memory { total: 16 * GB, promised: promised * GB, swapped: 2 * GB, moved: moved * GB };
        assert!(is_short(&now(20, 40), day * 2));
        assert!(!is_short(&now(20, 40), day * 3), "seldom");
        assert!(!is_short(&now(20, 15), day / 24), "not yet once");
        assert!(!is_short(&now(15, 400), day), "now there is enough");
    }

    /// Free memory changes every second. The card must not come and go with it.
    #[test]
    fn the_same_question_gets_the_same_answer() {
        let first = memory().is_some();
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(25));
            assert_eq!(memory().is_some(), first);
        }
    }

    /// The settings have no page where one could choose a power plan.
    #[test]
    fn a_power_plan_is_changed_and_not_only_shown() {
        let commands = |saver_plan| {
            let Help::Finding(offer) = faster(saver_plan, false) else { panic!("a way that leads nowhere") };
            let Plan::Command(list) = offer.plan else { panic!("no command") };
            assert!(!offer.admin && list.iter().all(|fixed| fixed.program == system32().join("powercfg.exe")));
            list.into_iter().map(|fixed| fixed.args.join(" ")).collect::<Vec<_>>()
        };
        assert_eq!(commands(true), ["/setactive 381b4222-f694-41f0-9685-ff5bb260df2e"]);
        assert_eq!(commands(false).len(), 2);
        assert!(users_may_write("O:BAG:SYD:P(A;CI;KRKW;;;BU)(A;CI;KA;;;BA)"), "Windows 11");
        assert!(!users_may_write("O:BAG:SYD:P(A;CI;KR;;;BU)(A;CI;KA;;;BA)"), "a server");
    }

    /// Slows down a computer that is thrown away, and lets the cards bring it back.
    #[test]
    fn system_what_the_cards_offer_helps() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let _turn = super::super::TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let limits = crate::run::Limits { timeout: Duration::from_secs(60), max_output: 1 << 16 };
        let run = |program: &str, args: &str| {
            let args: Vec<&str> = args.split(' ').collect();
            let never = std::sync::atomic::AtomicBool::new(false);
            let out = crate::run::run(&system32().join(program), &args, limits, &never).unwrap();
            assert!(out.success(), "{program} {args:?}");
        };
        let solve = |id: &str| {
            let offer = super::super::finding(&Context::new(), id).unwrap_or_else(|| panic!("{id} is not offered"));
            let folder = tempfile::tempdir().unwrap();
            let journal = crate::journal::Journal::at(folder.path().to_path_buf(), true);
            let report = crate::sweep(&[offer], &journal, &crate::Progress::new());
            assert!(report.open.is_empty(), "{report:?}");
            assert!(super::super::finding(&Context::new(), id).is_none(), "{id} is still offered");
        };
        run("fsutil.exe", "behavior set disabledeletenotify 1");
        solve("speed:trim");
        run("powercfg.exe", "/setactive a1841308-3541-4fab-bc81-f71556f20b4a");
        solve("speed:power");
        run("powercfg.exe", "/setacvalueindex SCHEME_CURRENT SUB_PROCESSOR PROCTHROTTLEMAX 60");
        run("powercfg.exe", "/setactive SCHEME_CURRENT");
        solve("speed:power");
        assert_eq!(active_plan(), Some((false, 100)));
    }

    /// Reads this computer: what every Windows has to answer.
    #[test]
    fn this_computer_answers() {
        assert!(!fixed_drives().is_empty());
        let memory = memory_now().unwrap();
        assert!(memory.total > 0 && memory.promised > 0, "{memory:?}");
        assert!(uptime() > Duration::from_secs(1));
        let system = std::env::var("SystemDrive").unwrap();
        assert!(Disk::open(&system).and_then(|disk| disk.number()).is_some());
        assert!(active_plan().is_some_and(|(_, most)| (1..=100).contains(&most)));
    }

    /// The place of this number is not in the documentation, so WMI is the second source.
    #[test]
    fn what_was_moved_to_the_drive_is_what_wmi_says() {
        let wmi = || {
            system::in_time(|| system::ask_wmi(r"ROOT\CIMV2", "Win32_PerfRawData_PerfOS_Memory", "PagesOutputPersec"))
        };
        // The counters of a computer can be broken or slow at first, that is no error of ours.
        let Some(before) = wmi().or_else(wmi) else { return };
        let ours = u64::from(pages_moved().unwrap());
        let after = wmi().unwrap_or(u64::MAX);
        assert!((before..=after).contains(&ours), "{before} {ours} {after}");
    }
}
