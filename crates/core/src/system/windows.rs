//! Windows. Every size is read without administrator rights, the commands themselves need them.

use super::{Words, command, large};
use crate::context::Context;
use crate::finding::{Area, FileSet, Finding, Part, Plan, Risk, Way};
use crate::orphans::Key;
use crate::sweep::tasks::Com;
use crate::text::{Text, t};
use rust_bausteine::files;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{OnceLock, mpsc};
use std::thread;
use std::time::Duration;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOLE_AUTHENTICATION_CAPABILITIES,
    RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::Wmi::{
    IWbemLocator, WBEM_FLAG_CONNECT_USE_MAX_WAIT, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WbemLocator,
};
use windows::core::{BSTR, PCWSTR};

const DISM_SOURCE: &str = "https://learn.microsoft.com/windows-hardware/manufacture/desktop/clean-up-the-winsxs-folder";
const DELETE_SOURCE: &str = "https://support.microsoft.com/windows/delete-your-previous-version-of-windows-f8b26680-e083-c710-b757-7567d69dbb74";
const POWERCFG_SOURCE: &str =
    "https://learn.microsoft.com/windows-hardware/design/device-experiences/powercfg-command-line-options";
const DELIVERY_SOURCE: &str = "https://learn.microsoft.com/windows/deployment/do/waas-delivery-optimization-monitor";

/// `C:\Windows\System32`, from Windows itself: whoever starts us can set the variables, and the programs in this folder
/// run with administrator rights.
pub(crate) fn system32() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let mut buffer = [0; 260];
        // SAFETY: the buffer is passed with its length. Windows says how much of it is filled, or 0.
        let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
        let text = buffer.get(..len).filter(|text| !text.is_empty());
        text.map_or_else(|| r"C:\Windows\System32".to_owned(), String::from_utf16_lossy).into()
    })
}

/// The drive with Windows: `C:`
pub(crate) fn drive() -> &'static str {
    system32().to_str().and_then(|folder| folder.get(..2)).unwrap_or("C:")
}

pub(super) fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    let system = system32();
    let drive = &PathBuf::from(format!("{}\\", drive()));
    thread::scope(|scope| {
        scope.spawn(|| replaced_updates(system).map(found));
        scope.spawn(|| previous_windows(drive).map(found));
        scope.spawn(|| setup_files(drive).map(found));
        scope.spawn(|| setup_images(cx, drive).map(found));
        scope.spawn(|| delivery().map(found));
        hibernation(system, drive).map(found);
    });
}

/// Parts of Windows that a newer update has replaced. Windows keeps them for a month or longer.
fn replaced_updates(system: &Path) -> Option<Finding> {
    /// `CBS_INSTALL_STATE`: replaced by a newer package
    const SUPERSEDED: u32 = 80;
    let packages = Key::open(r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\Packages")?;
    let old: Vec<Part> = packages
        .names()
        .into_iter()
        // Parts of updates and of features that were never switched on are replaced as well, but only whole updates go.
        .filter(|name| name.starts_with("Package_for_"))
        .filter(|name| packages.child(name).and_then(|key| key.number("CurrentState")) == Some(SUPERSEDED))
        .map(|name| Part::new(name, 0))
        .collect();
    if old.is_empty() {
        return None;
    }
    let words = Words {
        title: t("Ersetzte Windows-Updates", "Replaced Windows updates"),
        what: t(
            "Alte Fassungen von Teilen, die neuere Updates ersetzt haben. Wie viel Platz sie belegen, sagt Windows nur Administratoren. Danach steht im Verlauf, was frei wurde. Es dauert einige Minuten",
            "Old versions of parts that newer updates have replaced. Windows only tells administrators their size. Afterwards the history says what was freed. It takes some minutes",
        ),
        after: t(
            "Zu diesen alten Fassungen geht es nicht mehr zurück. Die neuesten Updates lassen sich weiter deinstallieren.",
            "There is no way back to these old versions. The latest updates can still be uninstalled.",
        ),
        source: DISM_SOURCE,
    };
    let args = ["/Online", "/Cleanup-Image", "/StartComponentCleanup", "/NoRestart", "/Quiet"];
    let mut clean = command(system.join("Dism.exe"), &args);
    clean.frees = system.parent().map(|windows| windows.join("WinSxS")).into_iter().collect();
    Some(large("component-store", Risk::Costs, words, 0, old, Plan::Command(vec![clean])))
}

fn is_folder(folder: &Path) -> bool {
    fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir())
}

