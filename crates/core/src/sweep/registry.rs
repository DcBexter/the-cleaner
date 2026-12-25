//! Saves, changes and restores registry values and keys. Only what is on the fixed list ([`allowed`]) is ever touched,
//! whatever a finding asks for. Sources may ask it too, so nothing is offered that is refused here later.

use crate::finding::{Change, RegData, wildcard};
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};

/// A key as it was, with its values (name, type and data). Restoring writes exactly that again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedKey {
    pub key: String,
    pub values: Vec<(String, RegData)>,
}

// The list. Everything is lower case and without `WOW6432Node`, which `split` takes out. `*` stands for one key or a
// part of its name, `**` at the end for one or more keys. Without a hive in front it is for both.

/// Single values that may be deleted.
const VALUES: &[&str] = &[
    r"software\microsoft\windows\currentversion\run",
    r"software\microsoft\windows\currentversion\runonce",
    r"software\microsoft\windows\currentversion\explorer\startupapproved\*",
    r"software\registeredapplications",
    r"software\classes\*\openwithprogids",
    r"hkcu\software\microsoft\windows\currentversion\explorer\fileexts\*\openwithprogids",
    r"hkcu\software\microsoft\windows\currentversion\explorer\fileexts\*\openwithlist",
    r"hkcu\software\microsoft\windows\currentversion\explorer\startpage*",
    USER_ENVIRONMENT,
    SYSTEM_ENVIRONMENT,
    // The one place under SYSTEM besides services: a rule for a program that is gone.
    r"hklm\system\currentcontrolset\services\sharedaccess\parameters\firewallpolicy\firewallrules",
];

/// Keys that may be deleted with everything below them.
const KEYS: &[&str] = &[
    r"software\microsoft\windows\currentversion\app paths\*",
    r"software\microsoft\windows\currentversion\uninstall\*",
    r"software\microsoft\windows\currentversion\explorer\shelliconoverlayidentifiers\*",
    r"software\classes\clsid\{*}",
    r"software\classes\appid\*",
    r"software\classes\typelib\{*}",
    r"software\classes\interface\{*}",
    r"software\classes\applications\*",
    r"software\classes\*\openwithlist\*",
    r"software\classes\*\shell\*",
    r"software\classes\*\shellex\*\*",
    r"software\classes\directory\background\shell\*",
    r"software\classes\directory\background\shellex\*\*",
    r"software\classes\systemfileassociations\*\shell\*",
    r"software\classes\systemfileassociations\*\shellex\*\*",
];

