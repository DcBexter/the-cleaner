//! What Windows says about itself. All of it works without administrator rights: drives are opened without any access,
//! only to ask for their properties.

use super::{
    Card, Help, Level, card, drive_full, drive_sick, hard_disk, is_virtual, memory_full, nvme_health, power_saving,
};
use super::{remedy, restart_due, trim_off};
use crate::background::Item;
use crate::context::{self, Context};
use crate::finding::{Fixed, Plan};
use crate::system::reg::{self, Key, wide};
use crate::text::{Text, t};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_PREDICT_FAILURE, IOCTL_STORAGE_QUERY_PROPERTY, NVMeDataTypeLogPage,
    ProtocolTypeNvme, STORAGE_PROPERTY_ID, StorageDeviceProperty, StorageDeviceProtocolSpecificProperty,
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
pub(super) fn quick(cx: &Context, found: &(dyn Fn(Card) + Sync)) {
    let system = cx.var("SystemDrive").unwrap_or_else(|| "C:".to_owned());
    drives(&system, found);
    trim(cx).map(found);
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
        let path = wide(&format!(r"\\.\{name}"));
        // SAFETY: `path` ends with zero and lives during the call.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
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

fn trim(cx: &Context) -> Option<Card> {
    let off = reg::number(r"SYSTEM\CurrentControlSet\Control\FileSystem", "DisableDeleteNotification")? == 1;
    let supported =
        |drive: &String| Disk::open(drive).and_then(|disk| disk.flag(StorageDeviceTrimProperty)) == Some(true);
    let drives: Vec<String> = if off { fixed_drives().into_iter().filter(supported).collect() } else { Vec::new() };
    if drives.is_empty() {
        return None;
    }
    let fsutil = Path::new(&cx.var("SystemRoot")?).join(r"System32\fsutil.exe");
    let args = ["behavior", "set", "disabledeletenotify", "0"].map(str::to_owned).to_vec();
    let help = remedy(
        "trim",
        t("TRIM einschalten", "Switch on TRIM"),
        t("Windows meldet der SSD wieder, was gelöscht ist", "Windows tells the SSD again what was deleted"),
        t(
            "Gelöschte Dateien lassen sich mit Rettungsprogrammen kaum noch zurückholen. Das ist der Zustand ab Werk.",
            "Recovery programs can hardly bring back deleted files any more. This is how Windows comes.",
        ),
        true,
        Plan::Command(vec![Fixed { program: fsutil, args, interactive: false }]),
    );
    let list = drives.join(" ");
    Some(trim_off(t(&format!("SSD {list}"), &format!("SSD {list}")), help))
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
    let overlay = Key::open(r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes")
        .and_then(|key| key.text("", "ActiveOverlayAcPowerScheme"));
    let (saver_plan, most) = active_plan()?;
    let measured = saving(status.SystemStatusFlag == 1, saver_plan, overlay.as_deref(), most)?;
    Some(power_saving(measured, Some(Help::Settings("ms-settings:powersleep"))))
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
    free: u64,
    total: u64,
    /// What all programs have asked for. It can be more than there is, the rest then lies on the drive.
    promised: u64,
    swapped: u64,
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
        free: info.PhysicalAvailable as u64 * size,
        total: info.PhysicalTotal as u64 * size,
        promised: info.CommitTotal as u64 * size,
        swapped: pages as u64 * size,
    })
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

/// One look is only a moment. What makes it lasting: the programs have asked for more than there is, and Windows has
/// already moved a part of it to the drive.
fn memory() -> Option<Card> {
    let now = memory_now()?;
    let full = now.free < now.total / 10 && now.promised > now.total && now.swapped > now.total / 20;
    full.then(|| memory_full(now.free, now.total, now.swapped))
}

fn restart() -> Option<Card> {
    // Both keys only exist while a restart is due.
    let components = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending";
    let updates = r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired";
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
pub(super) fn has_dev_drive() -> bool {
    let build = Key::open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").and_then(|key| key.text("", "CurrentBuild"));
    build.and_then(|build| build.parse::<u32>().ok()).is_some_and(|build| build >= 22_621)
}

/// The build folders the search of Windows reads, by its own list of places. Folders whose content is marked as not
/// to be indexed do not count, Cargo does that for `target`.
pub(super) fn search_index(cx: &Context, _items: &[Item], folders: &[PathBuf]) -> Option<Card> {
    const NOT_CONTENT_INDEXED: u32 = 0x2000;
    if folders.is_empty() || !context::is_running(cx.running(), "SearchIndexer") {
        return None;
    }
    let rules = r"SOFTWARE\Microsoft\Windows Search\CrawlScopeManager\Windows\SystemIndex\WorkingSetRules";
    let key = Key::open(rules)?;
    let places: Vec<(Vec<String>, bool)> = key
        .subkeys()
        .iter()
        .filter_map(|rule| Some((place(&key.text(rule, "URL")?)?, key.number(rule, "Include")? != 0)))
        .collect();
    let hits: Vec<&PathBuf> = folders
        .iter()
        .filter(|folder| in_index(folder, &places))
        .filter(|folder| folder.metadata().is_ok_and(|meta| meta.file_attributes() & NOT_CONTENT_INDEXED == 0))
        .collect();
    let (count, example) = (hits.len(), hits.first()?.display());
    Some(card(
        "search-index",
        Level::Hint,
        t("Der Suchindex liest Build-Ordner mit", "The search index reads build folders"),
        t(
            "Jeder Bau ändert dort viele Dateien, und die Suche liest sie alle neu. Nehmen Sie den Ordner mit Ihren Projekten in den Einstellungen der Suche aus.",
            "Every build changes many files there, and the search reads them all again. Exclude the folder with your projects in the settings of the search.",
        ),
        Some(t(&format!("{count} Ordner, zum Beispiel {example}"), &format!("{count} folders, for example {example}"))),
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

    /// Reads this computer: what every Windows has to answer.
    #[test]
    fn this_computer_answers() {
        assert!(!fixed_drives().is_empty());
        let memory = memory_now().unwrap();
        assert!(memory.free > 0 && memory.free < memory.total && memory.promised > 0, "{memory:?}");
        assert!(uptime() > Duration::from_secs(1));
        let system = std::env::var("SystemDrive").unwrap();
        assert!(Disk::open(&system).and_then(|disk| disk.number()).is_some());
        assert!(active_plan().is_some_and(|(_, most)| (1..=100).contains(&most)));
    }
}