/// Some of these folders are closed to users. Then the size is only the least it can be, and that has to be said.
struct Measured {
    parts: Vec<Part>,
    whole: bool,
}

impl Measured {
    fn bytes(&self) -> u64 {
        self.parts.iter().map(|part| part.bytes).sum()
    }

    fn say(&self, what: Text) -> Text {
        let more = match (self.whole, self.bytes()) {
            (true, _) => return what,
            (false, 0) => t(
                "Wie groß sie sind, sagt Windows nur Administratoren",
                "Windows only tells administrators how large they are",
            ),
            _ => t(
                "Ein Teil davon ist nur für Administratoren lesbar, es kann also mehr sein",
                "Only administrators can read a part of it, so it may be more",
            ),
        };
        Text { de: format!("{}. {}", what.de, more.de), en: format!("{}. {}", what.en, more.en) }
    }
}

/// The folders that are there. `None` when all of them are known to be empty.
fn measure(folders: &[PathBuf]) -> Option<Measured> {
    let (mut parts, mut whole) = (Vec::new(), true);
    for folder in folders.iter().filter(|folder| is_folder(folder)) {
        let sum = files::measure(folder, &AtomicBool::new(false));
        if sum.bytes > 0 || sum.denied > 0 {
            parts.push(Part::new(folder.display().to_string(), sum.bytes));
            whole &= sum.denied == 0;
        }
    }
    (!parts.is_empty()).then_some(Measured { parts, whole })
}

fn previous_windows(drive: &Path) -> Option<Finding> {
    let old = measure(&[drive.join("Windows.old")])?;
    let words = Words {
        title: t("Vorherige Windows-Fassung", "Previous version of Windows"),
        what: old.say(t(
            "Windows.old: das alte Windows mit seinen Programmen und Dateien, aufgehoben beim letzten großen Update",
            "Windows.old: the old Windows with its programs and files, kept by the last large update",
        )),
        after: t(
            "Der Weg zurück zur vorherigen Fassung ist weg, und mit ihm eigene Dateien, die nur dort noch liegen.",
            "The way back to the previous version is gone, and with it files of your own that are only left there.",
        ),
        source: DELETE_SOURCE,
    };
    Some(large(
        "windows-old",
        Risk::Touchy,
        words,
        old.bytes(),
        old.parts,
        Plan::DiskCleanup(vec!["Previous Installations"]),
    ))
}

/// What large updates unpack. The disk cleanup of Windows leaves it alone while Setup is running.
fn setup_files(drive: &Path) -> Option<Finding> {
    let mut folders = vec![drive.join("$Windows.~BT")];
    let mut handlers = vec!["Temporary Setup Files"];
    let images = IMAGES.map(|folder| drive.join(folder));
    if images.iter().all(|folder| is_folder(folder)) {
        folders.extend(images);
        handlers.push("Windows ESD installation files");
    }
    let setup = measure(&folders)?;
    let words = Words {
        title: t("Installationsdateien von Windows", "Setup files of Windows"),
        what: setup.say(t(
            "Entpackte Dateien eines großen Windows-Updates, das fertig ist oder noch bevorsteht",
            "Unpacked files of a large Windows update that is finished or still to come",
        )),
        after: t(
            "Ein bevorstehendes Update lädt Windows neu herunter. Nach einem fertigen geht es nicht mehr zurück zur vorherigen Fassung.",
            "Windows downloads an update that is still to come again. After a finished one there is no way back to the previous version.",
        ),
        source: DELETE_SOURCE,
    };
    Some(large("setup-files", Risk::Costs, words, setup.bytes(), setup.parts, Plan::DiskCleanup(handlers)))
}

/// Where the Media Creation Tool and the web setup put the images of Windows.
const IMAGES: [&str; 3] = ["$Windows.~WS", r"ESD\Windows", r"ESD\Download"];