/// Traces below keys of Windows: whole keys and single values in them.
const TRACES: &[&str] = &[
    r"hkcu\software\microsoft\windows\currentversion\explorer\recentdocs",
    r"hkcu\software\microsoft\windows\currentversion\explorer\recentdocs\*",
    r"hkcu\software\microsoft\windows\currentversion\explorer\typedpaths",
    r"hkcu\software\microsoft\windows\currentversion\explorer\wordwheelquery",
    r"hkcu\software\microsoft\windows\currentversion\explorer\comdlg32",
    r"hkcu\software\microsoft\windows\currentversion\explorer\comdlg32\**",
    r"hkcu\software\microsoft\windows\currentversion\explorer\userassist\**",
    r"hkcu\software\microsoft\windows\currentversion\explorer\featureusage\*",
    r"hkcu\software\microsoft\windows\currentversion\explorer\sharingmfu",
    r"hkcu\software\microsoft\windows\currentversion\explorer\streams",
    r"hkcu\software\microsoft\windows\currentversion\explorer\mountpoints2\*",
    r"hkcu\software\microsoft\windows\currentversion\explorer\cd burning\staginginfo",
    r"hkcu\software\microsoft\windows\currentversion\explorer\autoplayhandlers\knowndevices",
    r"hkcu\software\microsoft\windows\currentversion\explorer\wallpapers\images",
    r"hkcu\software\microsoft\windows\currentversion\ext\stats",
    r"hkcu\software\microsoft\windows\currentversion\search\jumplistdata",
    r"hkcu\software\microsoft\windows\currentversion\shell extensions\cached",
    r"hkcu\software\microsoft\windows\currentversion\themes\history\*",
    r"hkcu\software\microsoft\windows\shell*\bags",
    r"hkcu\software\microsoft\windows\shell*\bagmru",
    r"hkcu\software\microsoft\windows\shell*\muicache",
    r"hkcu\software\microsoft\windows\currentversion\photo aquisition\*",
    r"hkcu\software\microsoft\windows\currentversion\pushnotifications\wpnidm",
    r"hkcu\software\microsoft\windows\currentversion\contentdeliverymanager\su*",
    r"hkcu\software\microsoft\windows nt\currentversion\appcompatflags\compatibility assistant\*",
    r"hkcu\software\classes\local settings\software\microsoft\windows\shell\bagmru",
    r"hkcu\software\classes\local settings\software\microsoft\windows\shell\bags",
    r"hkcu\software\classes\local settings\software\microsoft\windows\shell\muicache",
    r"hkcu\software\classes\local settings\software\microsoft\windows\currentversion\appmodel\systemappdata\*\searchhistory",
    r"hkcu\software\classes\local settings\software\microsoft\windows\currentversion\appmodel\systemappdata\*\persistedstorageitemtable\*",
    r"hkcu\software\classes\local settings\software\microsoft\windows\currentversion\appmodel\systemappdata\*\persistedpickerdata\**",
    r"hkcu\software\microsoft\edge*\blbeacon",
    r"hkcu\software\microsoft\edge*\installer",
    r"hkcu\software\microsoft\edge*\preferencemacs\*",
    r"hkcu\software\microsoft\edge*\stabilitymetrics",
    r"hkcu\software\microsoft\internet explorer\domstorage",
    r"hkcu\software\microsoft\internet explorer\lowregistry\**",
    r"hkcu\software\microsoft\internet explorer\recovery\*",
    r"hkcu\software\microsoft\html help workshop\*",
    r"hkcu\software\microsoft\microsoft help workshop\*",
    r"hkcu\software\microsoft\intelli*\appspecific",
    r"hkcu\software\microsoft\mediaplayer\**",
    r"hkcu\software\microsoft\office\*\outlook\office finder",
    r"hkcu\software\microsoft\office\*\*\reading locations",
    // Browsers that do not keep to `Software`
    r"hkcu\360\**",
    r"hkcu\aol\**",
    r"hkcu\norton\**",
    r"hklm\software\microsoft\direct*\mostrecentapplication",
    r"hklm\software\microsoft\microsoft sql server\*\tools\shell\*mrulist",
    r"hklm\software\microsoft\tracing",
    r"hklm\software\microsoft\radar\heapleakdetection\diagnosedapplications",
];

/// How Windows and Office name what was opened last. In the last key or in the name of the value, and only below
/// `Software\Microsoft`, that is enough.
const TRACE_WORDS: &[&str] = &["mru", "recent", "history", "typedurl", "lastfile", "searchstring", "replacestring"];

const USER_ENVIRONMENT: &str = r"hkcu\environment";
const SYSTEM_ENVIRONMENT: &str = r"hklm\system\currentcontrolset\control\session manager\environment";
/// On and off for autostart, as the task manager does it
const APPROVED: &str = r"software\microsoft\windows\currentversion\explorer\startupapproved\*";
/// On and off for autostart of apps from the store, value `State`
const APP_STATE: &str =
    r"hkcu\software\classes\local settings\software\microsoft\windows\currentversion\appmodel\systemappdata\*\*";

/// Variables that Windows and every program need. PATH is only ever rewritten, never deleted.
const VARIABLES: &[&str] = &[
    "path",
    "pathext",
    "comspec",
    "temp",
    "tmp",
    "windir",
    "systemroot",
    "systemdrive",
    "os",
    "psmodulepath",
    "driverdata",
    "username",
    "number_of_processors",
    "processor_*",
];
/// Below `Software`, but not the name of a program: only what the lists above name.
const NO_VENDOR: &[&str] =
    &["microsoft", "classes", "policies", "clients", "registeredapplications", "odbc", "windows"];
/// Makers of drivers or of several programs. Single programs of theirs may go, never the whole key.
const MAKERS: &[&str] =
    &["intel", "nvidia corporation", "amd", "ati technologies", "realtek", "synaptics", "khronos", "google", "mozilla"];
/// How Windows itself starts programs and scripts. Without them nothing opens any more.
const SYSTEM_TYPES: &[&str] = &[
    "exefile",
    "comfile",
    "batfile",
    "cmdfile",
    "piffile",
    "scrfile",
    "lnkfile",
    "regfile",
    "inffile",
    "msi.package",
    ".exe",
    ".lnk",
];
/// What Windows itself offers for folders, drives and all files
const SYSTEM_PLACES: &[&str] = &["*", "directory", "folder", "drive", "allfilesystemobjects"];
const SYSTEM_VERBS: &[&str] = &["open*", "explore", "find", "runas", "cmd", "powershell", "wsl"];

/// The parts of a key in lower case, without `WOW6432Node`: what holds for the usual view holds for the 32-bit one.
fn split(key: &str) -> Option<Vec<String>> {
    let mut parts: Vec<String> = key.split('\\').map(str::to_lowercase).collect();
    if !matches!(parts[0].as_str(), "hkcu" | "hklm") || parts.iter().any(|part| part.is_empty() || part.contains('\0'))
    {
        return None;
    }
    for before in [&["software", "classes"][..], &["software"]] {
        let at = before.len() + 1;
        if parts.get(1..at).is_some_and(|start| start == before) && parts.get(at).is_some_and(|p| p == "wow6432node") {
            parts.remove(at);
        }
    }
    Some(parts)
}

fn listed(list: &[&str], parts: &[String]) -> bool {
    list.iter().any(|pattern| {
        let pattern: Vec<&str> = pattern.split('\\').collect();
        let parts = if pattern[0].starts_with("hk") { parts } else { &parts[1..] };
        let (fixed, open) = match pattern.split_last() {
            Some((&"**", rest)) => (rest, true),
            _ => (&pattern[..], false),
        };
        (if open { parts.len() > fixed.len() } else { parts.len() == fixed.len() })
            && fixed.iter().zip(parts).all(|(pattern, part)| wildcard(pattern, part))
    })
}

fn is_environment(parts: &[String]) -> bool {
    listed(&[USER_ENVIRONMENT, SYSTEM_ENVIRONMENT], parts)
}

/// Is this a variable of the user or of the computer? Then the running programs have to hear of the change.
pub(crate) fn in_environment(change: &Change) -> bool {
    matches!(change, Change::RegSet { key, .. } | Change::RegValue { key, .. }
        if split(key).is_some_and(|parts| is_environment(&parts)))
}

/// Belongs this key to a program that is not part of Windows? `whole`: the key goes with everything below it.
fn of_a_program(parts: &[String], whole: bool) -> bool {
    parts.len() > 2
        && parts[1] == "software"
        && !NO_VENDOR.contains(&parts[2].as_str())
        && !(whole && parts.len() == 3 && MAKERS.contains(&parts[2].as_str()))
}

fn is_trace(parts: &[String], value: Option<&str>) -> bool {
    let named = |name: &str| TRACE_WORDS.iter().any(|word| name.contains(word));
    let of_microsoft = parts.len() > 3 && parts[..3] == ["hkcu", "software", "microsoft"].map(str::to_owned);
    listed(TRACES, parts)
        || (of_microsoft
            // Rules of a company keep their own history there.
            && !parts.iter().any(|part| part == "group policy" || part == "policies")
            && (value.is_some_and(named) || parts.last().is_some_and(|last| named(last))))
}

/// May `sweep` make this change? The list is fixed: what is missing here stays as it is. Services are never changed
/// here, that is what `Change::Service` is for.
pub(crate) fn allowed(change: &Change) -> Result<(), Text> {
    let (key, ok) = match change {
        Change::RegSet { key, name, before, after } => (key, may_set(key, name, before.as_ref(), after)),
        Change::RegValue { key, name } => (key, may_delete_value(key, name)),
        Change::RegKey { key } => (key, may_delete_key(key)),
        _ => return Err(t("Keine Änderung der Registry", "Not a registry change")),
    };
    if ok { Ok(()) } else { Err(refused(key)) }
}

fn refused(key: &str) -> Text {
    t(&format!("{key} wird nicht angefasst"), &format!("{key} is never touched"))
}

fn may_set(key: &str, name: &str, before: Option<&RegData>, after: &RegData) -> bool {
    let Some(parts) = split(key) else { return false };
    if is_environment(&parts) {
        // PATH is only cleaned up: it was there, keeps its type, and something is left.
        return name.eq_ignore_ascii_case("path")
            && before.is_some_and(|before| before.kind == after.kind && matches!(after.kind, 1 | 2))
            && after.data.len() > 2;
    }
    (listed(&[APPROVED], &parts) && !name.is_empty() && after.kind == 3)
        || (listed(&[APP_STATE], &parts) && name.eq_ignore_ascii_case("state") && after.kind == 4)
}