/// The disk cleanup only touches the three folders when all of them are there. Otherwise they stay for ever, so then
/// they go as plain files.
fn setup_images(cx: &Context, drive: &Path) -> Option<Finding> {
    let images = IMAGES.map(|folder| drive.join(folder));
    if images.iter().all(|folder| is_folder(folder)) {
        return None;
    }
    let set = |folder| FileSet { whole: true, ..FileSet::all(folder, Way::ForGood) };
    let mut finding = Finding::of_files(
        cx,
        "system:setup-images",
        Area::System,
        Risk::Costs,
        t("Heruntergeladene Windows-Abbilder", "Downloaded Windows images"),
        t(
            "Übrig geblieben, nachdem Windows ein Installationsmedium oder ein großes Update vorbereitet hat",
            "Left behind after Windows prepared an installation medium or a large update",
        ),
        t(
            "Wer noch einmal ein Installationsmedium erstellt, lädt sie neu herunter.",
            "Whoever creates an installation medium again downloads them again.",
        ),
        images.map(set).into(),
    )?;
    finding.source = Some(DELETE_SOURCE.to_owned());
    finding.admin = true;
    finding.busy = ["SetupHost", "SetupPrep", "MediaCreationTool"].map(str::to_owned).to_vec();
    Some(finding)
}

fn hibernation(system: &Path, drive: &Path) -> Option<Finding> {
    // The file itself cannot be opened, but its folder knows its size.
    let bytes = fs::read_dir(drive)
        .ok()?
        .flatten()
        .find(|entry| entry.file_name().eq_ignore_ascii_case("hiberfil.sys"))
        .and_then(|entry| Some(entry.metadata().ok()?.len()))?;
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `memory` is valid memory and `dwLength` holds its size, as the call demands.
    unsafe { GlobalMemoryStatusEx(&mut memory) }.ok()?;
    shrink_hibernation(system, drive, bytes, memory.ullTotalPhys)
}

/// The full file has 40 percent of the memory, the one for the fast start alone 20 percent. First it is offered to
/// shrink the file, then to switch it off, so the sizes never add up to more than there is.
fn shrink_hibernation(system: &Path, drive: &Path, bytes: u64, memory: u64) -> Option<Finding> {
    let power = system.join("powercfg.exe");
    let file = |bytes| vec![Part::new(drive.join("hiberfil.sys").display().to_string(), bytes)];
    let small = memory / 5;
    if bytes > memory / 10 * 3 {
        let words = Words {
            title: t("Ruhezustand aufgeben, Schnellstart behalten", "Give up hibernation, keep the fast start"),
            what: t(
                "Hier legt Windows den Arbeitsspeicher ab, wenn der Computer in den Ruhezustand geht. Für den Schnellstart genügt die Hälfte. Wer auch den nicht braucht, bekommt nach einer neuen Suche den Rest angeboten",
                "Here Windows stores the memory when the computer hibernates. Half of it is enough for the fast start. Whoever does not need that either is offered the rest after a new search",
            ),
            after: t(
                "Den Ruhezustand gibt es nicht mehr, auch nicht bei leerem Akku: Dann geht verloren, was nicht gespeichert ist. Der Schnellstart bleibt. Zurück geht es mit „powercfg /h /type full“.",
                "Hibernation is gone, also when the battery runs empty: then unsaved work is lost. The fast start stays. “powercfg /h /type full” brings it back.",
            ),
            source: POWERCFG_SOURCE,
        };
        let gain = bytes - small;
        // A size set by hand stands in the way of the small file, 0 takes it back.
        let commands =
            vec![command(&power, &["/hibernate", "/size", "0"]), command(&power, &["/hibernate", "/type", "reduced"])];
        return Some(large("hibernation", Risk::Costs, words, gain, file(gain), Plan::Command(commands)));
    }
    let words = Words {
        title: t("Schnellstart ausschalten", "Switch off the fast start"),
        what: t(
            "Hier legt Windows beim Herunterfahren einen Teil von sich ab, damit es schneller startet",
            "Here Windows stores a part of itself when it shuts down, so it starts faster",
        ),
        after: t(
            "Der Computer startet etwas langsamer. Zurück geht es mit „powercfg /h on“.",
            "The computer starts a little slower. “powercfg /h on” brings it back.",
        ),
        source: POWERCFG_SOURCE,
    };
    (bytes > 0).then(|| {
        large(
            "hibernation-off",
            Risk::Costs,
            words,
            bytes,
            file(bytes),
            Plan::Command(vec![command(&power, &["/hibernate", "off"])]),
        )
    })
}

/// Downloaded updates that Windows keeps to pass them on to other computers.
fn delivery() -> Option<Finding> {
    let bytes = delivery_size()?;
    if bytes == 0 {
        return None;
    }
    let words = Words {
        title: t("Übermittlungsoptimierung", "Delivery optimisation"),
        what: t(
            "Heruntergeladene Updates und Apps, die Windows aufhebt, um sie an andere Computer weiterzugeben",
            "Downloaded updates and apps that Windows keeps to pass them on to other computers",
        ),
        after: t(
            "Andere Computer im Netz laden sie aus dem Internet statt von hier. Installiertes bleibt.",
            "Other computers in the network load them from the internet instead of from here. What is installed stays.",
        ),
        source: DELIVERY_SOURCE,
    };
    let part = vec![Part::new("DeliveryOptimization".to_owned(), bytes)];
    Some(large("delivery", Risk::Costs, words, bytes, part, Plan::DiskCleanup(vec!["Delivery Optimization Files"])))
}

/// The folder is closed to everyone but administrators, the service itself tells its size to everybody. This is what
/// `Get-DeliveryOptimizationPerfSnap` asks, without starting PowerShell.
fn delivery_size() -> Option<u64> {
    in_time(|| ask_wmi(r"ROOT\Microsoft\Windows\DeliveryOptimization", "MSFT_DOCurrentStatus", "CacheSizeBytes"))
}

/// WMI may take minutes when its service hangs, and nothing can interrupt it. Then the search goes on without the
/// answer, and the thread ends whenever it comes.
pub(crate) fn in_time<T: Send + 'static>(ask: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || send.send(ask()));
    receive.recv_timeout(Duration::from_millis(PATIENCE_MS as u64)).ok()?
}

const PATIENCE_MS: i32 = 1500;

pub(crate) fn ask_wmi(namespace: &str, class: &str, property: &str) -> Option<u64> {
    let _com = Com::start();
    // An error holds an object of WMI too. It has to go right here: the end of COM unloads the library it lives in, and
    // letting go of it afterwards crashes the whole program.
    query_wmi(namespace, class, property).ok()?
}

fn query_wmi(namespace: &str, class: &str, property: &str) -> windows::core::Result<Option<u64>> {
    const WIN_NT: u32 = 10;
    let query = BSTR::from(format!("SELECT {property} FROM {class}"));
    let property: Vec<u16> = property.encode_utf16().chain([0]).collect();
    // SAFETY: COM runs on this thread until the caller has let go of everything from here. All texts live during their
    // call, `rows`, `got` and `value` are valid memory for the results.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let nothing = BSTR::new();
        let wait = WBEM_FLAG_CONNECT_USE_MAX_WAIT.0;
        let services =
            locator.ConnectServer(&BSTR::from(namespace), &nothing, &nothing, &nothing, wait, &nothing, None)?;
        CoSetProxyBlanket(
            &services,
            WIN_NT,
            0,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOLE_AUTHENTICATION_CAPABILITIES(0),
        )?;
        let flags = WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY;
        let answer = services.ExecQuery(&BSTR::from("WQL"), &query, flags, None)?;
        let (mut rows, mut got) = ([None], 0);
        answer.Next(PATIENCE_MS, &mut rows, &mut got).ok()?;
        let [Some(row)] = rows else { return Ok(None) };
        let mut value = VARIANT::default();
        row.Get(PCWSTR(property.as_ptr()), 0, &mut value, None, None)?;
        // WMI passes 64 bit numbers as text.
        Ok(BSTR::try_from(&value).ok().and_then(|text| text.to_string().parse().ok()))
    }
}