fn may_delete_value(key: &str, name: &str) -> bool {
    let Some(parts) = split(key) else { return false };
    let name = name.to_lowercase();
    if name.is_empty() || (is_environment(&parts) && VARIABLES.iter().any(|variable| wildcard(variable, &name))) {
        return false;
    }
    listed(VALUES, &parts) || of_a_program(&parts, false) || is_trace(&parts, Some(&name))
}

fn may_delete_key(key: &str) -> bool {
    let Some(parts) = split(key) else { return false };
    if parts.len() > 3 && parts[1] == "software" && parts[2] == "classes" {
        let verb = &parts[parts.len() - 1];
        let of_windows = SYSTEM_PLACES.contains(&parts[3].as_str())
            && parts[parts.len() - 2] == "shell"
            && SYSTEM_VERBS.iter().any(|pattern| wildcard(pattern, verb));
        if of_windows || SYSTEM_TYPES.contains(&parts[3].as_str()) {
            return false;
        }
    }
    listed(KEYS, &parts) || of_a_program(&parts, true) || is_trace(&parts, None)
}

/// A COM class whose program is part of Windows. The key only has a number, so the saved tree has to tell.
pub(crate) fn serves_windows(tree: &[SavedKey]) -> bool {
    let is_class = tree
        .first()
        .and_then(|first| split(&first.key))
        .is_some_and(|parts| parts.len() == 5 && parts[1..4] == ["software", "classes", "clsid"].map(str::to_owned));
    is_class
        && tree
            .iter()
            .filter(|saved| {
                let key = saved.key.to_lowercase();
                key.ends_with(r"\inprocserver32") || key.ends_with(r"\localserver32")
            })
            .filter_map(|saved| saved.values.iter().find(|(name, _)| name.is_empty()))
            .map(|(_, data)| text_of(data).to_lowercase().replace('"', ""))
            // A bare name is searched for in System32.
            .any(|file| !file.contains('\\') || file.contains(r"%systemroot%") || file.contains(r":\windows\"))
}

/// A text value of Windows (UTF-16) without the zeros at the end.
pub(crate) fn text_of(data: &RegData) -> String {
    let units: Vec<u16> = data.data.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    String::from_utf16_lossy(&units).trim_end_matches('\0').to_owned()
}

#[cfg(windows)]
pub(crate) use win::{announce, delete_tree, delete_value, restore, set_value, tree, tree_of_any_size, value};

#[cfg(not(windows))]
pub(crate) use none::{announce, delete_tree, delete_value, restore, set_value, tree, tree_of_any_size, value};

#[cfg(not(windows))]
mod none {
    use super::*;

    fn no_registry() -> Text {
        t("Registry gibt es nur unter Windows", "Only Windows has a registry")
    }

    pub(crate) fn value(_key: &str, _name: &str) -> Result<Option<RegData>, Text> {
        Err(no_registry())
    }

    pub(crate) fn tree(_key: &str) -> Result<Option<Vec<SavedKey>>, Text> {
        Err(no_registry())
    }

    pub(crate) fn tree_of_any_size(_key: &str) -> Result<Option<Vec<SavedKey>>, Text> {
        Err(no_registry())
    }

    pub(crate) fn set_value(_key: &str, _name: &str, _data: &RegData) -> Result<(), Text> {
        Err(no_registry())
    }

    pub(crate) fn delete_value(_key: &str, _name: &str) -> Result<(), Text> {
        Err(no_registry())
    }

    pub(crate) fn delete_tree(_tree: &[SavedKey]) -> Result<(), Text> {
        Err(no_registry())
    }

    pub(crate) fn restore(_keys: &[SavedKey]) -> Result<(), Text> {
        Err(no_registry())
    }

    pub(crate) fn announce() {}
}

#[cfg(windows)]
mod win {
    use super::{RegData, SavedKey};
    use crate::text::{Text, t};
    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, LPARAM, WIN32_ERROR, WPARAM,
    };
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_OPEN_CREATE_OPTIONS,
        REG_OPTION_NON_VOLATILE, REG_OPTION_OPEN_LINK, REG_SAM_FLAGS, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
        RegDeleteKeyW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    use windows::core::{PCWSTR, PWSTR, w};

    /// More than this is refused, not saved by halves.
    const MAX_ENTRIES: usize = 5_000;
    const MAX_BYTES: usize = 4 * 1024 * 1024;
    /// The type of a value that makes its key a link to another one
    const REG_LINK: u32 = 6;

    /// An open key, closed when it goes out of scope.
    struct Hkey(HKEY);

    impl Drop for Hkey {
        fn drop(&mut self) {
            // SAFETY: the handle comes from RegOpenKeyExW or RegCreateKeyExW and is closed only here.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    fn done(rc: WIN32_ERROR, what: &str) -> Result<(), Text> {
        if rc == ERROR_SUCCESS {
            return Ok(());
        }
        Err(t(&format!("{what}: Windows meldet Fehler {}", rc.0), &format!("{what}: Windows reports error {}", rc.0)))
    }

    /// Splits `HKLM\\path` into the root and the path below it. There are no other roots.
    fn split(key: &str) -> Result<(HKEY, &str), Text> {
        match key.split_once('\\') {
            Some((hive, path)) if hive.eq_ignore_ascii_case("HKLM") => Ok((HKEY_LOCAL_MACHINE, path)),
            Some((hive, path)) if hive.eq_ignore_ascii_case("HKCU") => Ok((HKEY_CURRENT_USER, path)),
            _ => Err(t(&format!("{key}: unbekannte Wurzel"), &format!("{key}: unknown root"))),
        }
    }

    /// `None` when there is no such key.
    fn open(key: &str, options: REG_OPEN_CREATE_OPTIONS, access: REG_SAM_FLAGS) -> Result<Option<Hkey>, Text> {
        let (root, path) = split(key)?;
        let wide = wide(path);
        let mut out = HKEY::default();
        // SAFETY: `wide` ends with zero and lives during the call, `out` is valid memory for the result.
        let rc = unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), Some(options.0), access, &mut out) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        done(rc, key)?;
        Ok(Some(Hkey(out)))
    }

    /// The value as it is now, `None` when there is no such value or key.
    pub(crate) fn value(key: &str, name: &str) -> Result<Option<RegData>, Text> {
        let Some(hkey) = open(key, REG_OPEN_CREATE_OPTIONS(0), KEY_READ)? else { return Ok(None) };
        let wide_name = wide(name);
        let mut kind = REG_VALUE_TYPE(0);
        let mut len = 0u32;
        // SAFETY: without a buffer Windows only tells type and length.
        let rc = unsafe {
            RegQueryValueExW(hkey.0, PCWSTR(wide_name.as_ptr()), None, Some(&mut kind), None, Some(&mut len))
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        done(rc, name)?;
        let mut data = vec![0u8; len as usize];
        // SAFETY: `data` has exactly the length Windows just told. If it has grown since, the call fails.
        let rc = unsafe {
            RegQueryValueExW(
                hkey.0,
                PCWSTR(wide_name.as_ptr()),
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut len),
            )
        };
        done(rc, name)?;
        data.truncate(len as usize);
        Ok(Some(RegData { kind: kind.0, data }))
    }

    /// The key with everything below it, a key always before its subkeys. `None` when it is gone. What cannot be saved
    /// whole is an error: too much, something unreadable, or a link that leads somewhere else.
    // The rights of the keys are not in it: restored ones take over those of the key above, as any new key does.
    pub(crate) fn tree(key: &str) -> Result<Option<Vec<SavedKey>>, Text> {
        read(key, MAX_ENTRIES, MAX_BYTES)
    }

    /// The same without a limit, for traces: they are not saved, and the folder views alone are often more.
    pub(crate) fn tree_of_any_size(key: &str) -> Result<Option<Vec<SavedKey>>, Text> {
        read(key, usize::MAX, usize::MAX)
    }

    fn read(key: &str, max_entries: usize, max_bytes: usize) -> Result<Option<Vec<SavedKey>>, Text> {
        let too_large = || t(&format!("{key} ist zu groß zum Sichern"), &format!("{key} is too large to save"));
        let mut saved = Vec::new();
        let mut waiting = vec![key.to_owned()];
        let (mut entries, mut bytes) = (0, 0);
        while let Some(path) = waiting.pop() {
            let Some(hkey) = open(&path, REG_OPTION_OPEN_LINK, KEY_READ)? else {
                // Gone while we were reading: then the tree is not whole.
                return if saved.is_empty() { Ok(None) } else { Err(changing(key)) };
            };
            let values = values(&hkey, &path, max_bytes)?.ok_or_else(too_large)?;
            let below = subkeys(&hkey, &path)?;
            entries += values.len() + below.len();
            bytes += values.iter().map(|(name, data)| name.len() + data.data.len()).sum::<usize>();
            if entries > max_entries || bytes > max_bytes {
                return Err(too_large());
            }
            waiting.extend(below.into_iter().map(|name| format!(r"{path}\{name}")));
            saved.push(SavedKey { key: path, values });
        }
        Ok(Some(saved))
    }

    fn changing(key: &str) -> Text {
        t(&format!("{key} ändert sich gerade"), &format!("{key} is changing right now"))
    }

    /// A name as text. One that cannot be written back the same way ends it all.
    fn exact(name: &[u16], key: &str) -> Result<String, Text> {
        String::from_utf16(name).ok().filter(|name| !name.contains('\0')).ok_or_else(|| {
            t(
                &format!("{key} hat einen Namen, der sich nicht sichern lässt"),
                &format!("{key} has a name we cannot save"),
            )
        })
    }

    fn subkeys(hkey: &Hkey, key: &str) -> Result<Vec<String>, Text> {
        let mut names = Vec::new();
        for index in 0..u32::MAX {
            // Windows allows 255 characters.
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            // SAFETY: `buf` has the length in `len`. The optional pointers stay empty.
            let rc = unsafe {
                RegEnumKeyExW(hkey.0, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None)
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            done(rc, key)?;
            names.push(exact(&buf[..len as usize], key)?);
        }
        Ok(names)
    }

    type Values = Vec<(String, RegData)>;

    /// `None` when one alone is larger than `max_bytes`.
    fn values(hkey: &Hkey, key: &str, max_bytes: usize) -> Result<Option<Values>, Text> {
        let (mut name_max, mut data_max) = (0u32, 0u32);
        // SAFETY: only the two pointers for the largest lengths are passed, both are valid memory.
        let rc = unsafe {
            RegQueryInfoKeyW(
                hkey.0,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&mut name_max),
                Some(&mut data_max),
                None,
                None,
            )
        };
        done(rc, key)?;
        if data_max as usize > max_bytes {
            return Ok(None);
        }
        let mut out = Vec::new();
        let mut data = vec![0u8; data_max as usize];
        let mut name = vec![0u16; name_max as usize + 1];
        for index in 0..u32::MAX {
            let mut name_len = name.len() as u32;
            let mut kind = 0u32;
            let mut data_len = data.len() as u32;
            // SAFETY: every pointer has the length that stands in its counter.
            let rc = unsafe {
                RegEnumValueW(
                    hkey.0,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_MORE_DATA {
                return Err(changing(key));
            }
            done(rc, key)?;
            if kind == REG_LINK {
                return Err(t(&format!("{key} ist ein Verweis"), &format!("{key} is a link")));
            }
            let name = exact(&name[..name_len as usize], key)?;
            out.push((name, RegData { kind, data: data[..data_len as usize].to_vec() }));
        }
        Ok(Some(out))
    }

    pub(crate) fn set_value(key: &str, name: &str, data: &RegData) -> Result<(), Text> {
        restore(&[SavedKey { key: key.to_owned(), values: vec![(name.to_owned(), data.clone())] }])
    }

    pub(crate) fn delete_value(key: &str, name: &str) -> Result<(), Text> {
        let Some(hkey) = open(key, REG_OPEN_CREATE_OPTIONS(0), KEY_SET_VALUE)? else { return Ok(()) };
        let wide_name = wide(name);
        // SAFETY: `wide_name` ends with zero and lives during the call.
        done(unsafe { RegDeleteValueW(hkey.0, PCWSTR(wide_name.as_ptr())) }, name)
    }

    /// Deletes the keys of a tree, from the inside out. Windows refuses a key with a subkey that is not in it.
    pub(crate) fn delete_tree(tree: &[SavedKey]) -> Result<(), Text> {
        for saved in tree.iter().rev() {
            let (root, path) = split(&saved.key)?;
            let wide_path = wide(path);
            // SAFETY: `wide_path` ends with zero and lives during the call.
            done(unsafe { RegDeleteKeyW(root, PCWSTR(wide_path.as_ptr())) }, &saved.key)?;
        }
        Ok(())
    }

    /// Creates the keys if they are missing and writes the saved values with type and data.
    pub(crate) fn restore(keys: &[SavedKey]) -> Result<(), Text> {
        for saved in keys {
            let (root, path) = split(&saved.key)?;
            let wide_path = wide(path);
            let mut out = HKEY::default();
            // SAFETY: `wide_path` ends with zero, `out` is valid memory for the new handle.
            let rc = unsafe {
                RegCreateKeyExW(
                    root,
                    PCWSTR(wide_path.as_ptr()),
                    None,
                    None,
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    None,
                    &mut out,
                    None,
                )
            };
            done(rc, &saved.key)?;
            let hkey = Hkey(out);
            for (name, value) in &saved.values {
                let wide_name = wide(name);
                // For a text without a zero at the end Windows looks one character further and takes a zero it finds
                // there along. So something else stands there, and every byte comes back as it was.
                let mut data = value.data.clone();
                data.extend([0xFF; 2]);
                // SAFETY: `wide_name` ends with zero, the data lives during the call.
                let rc = unsafe {
                    RegSetValueExW(
                        hkey.0,
                        PCWSTR(wide_name.as_ptr()),
                        None,
                        REG_VALUE_TYPE(value.kind),
                        Some(&data[..value.data.len()]),
                    )
                };
                done(rc, name)?;
            }
        }
        Ok(())
    }

    /// Tells the running programs that the variables have changed, so a new prompt has the new PATH.
    pub(crate) fn announce() {
        let name = w!("Environment");
        // SAFETY: the text is a constant. A window that does not answer is passed over.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(name.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                500,
                None,
            )
        };
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value_in(key: &str) -> Change {
        Change::RegValue { key: key.to_owned(), name: "App".to_owned() }
    }

    fn set(key: &str, name: &str, before: Option<(u32, &[u8])>, after: (u32, &[u8])) -> bool {
        let data = |(kind, data): (u32, &[u8])| RegData { kind, data: data.to_vec() };
        let change =
            Change::RegSet { key: key.into(), name: name.into(), before: before.map(data), after: data(after) };
        allowed(&change).is_ok()
    }

    fn key(key: &str) -> bool {
        allowed(&Change::RegKey { key: key.to_owned() }).is_ok()
    }

    #[test]
    fn the_listed_places_are_allowed() {
        for place in [
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
            r"HKLM\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules",
            r"HKCU\Environment",
            r"HKCU\Software\Classes\.txt\OpenWithProgids",
            r"HKCU\Software\Some Viewer",
            r"HKCU\Software\Microsoft\Office\16.0\Word\File MRU",
        ] {
            assert!(allowed(&value_in(place)).is_ok(), "{place}");
        }
        for place in [
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\tool.exe",
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\{1}",
            r"HKLM\SOFTWARE\Classes\WOW6432Node\CLSID\{00000000-0000-0000-0000-000000000000}",
            r"HKLM\SOFTWARE\WOW6432Node\Classes\CLSID\{00000000-0000-0000-0000-000000000000}",
            r"HKCU\Software\Classes\Directory\Background\shell\Some Editor",
            r"HKCU\Software\Classes\*\shellex\ContextMenuHandlers\Some Packer",
            r"HKCU\Software\Some Maker\Some Program",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\RecentDocs",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\TypedPaths",
        ] {
            assert!(key(place), "{place}");
        }
    }

    #[test]
    fn everything_else_is_refused() {
        for place in [
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Sub",
            r"HKLM\SYSTEM\CurrentControlSet\Services\Old",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs",
            r"HKU\.DEFAULT\Software\Some Viewer",
            "HKCU",
            "",
            "ä",
        ] {
            assert!(allowed(&value_in(place)).is_err(), "{place}");
        }
        let run = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        assert!(allowed(&Change::RegValue { key: run.to_owned(), name: String::new() }).is_err(), "the default value");
        for place in [
            r"HKLM",
            r"HKLM\SOFTWARE",
            r"HKCU\Software\Microsoft",
            r"HKCU\Software\WOW6432Node",
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft",
            r"HKLM\SOFTWARE\Classes\CLSID",
            r"HKLM\SOFTWARE\Classes\exefile\shell\open",
            r"HKLM\SOFTWARE\Classes\Directory\shell\open",
            r"HKLM\SOFTWARE\Policies\Some Maker",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Group Policy\History",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Group Policy\History",
            r"HKLM\SOFTWARE\Intel",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer",
            r"HKLM\SYSTEM\CurrentControlSet\Services\Old",
            r"HKCU\Software\\Some Maker",
            r"HKCU\Environment",
        ] {
            assert!(!key(place), "{place}");
        }
    }

    #[test]
    fn path_is_only_cleaned_up_and_never_emptied_or_deleted() {
        let (old, new) = ((2, &[b'a', 0, 0, 0, 0, 0][..]), (2, &[b'a', 0, 0, 0][..]));
        let system = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
        for place in [r"HKCU\Environment", system] {
            assert!(set(place, "Path", Some(old), new));
            assert!(!set(place, "Path", None, new), "there was none");
            assert!(!set(place, "Path", Some(old), (1, new.1)), "another type");
            assert!(!set(place, "Path", Some(old), (2, &[0, 0])), "emptied");
            assert!(!set(place, "ComSpec", Some(old), new));
            let gone = |name: &str| allowed(&Change::RegValue { key: place.into(), name: name.into() }).is_ok();
            assert!(!gone("Path") && !gone("TEMP") && !gone("PROCESSOR_LEVEL") && gone("OLD_TOOL_HOME"));
        }
    }

    #[test]
    fn autostart_is_switched_the_way_the_task_manager_does_it() {
        let approved = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        assert!(set(approved, "App", None, (3, &[3])));
        assert!(!set(approved, "App", None, (1, &[3])));
        assert!(!set(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "App", None, (1, &[3])));
        let app = r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData\App_1\Start";
        assert!(set(app, "State", None, (4, &[1, 0, 0, 0])) && !set(app, "Other", None, (4, &[1, 0, 0, 0])));
    }

    #[test]
    fn a_com_class_of_windows_is_recognised() {
        let class = |file: &str| {
            let key = r"HKLM\SOFTWARE\Classes\CLSID\{1}";
            let data = file.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let server = SavedKey {
                key: format!(r"{key}\InprocServer32"),
                values: vec![(String::new(), RegData { kind: 2, data })],
            };
            serves_windows(&[SavedKey { key: key.into(), values: Vec::new() }, server])
        };
        assert!(class(r"%SystemRoot%\System32\shell32.dll") && class(r"C:\Windows\x.dll") && class("ole32.dll"));
        assert!(!class(r"C:\Program Files\Old\x.dll"));
    }

    /// Works in a branch of its own that carries a run number, so nothing real is touched.
    #[cfg(windows)]
    #[test]
    fn trees_come_back_with_type_and_bytes() {
        let branch = format!(r"HKCU\Software\The Cleaner Test\{}", crate::journal::new_run());
        let sub = format!(r"{branch}\Sub ä\Deep");
        let saved = |key: &str, values: Vec<(&str, u32, Vec<u8>)>| SavedKey {
            key: key.into(),
            values: values.into_iter().map(|(name, kind, data)| (name.to_owned(), RegData { kind, data })).collect(),
        };
        let keys = [
            // The default value, a text without its zero, half a number, an empty value, an unknown type
            saved(&branch, vec![("", 1, vec![b'x', 0]), ("half", 4, vec![7]), ("empty", 0, vec![])]),
            saved(&format!(r"{branch}\Sub ä"), vec![]),
            saved(&sub, vec![("Größe", 77, (0..=255).collect()), ("many", 7, vec![b'a', 0, 0, 0, 0, 0])]),
        ];
        restore(&keys).unwrap();
        assert_eq!(value(&branch, "").unwrap(), Some(keys[0].values[0].1.clone()));
        assert_eq!(value(&branch, "missing").unwrap(), None);
        assert_eq!(value(&format!(r"{branch}\missing"), "x").unwrap(), None);

        let before = tree(&branch).unwrap().unwrap();
        assert_eq!(before.len(), 3);
        let sorted = |keys: &[SavedKey]| {
            let mut all: Vec<_> =
                keys.iter().flat_map(|k| k.values.iter().map(|v| format!("{} {v:?}", k.key))).collect();
            all.sort();
            all
        };
        assert_eq!(sorted(&before), sorted(&keys));
        delete_tree(&before).unwrap();
        assert_eq!(tree(&branch).unwrap(), None);
        restore(&before).unwrap();
        assert_eq!(tree(&branch).unwrap(), Some(before.clone()));

        let many = (0..5_001).map(|n| (n.to_string(), RegData { kind: 4, data: vec![0; 4] })).collect();
        restore(&[SavedKey { key: sub.clone(), values: many }]).unwrap();
        assert!(tree(&branch).is_err(), "too much is refused, not cut");
        assert!(tree_of_any_size(&branch).is_ok_and(|tree| tree.is_some()));

        delete_tree(&before).unwrap();
        // Leaves nothing behind. Fails while another test run still has a branch here, and that is fine.
        let _ = delete_tree(&[saved(r"HKCU\Software\The Cleaner Test", vec![])]);
    }
}