/// For the system test on computers that are thrown away: what a large update of Windows leaves behind.
#[cfg(test)]
pub(super) fn plant() {
    for folder in [r"Windows.old\Windows\System32", r"$Windows.~BT\Sources", r"$Windows.~WS\Sources", r"ESD\Windows"] {
        let folder = Path::new(r"C:\").join(folder);
        fs::create_dir_all(&folder).unwrap();
        let mut file = tempfile::Builder::new().tempfile_in(folder).unwrap();
        std::io::Write::write_all(&mut file, &vec![1; 20 << 20]).unwrap();
        file.keep().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hibernation_is_shrunk_first_and_then_switched_off() {
        let gb = 1u64 << 30;
        let find = |bytes| shrink_hibernation(Path::new(r"C:\Windows\System32"), Path::new(r"C:\"), bytes, 40 * gb);
        let full = find(16 * gb).unwrap();
        assert_eq!((full.id.as_str(), full.bytes), ("system:hibernation", 8 * gb));
        let small = find(8 * gb).unwrap();
        assert_eq!((small.id.as_str(), small.bytes), ("system:hibernation-off", 8 * gb));
        assert!(find(0).is_none());
    }

    /// Whoever starts us can set the variables, and these programs run with administrator rights.
    #[test]
    fn the_programs_do_not_come_from_the_environment() {
        let fake = Context::fake(&[("SystemRoot", r"F:\else"), ("SystemDrive", "F:"), ("windir", r"F:\else")], &[]);
        find(&fake, &|finding| {
            if let Plan::Command(list) = &finding.plan {
                assert!(list.iter().all(|fixed| fixed.program.starts_with(system32())), "{}", finding.id);
            }
        });
        assert!(system32().join("Dism.exe").is_file() && system32().starts_with(format!("{}\\", drive())));
    }

    /// Setup closes some of these folders to users.
    #[test]
    fn a_folder_that_cannot_be_read_is_still_offered() {
        let dir = tempfile::tempdir().unwrap();
        let [locked, empty] = [r"$Windows.~BT", "Windows.old"].map(|name| dir.path().join(name));
        for folder in [&locked, &empty] {
            fs::create_dir(folder).unwrap();
        }
        let file = tempfile::Builder::new().tempfile_in(&locked).unwrap();
        file.as_file().set_len(5_000).unwrap();
        assert!(previous_windows(dir.path()).is_none(), "known to be empty");
        let icacls = |right: &str| {
            let limits = crate::run::Limits { timeout: Duration::from_secs(20), max_output: 0 };
            let args = [locked.to_str().unwrap(), right, "*S-1-1-0:(RD)"];
            let args = if right == "/remove:d" { [args[0], right, "*S-1-1-0"] } else { args };
            let out = crate::run::run(&system32().join("icacls.exe"), &args, limits, &AtomicBool::new(false));
            assert!(out.unwrap().success());
        };
        icacls("/deny");
        let found = setup_files(dir.path());
        icacls("/remove:d");
        let found = found.expect("the folder is there");
        let unknown = found.what.en.ends_with("Windows only tells administrators how large they are");
        // An administrator may have the right for backups switched on. It opens every folder, and then the size is known.
        let known = found.bytes == 5_000 && crate::context::is_elevated();
        assert!(if unknown { found.bytes == 0 } else { known }, "{} bytes: {}", found.bytes, found.what.en);
    }

    #[test]
    fn wmi_answers_with_large_numbers() {
        let kb = in_time(|| ask_wmi(r"ROOT\CIMV2", "Win32_OperatingSystem", "TotalVisibleMemorySize"));
        let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: `memory` is valid memory and `dwLength` holds its size.
        unsafe { GlobalMemoryStatusEx(&mut memory) }.unwrap();
        assert_eq!(kb, Some(memory.ullTotalPhys / 1024));
    }

    /// Each of these once ended the whole program. It only shows when no other thread uses COM at that moment, so a
    /// process of its own asks.
    #[test]
    fn an_error_of_wmi_is_no_answer_and_no_crash() {
        let limits = crate::run::Limits { timeout: Duration::from_secs(60), max_output: 1 << 16 };
        for name in ["no_class", "no_property", "no_namespace"] {
            let args = ["--ignored", "--exact", &format!("system::os::tests::wmi_alone_{name}")];
            let out = crate::run::run(&std::env::current_exe().unwrap(), &args, limits, &AtomicBool::new(false));
            let out = out.unwrap();
            assert!(out.success() && out.stdout.contains("1 passed"), "{name}: {:?}", out.code);
        }
    }

    #[test]
    #[ignore = "started by the test above, alone"]
    fn wmi_alone_no_class() {
        assert_eq!(in_time(|| ask_wmi(r"ROOT\CIMV2", "Win32_SurelyNotHere", "X")), None);
    }

    #[test]
    #[ignore = "started by the test above, alone"]
    fn wmi_alone_no_property() {
        assert_eq!(in_time(|| ask_wmi(r"ROOT\CIMV2", "Win32_OperatingSystem", "SurelyNotHere")), None);
    }

    #[test]
    #[ignore = "started by the test above, alone"]
    fn wmi_alone_no_namespace() {
        assert_eq!(in_time(|| ask_wmi(r"ROOT\SurelyNotHere", "Win32_OperatingSystem", "X")), None);
    }

    #[test]
    fn an_answer_that_does_not_come_holds_up_nothing() {
        let start = std::time::Instant::now();
        let never = in_time(|| {
            thread::sleep(Duration::from_secs(30));
            Some(1)
        });
        assert!(never.is_none() && start.elapsed() < Duration::from_secs(10));
    }
}
