//! Saves, changes and restores registry values and keys. Only what is on the fixed list ([`allowed`]) is ever touched,
//! whatever a finding asks for. Sources may ask it too, so nothing is offered that is refused here later.

use crate::finding::{Change, RegData, wildcard};
use crate::text::{Text, t};
use serde::{Deserialize, Serialize};

/// A key as it was, with its values (name, type and data). Restoring writes exactly that again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedKey {
    pub key: String,
    pub values: Vec<(String, RegData)>,
    /// Owner and rights as Windows stores them. Only set when the key itself goes: otherwise a password in it that only
    /// administrators could read would come back for everybody.
    pub rights: Option<Vec<u8>>,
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
    FIREWALL,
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
    r"hkcu\software\microsoft\windows\currentversion\action center\providers\eventlog",
    r"software\microsoft\windows\currentversion\ufh\*",
    r"hkcu\software\microsoft\phone\shellui\windowsizing",
    r"hkcu\software\microsoft\userdata\uninstalltimes",
    r"hkcu\software\microsoft\.netframework\sqm\apps",
    r"hkcu\software\microsoft\multimedia\activemovie\filter cache*",
    r"hkcu\software\microsoft\windows nt\currentversion\appcompatflags\compatibility assistant\*",
    r"hkcu\software\classes\local settings\software\microsoft\windows\shell\bagmru",
    r"hkcu\software\classes\local settings\software\microsoft\windows\shell\bags",
    r"hkcu\software\classes\local settings\software\microsoft\windows\shell\muicache",
    r"hkcu\software\classes\local settings\software\microsoft\windows\currentversion\appmodel\policycache",
    r"hkcu\software\classes\local settings\software\microsoft\windows\currentversion\appmodel\systemappdata\*\searchhistory",
    r"hkcu\software\classes\local settings\software\microsoft\windows\currentversion\appmodel\systemappdata\*\searchhistory\*",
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
    r"hkcu\software\microsoft\microsoft html help image editor\folders",
    r"hkcu\software\microsoft\intelli*\appspecific",
    r"hkcu\software\microsoft\mediaplayer\**",
    r"hkcu\software\microsoft\office\*\outlook\office finder",
    r"hkcu\software\microsoft\office\*\*\reading locations",
    r"hkcu\software\microsoft\office\*\*\security\trusted documents\trustrecords",
    r"hkcu\software\microsoft\office\*\common\officestart\web\templates",
    r"hkcu\identities\*\software\microsoft\outlook express\*\recent stationery list",
    // Browsers that do not keep to `Software`
    r"hkcu\360\**",
    r"hkcu\aol\**",
    r"hkcu\norton\**",
    r"hklm\software\microsoft\direct*\mostrecentapplication",
    r"hklm\software\microsoft\microsoft sql server\*\tools\shell\*mrulist",
    r"hklm\software\microsoft\radar\heapleakdetection\diagnosedapplications",
    r"hklm\software\microsoft\esent\process",
    r"hklm\software\microsoft\windows\windows error reporting\*livekernelreports\*",
];

/// Traces in keys that hold more than that: key and name of the value. The whole key stays.
const TRACE_VALUES: &[(&str, &str)] = &[
    (r"hkcu\software\microsoft\windows\currentversion\explorer", "screenshotindex"),
    (r"hkcu\software\microsoft\windows\currentversion\explorer\taskband", "favoriteschanges"),
    (r"hkcu\software\microsoft\windows\currentversion\explorer\startpage*", "programscache*"),
    (r"hkcu\software\microsoft\windows\currentversion\applets\regedit", "lastkey"),
    (r"hkcu\software\microsoft\notepad", "iwindowpos*"),
    (r"hkcu\software\microsoft\mpeg2demultiplexer", "writecapture*"),
    (r"hkcu\software\microsoft\office\*\*", "fontinfocache"),
    (r"hkcu\software\microsoft\office\common", "fontbmpcache"),
    (r"hkcu\software\microsoft\office\*\mse", "lastloadedsolution"),
    (r"hkcu\software\microsoft\office\*\common\internet", "userwhlinknavigation"),
    // The places of appointments, in the middle of a mail profile
    (r"hkcu\software\microsoft\office\*\outlook\profiles\*\0a0d020000000000c000000000000046", "101f0445"),
    (r"hkcu\software\microsoft\office\*\outlook\diagnostics\bootdiagnosticsdata", "bootdiagnosticslogfile"),
    (r"software\microsoft\windows\windows error reporting\debug", "storelocation"),
    (r"hklm\software\microsoft\windows\windows error reporting\fulllivekernelreports", "lastfulllivereport"),
    (r"hklm\software\microsoft\*games\**", "zone"),
    (r"hklm\software\odbc\temporary (volatile) jet dsn *", "defaultdir"),
];
/// Hives of Windows itself, in which services leave the same traces as a user. The usual lists count there too, but
/// only for programs and traces.
const SYSTEM_ACCOUNTS: &[&str] = &[".default", "s-1-5-18", "s-1-5-19", "s-1-5-20"];

/// How Windows and Office name what was opened last. In the last key or in the name of the value, and only below
/// `Software\Microsoft`, that is enough.
const TRACE_WORDS: &[&str] = &["mru", "recent", "history", "typedurl", "lastfile", "searchstring", "replacestring"];

const FIREWALL: &str = r"hklm\system\currentcontrolset\services\sharedaccess\parameters\firewallpolicy\firewallrules";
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

/// Where Windows puts what an old program without rights wrote to `HKLM\Software`.
const VIRTUAL_STORE: &str = r"HKCU\Software\Classes\VirtualStore\MACHINE\";

/// `HKU\.DEFAULT\Software\…` as `HKCU\Software\…`, and so for a program in the virtual store.
fn seen_as_user(key: &str) -> Option<String> {
    if key.get(..VIRTUAL_STORE.len()).is_some_and(|start| start.eq_ignore_ascii_case(VIRTUAL_STORE)) {
        return Some(format!(r"HKCU\{}", &key[VIRTUAL_STORE.len()..]));
    }
    let mut parts = key.splitn(3, '\\');
    let hive = parts.next()?.eq_ignore_ascii_case("HKU");
    let known = SYSTEM_ACCOUNTS.contains(&parts.next()?.to_lowercase().as_str());
    let rest = parts.next()?;
    (hive && known).then(|| format!(r"HKCU\{rest}"))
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
    matches!(change.plain(), Change::RegSet { key, .. } | Change::RegValue { key, .. }
        if split(key).is_some_and(|parts| is_environment(&parts)))
}

/// The program a firewall rule is for. `None` when this is no rule, and an empty text when it names no program.
#[cfg(any(windows, test))]
pub(crate) fn program_of_rule(key: &str, value: &RegData) -> Option<String> {
    split(key).filter(|parts| listed(&[FIREWALL], parts))?;
    // v2.31|Action=Allow|Dir=In|App=C:\Program Files\Tool\tool.exe|Name=Tool|
    let rule = text_of(value);
    Some(rule.split('|').find_map(|part| part.strip_prefix("App=")).unwrap_or_default().to_owned())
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
    let single =
        |name: &str| TRACE_VALUES.iter().any(|(key, pattern)| wildcard(pattern, name) && listed(&[key], parts));
    listed(TRACES, parts)
        || value.is_some_and(single)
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
        Change::IfStill { change, .. } => return allowed(change),
        _ => return Err(t("Keine Änderung der Registry", "Not a registry change")),
    };
    if ok { Ok(()) } else { Err(refused(key)) }
}

fn refused(key: &str) -> Text {
    t(&format!("{key} wird nicht angefasst"), &format!("{key} is never touched"))
}

/// Switches of Windows that [`crate::speed`] offers: 0 or 1, and nothing else ever.
const SWITCHES: &[(&str, &str)] = &[
    (r"hkcu\software\microsoft\windows\currentversion\gamedvr", "appcaptureenabled"),
    (r"hkcu\software\microsoft\windows\currentversion\gamedvr", "historicalcaptureenabled"),
    (r"hklm\software\policies\microsoft\edge", "startupboostenabled"),
    (r"hklm\software\policies\microsoft\edge", "backgroundmodeenabled"),
    (r"hklm\software\policies\microsoft\dsh", "allownewsandinterests"),
];

fn is_switch(parts: &[String], name: &str, before: Option<&RegData>, after: &RegData) -> bool {
    let number = |data: &RegData| data.kind == 4 && data.data.len() == 4;
    SWITCHES.iter().any(|(key, value)| name.eq_ignore_ascii_case(value) && listed(&[key], parts))
        && before.is_none_or(number)
        && number(after)
        && after.data[0] < 2
        && after.data[1..] == [0; 3]
}

fn may_set(key: &str, name: &str, before: Option<&RegData>, after: &RegData) -> bool {
    // Windows reads a name only up to a zero, so with one in it another value would be meant.
    let Some(parts) = split(key).filter(|_| !name.contains('\0')) else { return false };
    if is_environment(&parts) {
        // PATH is only cleaned up: it was there, keeps its type, and something is left.
        return name.eq_ignore_ascii_case("path")
            && before.is_some_and(|before| before.kind == after.kind && matches!(after.kind, 1 | 2))
            && after.data.len() > 2;
    }
    (listed(&[APPROVED], &parts) && !name.is_empty() && after.kind == 3)
        || (listed(&[APP_STATE], &parts) && name.eq_ignore_ascii_case("state") && after.kind == 4)
        || is_switch(&parts, name, before, after)
}

fn may_delete_value(key: &str, name: &str) -> bool {
    let name = name.to_lowercase();
    if let Some(key) = seen_as_user(key) {
        let ours = |parts: Vec<String>| of_a_program(&parts, false) || is_trace(&parts, Some(&name));
        return !name.is_empty() && !name.contains('\0') && split(&key).is_some_and(ours);
    }
    let Some(parts) = split(key) else { return false };
    if name.is_empty()
        || name.contains('\0')
        || (is_environment(&parts) && VARIABLES.iter().any(|variable| wildcard(variable, &name)))
    {
        return false;
    }
    listed(VALUES, &parts) || of_a_program(&parts, false) || is_trace(&parts, Some(&name))
}

fn may_delete_key(key: &str) -> bool {
    if let Some(key) = seen_as_user(key) {
        return split(&key).is_some_and(|parts| of_a_program(&parts, true) || is_trace(&parts, None));
    }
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

/// A file type or a kind of link of a program, such as `Player.mp3`: a key right below `Software\Classes`. Not on the list,
/// because its name does not say whose it is. It only goes when nothing in it works any more, see [`commands_of_type`].
pub(crate) fn is_type(key: &str) -> bool {
    split(key).is_some_and(|parts| {
        parts.len() == 4
            && parts[1..3] == ["software", "classes"].map(str::to_owned)
            && !parts[3].starts_with('.')
            && !SYSTEM_TYPES.contains(&parts[3].as_str())
            && !SYSTEM_PLACES.contains(&parts[3].as_str())
    })
}

/// Values that say: this entry of a menu is not started by its command.
#[cfg(any(windows, test))]
pub(crate) const OTHER_WAYS: &[&str] =
    &["ExplorerCommandHandler", "SubCommands", "ExtendedSubCommandsKey", "CommandStateHandler"];

/// The commands of a file type, one for each entry below `shell`, and the classes that take files for it. `None` when
/// there is more to it than commands and a picture, or when one of them is started another way.
#[cfg(any(windows, test))]
pub(crate) fn commands_of_type(tree: &[SavedKey]) -> Option<(Vec<String>, Vec<String>)> {
    let top = tree.first()?.key.len();
    let (mut commands, mut drops) = (Vec::new(), Vec::new());
    let mut verbs = 0;
    for saved in tree {
        let below = saved.key.get(top..)?.to_lowercase();
        let has = |name: &str| saved.values.iter().any(|(value, _)| value.eq_ignore_ascii_case(name));
        match below.split('\\').skip(1).collect::<Vec<_>>()[..] {
            [] | ["defaulticon"] | ["shell"] => {}
            ["shell", _] if !OTHER_WAYS.iter().any(|name| has(name)) => verbs += 1,
            ["shell", _, "command"] if !has("DelegateExecute") => {
                commands.extend(saved.values.iter().find(|(name, _)| name.is_empty()).map(|(_, data)| text_of(data)));
            }
            // A class that takes the files, on top of the command
            ["shell", _, "droptarget"] => {
                let class = saved.values.iter().find(|(name, _)| name.eq_ignore_ascii_case("Clsid"))?;
                drops.push(text_of(&class.1));
            }
            // Old programs were told by message what to do. Without the program nobody listens.
            ["shell", _, "ddeexec", ..] => {}
            _ => return None,
        }
    }
    let complete = commands.len() == verbs;
    // Often the same for all entries
    for list in [&mut commands, &mut drops] {
        list.sort();
        list.dedup();
    }
    complete.then_some((commands, drops))
}

/// The programs and libraries a class names, as command lines, wherever it is registered.
#[cfg(windows)]
pub(crate) fn commands_of_class(class: &str) -> Result<Vec<String>, Text> {
    let mut commands = Vec::new();
    for list in [r"HKLM\SOFTWARE\Classes", r"HKCU\Software\Classes"] {
        for view in ["CLSID", r"WOW6432Node\CLSID"] {
            for (server, library) in [("LocalServer32", false), ("InprocServer32", true)] {
                let line = value(&format!(r"{list}\{view}\{class}\{server}"), "")?.map(|data| text_of(&data));
                commands.extend(line.map(|line| if library { format!("\"{line}\"") } else { line }));
            }
        }
    }
    Ok(commands)
}

/// A COM class. The key only has a number, so [`serves_windows`] has to look inside.
pub(crate) fn is_class(key: &str) -> bool {
    split(key)
        .is_some_and(|parts| parts.len() == 5 && parts[1..4] == ["software", "classes", "clsid"].map(str::to_owned))
}

/// A COM class whose program is part of Windows.
pub(crate) fn serves_windows(tree: &[SavedKey]) -> bool {
    tree.first().is_some_and(|first| is_class(&first.key))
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
pub(crate) use win::{
    announce, delete_all, delete_tree, delete_value, flat, is_reachable, is_there, restore, restore_into, set_value,
    tree, value,
};

/// To build traps and rights, the way somebody else would.
#[cfg(all(test, windows))]
pub(crate) use win::{create_over, plant_link, remove_link, rights_from, set_rules, write_if_there};

#[cfg(not(windows))]
pub(crate) use none::{
    announce, delete_all, delete_tree, delete_value, is_reachable, is_there, restore, set_value, tree, value,
};

#[cfg(not(windows))]
mod none {
    use super::*;

    fn no_registry<T>() -> Result<T, Text> {
        Err(t("Registry gibt es nur unter Windows", "Only Windows has a registry"))
    }

    pub(crate) fn value(_key: &str, _name: &str) -> Result<Option<RegData>, Text> {
        no_registry()
    }

    pub(crate) fn is_reachable(_key: &str) -> Result<bool, Text> {
        no_registry()
    }

    pub(crate) fn is_there(_key: &str) -> Result<bool, Text> {
        no_registry()
    }

    pub(crate) fn tree(_key: &str) -> Result<Option<Vec<SavedKey>>, Text> {
        no_registry()
    }

    pub(crate) fn set_value(_key: &str, _name: &str, _data: &RegData) -> Result<(), Text> {
        no_registry()
    }

    pub(crate) fn delete_value(_key: &str, _name: &str) -> Result<(), Text> {
        no_registry()
    }

    pub(crate) fn delete_tree(_tree: &[SavedKey]) -> Result<(), Text> {
        no_registry()
    }

    pub(crate) fn delete_all(_key: &str) -> Result<(), Text> {
        no_registry()
    }

    pub(crate) fn restore(_keys: &[SavedKey]) -> Result<(), Text> {
        no_registry()
    }

    pub(crate) fn announce() {}
}

/// Everything that changes something goes from key to key over open handles ([`reach`]), never by the text of a path. A
/// program without administrator rights may put a link (`REG_LINK`) in the place of a key at any moment, and by path we
/// would delete or write where it leads to.
#[cfg(windows)]
mod win {
    use super::{RegData, SavedKey};
    use crate::sweep::rights;
    use crate::text::{Text, t};
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::io;
    use windows::Wdk::System::Registry::NtDeleteKey;
    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, LPARAM,
        RtlNtStatusToDosError, STATUS_CANNOT_DELETE, WIN32_ERROR, WPARAM,
    };
    use windows::Win32::Security::{
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, OBJECT_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    };
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_CREATE_SUB_KEY, KEY_READ, KEY_SET_VALUE,
        REG_CREATE_KEY_DISPOSITION, REG_CREATED_NEW_KEY, REG_OPEN_CREATE_OPTIONS, REG_OPTION_OPEN_LINK, REG_SAM_FLAGS,
        REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW, RegGetKeySecurity,
        RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetKeySecurity, RegSetValueExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    use windows::core::{HSTRING, PWSTR, w};

    /// More than this is refused, not saved by halves.
    const MAX_ENTRIES: usize = 5_000;
    const MAX_BYTES: usize = 4 * 1024 * 1024;
    /// The type of the value that makes its key a link to another one, and the name of that value
    const REG_LINK: u32 = 6;
    const LINK: &str = "SymbolicLinkValue";
    const FOLLOW: REG_OPEN_CREATE_OPTIONS = REG_OPEN_CREATE_OPTIONS(0);
    /// The standard rights: delete, and change the rights and the owner
    const DELETE: REG_SAM_FLAGS = REG_SAM_FLAGS(0x1_0000);
    const CHANGE_RIGHTS: u32 = 0x4_0000 | 0x8_0000;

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
        Err(Text::same(format!("{what}: {}", io::Error::from_raw_os_error(rc.0 as i32))))
    }

    /// Splits `HKLM\path` into the root and the path below it. There are no other roots.
    fn split(key: &str) -> Result<(HKEY, &str), Text> {
        match key.split_once('\\') {
            Some((hive, path)) if hive.eq_ignore_ascii_case("HKLM") => Ok((HKEY_LOCAL_MACHINE, path)),
            Some((hive, path)) if hive.eq_ignore_ascii_case("HKCU") => Ok((HKEY_CURRENT_USER, path)),
            Some((hive, path)) if hive.eq_ignore_ascii_case("HKU") => Ok((HKEY_USERS, path)),
            _ => Err(t(&format!("{key}: unbekannte Wurzel"), &format!("{key}: unknown root"))),
        }
    }

    /// `None` when there is no such key below `parent`. `key` is only for the message.
    fn open(
        parent: HKEY,
        name: &str,
        options: REG_OPEN_CREATE_OPTIONS,
        access: REG_SAM_FLAGS,
        key: &str,
    ) -> Result<Option<Hkey>, Text> {
        let mut out = HKEY::default();
        // SAFETY: `parent` is open, `out` is valid memory for the result.
        let rc = unsafe { RegOpenKeyExW(parent, &HSTRING::from(name), Some(options.0), access, &mut out) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        done(rc, key)?;
        Ok(Some(Hkey(out)))
    }

    fn is_link(hkey: &Hkey) -> bool {
        let mut kind = REG_VALUE_TYPE(0);
        // SAFETY: without a buffer Windows only tells the type.
        let rc = unsafe { RegQueryValueExW(hkey.0, &HSTRING::from(LINK), None, Some(&mut kind), None, None) };
        rc == ERROR_SUCCESS && kind.0 == REG_LINK
    }

    fn a_link(key: &str) -> Text {
        t(&format!("{key} ist ein Verweis"), &format!("{key} is a link"))
    }

    /// Keys outside of `HKCU` are changed with administrator rights. So only where nobody else can write, or for the keys
    /// above (`strict` is off): nobody else can delete them.
    fn guard(hkey: &Hkey, key: &str, strict: bool) -> Result<(), Text> {
        let ours = key.get(..4).is_some_and(|hive| hive.eq_ignore_ascii_case("HKCU"));
        if ours || rights::key_is_closed(hkey.0, strict).map_err(|e| super::super::failed(&e))? {
            return Ok(());
        }
        Err(t(
            &format!("{key}: Mit Adminrechten nur Schlüssel, in die sonst niemand schreibt"),
            &format!("{key}: With administrator rights only keys nobody else can write to"),
        ))
    }

    /// One key further down that is no link, with everything it has to be for a change. `None` when it is gone.
    fn below(parent: HKEY, name: &str, access: REG_SAM_FLAGS, key: &str) -> Result<Option<Hkey>, Text> {
        let Some(hkey) = open(parent, name, REG_OPTION_OPEN_LINK, access | KEY_READ, key)? else { return Ok(None) };
        if is_link(&hkey) {
            return Err(a_link(key));
        }
        guard(&hkey, key, true)?;
        Ok(Some(hkey))
    }

    /// Opens a key level by level. `create`: makes what is missing. The bool says whether the last one is new. Another
    /// program can make or delete a key above it at the same moment, then it works the next time.
    fn reach(key: &str, access: REG_SAM_FLAGS, create: Option<Rights>) -> Result<Option<(Hkey, bool)>, Text> {
        let mut found = walk(key, access, create);
        for _ in 0..3 {
            if found.is_ok() || create.is_none() {
                break;
            }
            found = walk(key, access, create);
        }
        found
    }

    /// On the way two links are followed: the classes of the user, and those of the computer that only administrators
    /// can change, such as `CurrentControlSet`. Everything else is somebody's trap or a mistake.
    fn walk(key: &str, access: REG_SAM_FLAGS, create: Option<Rights>) -> Result<Option<(Hkey, bool)>, Text> {
        let (root, path) = split(key)?;
        let of_computer = root != HKEY_CURRENT_USER;
        let mut here: Option<Hkey> = None;
        let mut end = key.len() - path.len();
        for name in path.split('\\') {
            end += name.len();
            let so_far = &key[..end];
            let last = end == key.len();
            end += 1;
            let parent = here.as_ref().map_or(root, |hkey| hkey.0);
            let there = if last {
                below(parent, name, access, so_far)?
            } else {
                match open(parent, name, REG_OPTION_OPEN_LINK, KEY_READ, so_far)? {
                    Some(link) if is_link(&link) => {
                        if !of_computer && !so_far.eq_ignore_ascii_case(r"HKCU\Software\Classes") {
                            return Err(a_link(so_far));
                        }
                        guard(&link, so_far, true)?;
                        open(parent, name, FOLLOW, KEY_READ, so_far)?
                    }
                    other => other,
                }
            };
            here = Some(match (there, create) {
                (Some(hkey), _) => {
                    if !last {
                        guard(&hkey, so_far, false)?;
                    }
                    hkey
                }
                (None, None) => return Ok(None),
                (None, Some(rights)) if last => return Ok(Some((fresh(parent, name, so_far, rights)?, true))),
                (None, Some(_)) => fresh(parent, name, so_far, Rights::Inherited)?,
            });
        }
        Ok(here.map(|hkey| (hkey, false)))
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Rights {
        /// From the key above, as for any new key
        Inherited,
        /// Only for us, SYSTEM and administrators, until the saved ones are set. So nobody reads along in between.
        Closed,
    }

    fn closed() -> Result<rights::Local, Text> {
        rights::descriptor("D:P(A;;KA;;;OW)(A;;KA;;;SY)(A;;KA;;;BA)").map_err(|e| super::super::failed(&e))
    }

    /// Creates a key that is not there. One that came in between, link or not, is an error.
    fn fresh(parent: HKEY, name: &str, key: &str, rights: Rights) -> Result<Hkey, Text> {
        let rules = if rights == Rights::Closed { Some(closed()?) } else { None };
        let attributes = rules.as_ref().map(|rules| SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: rules.0,
            bInheritHandle: false.into(),
        });
        let access = KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY | REG_SAM_FLAGS(CHANGE_RIGHTS);
        let (mut out, mut how) = (HKEY::default(), REG_CREATE_KEY_DISPOSITION::default());
        // SAFETY: `parent` is open, `attributes` lives during the call, both results are valid memory.
        let rc = unsafe {
            RegCreateKeyExW(
                parent,
                &HSTRING::from(name),
                None,
                None,
                REG_OPTION_OPEN_LINK,
                access,
                attributes.as_ref().map(|attributes| &raw const *attributes),
                &mut out,
                Some(&mut how),
            )
        };
        done(rc, key)?;
        let hkey = Hkey(out);
        if how == REG_CREATED_NEW_KEY { Ok(hkey) } else { Err(changing(key)) }
    }

    /// Is the key there? An error when it may not be changed by us: a link on the way, or others can write there.
    pub(crate) fn is_reachable(key: &str) -> Result<bool, Text> {
        Ok(reach(key, KEY_READ, None)?.is_some())
    }

    /// Is there such a key? Straight by path, for questions.
    pub(crate) fn is_there(key: &str) -> Result<bool, Text> {
        let (root, path) = split(key)?;
        Ok(open(root, path, FOLLOW, KEY_READ, key)?.is_some())
    }

    /// The value as it is now, `None` when there is no such value or key. Straight by path: this only reads, and the
    /// sources ask it thousands of times.
    pub(crate) fn value(key: &str, name: &str) -> Result<Option<RegData>, Text> {
        let (root, path) = split(key)?;
        let Some(hkey) = open(root, path, FOLLOW, KEY_READ, key)? else { return Ok(None) };
        let name_wide = HSTRING::from(name);
        let mut kind = REG_VALUE_TYPE(0);
        let mut len = 0u32;
        // SAFETY: without a buffer Windows only tells type and length.
        let rc = unsafe { RegQueryValueExW(hkey.0, &name_wide, None, Some(&mut kind), None, Some(&mut len)) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        done(rc, name)?;
        let mut data = vec![0u8; len as usize];
        // SAFETY: `data` has exactly the length Windows just told. If it has grown since, the call fails.
        let rc = unsafe {
            RegQueryValueExW(hkey.0, &name_wide, None, Some(&mut kind), Some(data.as_mut_ptr()), Some(&mut len))
        };
        done(rc, name)?;
        data.truncate(len as usize);
        Ok(Some(RegData { kind: kind.0, data }))
    }

    /// One key with its values, without what is below it.
    pub(crate) fn flat(key: &str) -> Result<Option<SavedKey>, Text> {
        let Some((hkey, _)) = reach(key, KEY_READ, None)? else { return Ok(None) };
        let values = values(&hkey, key, MAX_BYTES)?.ok_or_else(|| too_large(key))?;
        Ok(Some(SavedKey { key: key.to_owned(), values, rights: None }))
    }

    /// The key with everything below it, a key always before its subkeys. `None` when it is gone. What cannot be saved
    /// whole is an error: too much, something unreadable, or a link that leads somewhere else.
    pub(crate) fn tree(key: &str) -> Result<Option<Vec<SavedKey>>, Text> {
        let Some((top, _)) = reach(key, KEY_READ, None)? else { return Ok(None) };
        let mut saved = Vec::new();
        let mut waiting = vec![(key.to_owned(), top)];
        let (mut entries, mut bytes) = (0, 0);
        while let Some((path, hkey)) = waiting.pop() {
            let values = values(&hkey, &path, MAX_BYTES)?.ok_or_else(|| too_large(key))?;
            let names = subkeys(&hkey, &path)?;
            entries += values.len() + names.len();
            bytes += values.iter().map(|(name, data)| name.len() + data.data.len()).sum::<usize>();
            if entries > MAX_ENTRIES || bytes > MAX_BYTES {
                return Err(too_large(key));
            }
            for name in names {
                let path = format!(r"{path}\{name}");
                // Gone while we were reading: then the tree is not whole.
                let sub = below(hkey.0, &name, KEY_READ, &path)?.ok_or_else(|| changing(key))?;
                waiting.push((path, sub));
            }
            let rights = Some(rights_of(&hkey, &path)?);
            saved.push(SavedKey { key: path, values, rights });
        }
        Ok(Some(saved))
    }

    fn too_large(key: &str) -> Text {
        t(&format!("{key} ist zu groß zum Sichern"), &format!("{key} is too large to save"))
    }

    fn changing(key: &str) -> Text {
        t(&format!("{key} ändert sich gerade"), &format!("{key} is changing right now"))
    }

    const RIGHTS: OBJECT_SECURITY_INFORMATION = OBJECT_SECURITY_INFORMATION(
        OWNER_SECURITY_INFORMATION.0 | GROUP_SECURITY_INFORMATION.0 | DACL_SECURITY_INFORMATION.0,
    );

    /// Owner, group and access list, in the format of Windows without pointers.
    fn rights_of(hkey: &Hkey, key: &str) -> Result<Vec<u8>, Text> {
        // Enough for nearly all of them, so it is one call.
        let mut bytes = vec![0u8; 1024];
        loop {
            let mut len = bytes.len() as u32;
            let descriptor = PSECURITY_DESCRIPTOR(bytes.as_mut_ptr().cast());
            // SAFETY: the buffer is passed with its length.
            let rc = unsafe { RegGetKeySecurity(hkey.0, RIGHTS, Some(descriptor), &mut len) };
            if rc != ERROR_SUCCESS && len as usize > bytes.len() {
                bytes.resize(len as usize, 0);
                continue;
            }
            done(rc, key)?;
            // The length only comes back when the buffer was too small, so the parts have to tell it.
            // SAFETY: Windows just filled in this descriptor.
            bytes.truncate(unsafe { windows::Win32::Security::GetSecurityDescriptorLength(descriptor) } as usize);
            return Ok(bytes);
        }
    }

    /// Without administrator rights an owner that is somebody else cannot be set. Then the key is ours, and only who
    /// may do what with it is as before.
    fn set_rights(hkey: &Hkey, rights: &[u8], key: &str) -> Result<(), Text> {
        let mut bytes = rights.to_vec();
        // Byte 3 has the upper half of the flags. Windows drops the note that entries come from above (0x04) unless it
        // is asked to keep it (0x01).
        if let Some(flags) = bytes.get_mut(3)
            && *flags & 0x04 != 0
        {
            *flags |= 0x01;
        }
        rights::may_give_away();
        let descriptor = PSECURITY_DESCRIPTOR(bytes.as_mut_ptr().cast::<c_void>());
        // SAFETY: the descriptor has no pointers and lives during the call, Windows checks what is in it.
        let set = |what| unsafe { RegSetKeySecurity(hkey.0, what, descriptor) };
        if set(RIGHTS) == ERROR_SUCCESS { Ok(()) } else { done(set(DACL_SECURITY_INFORMATION), key) }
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
                return Err(a_link(key));
            }
            let name = exact(&name[..name_len as usize], key)?;
            out.push((name, RegData { kind, data: data[..data_len as usize].to_vec() }));
        }
        Ok(Some(out))
    }

    pub(crate) fn set_value(key: &str, name: &str, data: &RegData) -> Result<(), Text> {
        restore(&[SavedKey { key: key.to_owned(), values: vec![(name.to_owned(), data.clone())], rights: None }])
    }

    pub(crate) fn delete_value(key: &str, name: &str) -> Result<(), Text> {
        let Some((hkey, _)) = reach(key, KEY_SET_VALUE, None)? else { return Ok(()) };
        // SAFETY: `hkey` is open for changes.
        match unsafe { RegDeleteValueW(hkey.0, &HSTRING::from(name)) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            rc => done(rc, name),
        }
    }

    /// `false` when there is still a key below it. The key itself goes, never what a link leads to.
    fn delete(hkey: &Hkey, key: &str) -> Result<bool, Text> {
        // SAFETY: `hkey` is open with the right to delete it. The Win32 calls only delete by name and follow links.
        let status = unsafe { NtDeleteKey(HANDLE(hkey.0.0)) };
        if status == STATUS_CANNOT_DELETE {
            return Ok(false);
        }
        // SAFETY: only turns one number into another.
        done(WIN32_ERROR(unsafe { RtlNtStatusToDosError(status) }), key)?;
        Ok(true)
    }

    /// Deletes the keys of a tree, from the inside out. All are opened before the first goes, so one that is locked
    /// stops it while everything is still there. A subkey that is not in the tree stops it too.
    pub(crate) fn delete_tree(tree: &[SavedKey]) -> Result<(), Text> {
        let mut open: HashMap<&str, Hkey> = HashMap::with_capacity(tree.len());
        for saved in tree {
            let (above, name) = saved.key.rsplit_once('\\').unwrap_or_default();
            let hkey = match open.get(above) {
                Some(parent) => below(parent.0, name, DELETE, &saved.key)?,
                None => reach(&saved.key, DELETE, None)?.map(|(hkey, _)| hkey),
            };
            open.insert(&saved.key, hkey.ok_or_else(|| changing(&saved.key))?);
        }
        for saved in tree.iter().rev() {
            if let Some(hkey) = open.get(saved.key.as_str())
                && !delete(hkey, &saved.key)?
            {
                return Err(changing(&saved.key));
            }
        }
        Ok(())
    }

    /// Deletes a key with everything below it, however much and whatever is changing in it right now. Nothing is read
    /// or kept, that is for traces. What is stuck does not hold up the rest.
    pub(crate) fn delete_all(key: &str) -> Result<(), Text> {
        reach(key, DELETE, None)?.map_or(Ok(()), |(hkey, _)| empty(&hkey, key))
    }

    fn empty(hkey: &Hkey, key: &str) -> Result<(), Text> {
        let mut stuck = Ok(());
        // A program may add a key while we are at it.
        for _ in 0..3 {
            stuck = Ok(());
            for name in subkeys(hkey, key)? {
                let path = format!(r"{key}\{name}");
                let gone = below(hkey.0, &name, DELETE, &path).and_then(|sub| sub.map_or(Ok(()), |s| empty(&s, &path)));
                stuck = stuck.and(gone);
            }
            if stuck.is_ok() && delete(hkey, key)? {
                return Ok(());
            }
        }
        stuck.and(Err(changing(key)))
    }

    /// Creates the keys if they are missing, with their rights, and writes the saved values with type and data.
    pub(crate) fn restore(keys: &[SavedKey]) -> Result<(), Text> {
        let mut new = Vec::new();
        for saved in keys {
            let rights = if saved.rights.is_some() { Rights::Closed } else { Rights::Inherited };
            let Some((hkey, is_new)) = reach(&saved.key, KEY_SET_VALUE, Some(rights))? else { continue };
            write(&hkey, saved)?;
            if let Some(rights) = saved.rights.as_ref().filter(|_| is_new) {
                new.push((hkey, rights, &saved.key));
            }
        }
        // Last, because the old rights may not let us add the keys below.
        new.iter().try_for_each(|(hkey, rights, key)| set_rights(hkey, rights, key))
    }

    /// The same when Windows has just made the first key for us, as it does for a service. That one has the usual
    /// rights so far, and gets its own like the others.
    pub(crate) fn restore_into(keys: &[SavedKey]) -> Result<(), Text> {
        let Some((SavedKey { key, rights: Some(rights), .. }, _)) = keys.split_first() else { return restore(keys) };
        let access = REG_SAM_FLAGS(CHANGE_RIGHTS);
        let (hkey, _) = reach(key, access, None)?.ok_or_else(|| changing(key))?;
        let rules = closed()?;
        // SAFETY: `hkey` is open for this, the rules live during the call.
        let rc = unsafe { RegSetKeySecurity(hkey.0, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR(rules.0)) };
        done(rc, key)?;
        restore(keys)?;
        set_rights(&hkey, rights, key)
    }

    fn write(hkey: &Hkey, saved: &SavedKey) -> Result<(), Text> {
        for (name, value) in &saved.values {
            // For a text without a zero at the end Windows looks one character further and takes a zero it finds there
            // along. So something else stands there, and every byte comes back as it was.
            let mut data = value.data.clone();
            data.extend([0xFF; 2]);
            let (kind, data) = (REG_VALUE_TYPE(value.kind), &data[..value.data.len()]);
            // SAFETY: the data lives during the call.
            done(unsafe { RegSetValueExW(hkey.0, &HSTRING::from(name), None, kind, Some(data)) }, name)?;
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

    /// Puts a link in place of a key, as an attacker would. `target` below `HKCU\`.
    #[cfg(test)]
    pub(crate) fn plant_link(key: &str, target: &str) {
        use windows::Win32::System::Registry::{KEY_CREATE_LINK, REG_OPTION_CREATE_LINK};
        let (root, path) = split(key).unwrap();
        let target = format!(r"\REGISTRY\USER\{}\{}", rights::account(), split(target).unwrap().1);
        let target: Vec<u8> = target.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut out = HKEY::default();
        // SAFETY: `out` is valid memory for the result, `target` lives during the call.
        unsafe {
            let access = KEY_SET_VALUE | KEY_CREATE_LINK;
            let path = HSTRING::from(path);
            RegCreateKeyExW(root, &path, None, None, REG_OPTION_CREATE_LINK, access, None, &mut out, None)
                .ok()
                .unwrap();
            let link = Hkey(out);
            RegSetValueExW(link.0, &HSTRING::from(LINK), None, REG_VALUE_TYPE(REG_LINK), Some(&target)).ok().unwrap();
        }
    }

    /// Removes a link again, without what it leads to.
    #[cfg(test)]
    pub(crate) fn remove_link(key: &str) {
        let (root, path) = split(key).unwrap();
        let link = open(root, path, REG_OPTION_OPEN_LINK, DELETE, key).unwrap().unwrap();
        assert!(delete(&link, key).unwrap());
    }

    /// What happens when a link comes in between the look and the creation.
    #[cfg(test)]
    pub(crate) fn create_over(key: &str) -> Result<(), Text> {
        let (root, path) = split(key).unwrap();
        fresh(root, path, key, Rights::Inherited).map(|_| ())
    }

    /// Writes as another program does that holds its key: never creates it.
    #[cfg(test)]
    pub(crate) fn write_if_there(key: &str, name: &str, data: &RegData) -> Option<()> {
        let (root, path) = split(key).ok()?;
        let hkey = open(root, path, FOLLOW, KEY_SET_VALUE, key).ok()??;
        // SAFETY: the data lives during the call.
        unsafe { RegSetValueExW(hkey.0, &HSTRING::from(name), None, REG_VALUE_TYPE(data.kind), Some(&data.data)) }
            .ok()
            .ok()
    }

    /// The bytes that [`SavedKey::rights`] has for this short form.
    #[cfg(test)]
    pub(crate) fn rights_from(rules: &str) -> Vec<u8> {
        let rules = rights::descriptor(rules).unwrap();
        // SAFETY: Windows made the descriptor in one piece of memory, and says how long that is.
        unsafe {
            let len = windows::Win32::Security::GetSecurityDescriptorLength(PSECURITY_DESCRIPTOR(rules.0));
            std::slice::from_raw_parts(rules.0.cast::<u8>(), len as usize).to_vec()
        }
    }

    /// Sets the rights of a key from their short form.
    #[cfg(test)]
    pub(crate) fn set_rules(key: &str, rules: &str) {
        let (root, path) = split(key).unwrap();
        let hkey = open(root, path, FOLLOW, REG_SAM_FLAGS(CHANGE_RIGHTS), key).unwrap().unwrap();
        let rules = rights::descriptor(rules).unwrap();
        // SAFETY: the rules live during the call.
        let rc = unsafe { RegSetKeySecurity(hkey.0, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR(rules.0)) };
        rc.ok().unwrap();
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

    /// A type is not on the list, its name says nothing. What is in it decides.
    #[test]
    fn a_file_type_is_only_commands_and_a_picture() {
        assert!(is_type(r"HKLM\SOFTWARE\Classes\Player.mp3") && is_type(r"HKCU\Software\Classes\player"));
        assert!(!key(r"HKLM\SOFTWARE\Classes\Player.mp3"), "only after a look into it");
        for other in [r"Classes\.mp3", r"Classes\exefile", r"Classes\Directory", r"Classes\Player.mp3\shell", "Player"]
        {
            assert!(!is_type(&format!(r"HKLM\SOFTWARE\{other}")), "{other}");
        }
        let tree = |keys: &[(&str, &str, &str)]| {
            let saved = |(below, name, text): &(&str, &str, &str)| {
                let data = RegData { kind: 1, data: text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
                SavedKey {
                    key: format!(r"HKLM\SOFTWARE\Classes\Player{below}"),
                    values: vec![((*name).into(), data)],
                    rights: None,
                }
            };
            keys.iter().map(saved).collect::<Vec<_>>()
        };
        let mut keys = vec![
            ("", "", "Player"),
            (r"\DefaultIcon", "", "x.dll,1"),
            (r"\Shell", "", "open"),
            (r"\Shell\open", "Icon", "x"),
            (r"\Shell\open\Command", "", "x.exe %1"),
        ];
        assert_eq!(commands_of_type(&tree(&keys)), Some((vec!["x.exe %1".into()], vec![])));
        keys.push((r"\shell\open\DropTarget", "Clsid", "{1}"));
        assert_eq!(commands_of_type(&tree(&keys)), Some((vec!["x.exe %1".into()], vec!["{1}".into()])));
        for more in [
            (r"\shellex\IconHandler", "", "{2}"),
            (r"\CLSID", "", "{2}"),
            (r"\shell\print", "", "an entry without a command"),
            (r"\shell\open", "ExplorerCommandHandler", "{2}"),
            (r"\shell\open\command", "DelegateExecute", "{2}"),
        ] {
            let keys: Vec<_> = keys.iter().copied().chain([more]).collect();
            assert_eq!(commands_of_type(&tree(&keys)), None, "{more:?}");
        }
    }

    #[test]
    fn only_the_listed_switches_can_be_set() {
        let set = |key: &str, name: &str, number: u32| {
            let after = RegData { kind: 4, data: number.to_le_bytes().to_vec() };
            allowed(&Change::RegSet { key: key.into(), name: name.into(), before: None, after }).is_ok()
        };
        let edge = r"HKLM\SOFTWARE\Policies\Microsoft\Edge";
        assert!(set(edge, "StartupBoostEnabled", 0) && set(edge, "StartupBoostEnabled", 1));
        assert!(!set(edge, "StartupBoostEnabled", 2) && !set(edge, "SmartScreenEnabled", 0));
        assert!(!set(r"HKCU\Software\Policies\Microsoft\Edge", "StartupBoostEnabled", 0), "another place");
        assert!(!set(r"HKLM\SOFTWARE\Policies\Microsoft\Windows Defender", "DisableAntiSpyware", 1));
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
            r"HKU\.DEFAULT\Software\Some Viewer",
            r"HKCU\Software\Classes\VirtualStore\MACHINE\Software\WOW6432Node\Some Vendor\App\Recent",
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
            r"HKU\S-1-5-18\Software\Microsoft\Windows\CurrentVersion\Explorer\RecentDocs",
        ] {
            assert!(key(place), "{place}");
        }
        // One value of a key that also holds the pinned programs
        let taskband = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband";
        let value = |name: &str| allowed(&Change::RegValue { key: taskband.into(), name: name.into() }).is_ok();
        assert!(value("FavoritesChanges") && !value("Favorites") && !key(taskband));
    }

    #[test]
    fn everything_else_is_refused() {
        for place in [
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Sub",
            r"HKLM\SYSTEM\CurrentControlSet\Services\Old",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs",
            r"HKU\.DEFAULT\Environment",
            r"HKCU\Software\Classes\VirtualStore\MACHINE\Software",
            r"HKCU\Software\Classes\VirtualStore\MACHINE\Software\Microsoft",
            r"HKCU\Software\Classes\VirtualStore",
            r"HKU\S-1-5-21-1-2-3-1001\Software\Some Viewer",
            "HKCU",
            "",
            "ä",
        ] {
            assert!(allowed(&value_in(place)).is_err(), "{place}");
        }
        let run = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        assert!(allowed(&Change::RegValue { key: run.to_owned(), name: String::new() }).is_err(), "the default value");
        let hidden = Change::RegValue { key: run.to_owned(), name: "App\0hidden".into() };
        assert!(allowed(&hidden).is_err(), "Windows would delete `App`");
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
            r"HKLM\SOFTWARE\Microsoft\Tracing",
            r"HKCU\Software\\Some Maker",
            r"HKCU\Environment",
        ] {
            assert!(!key(place), "{place}");
        }
    }

    /// Winapp2 names traces below keys of Windows that the lists above have to know. What we refuse is refused for a
    /// reason, and nothing else is missing.
    #[test]
    fn of_winapp2_only_these_are_refused() {
        let list = include_str!("../../../../rules/winapp2/winapp2.ini");
        let entries = list.lines().filter(|line| line.starts_with("RegKey")).filter_map(|line| line.split_once('='));
        let refused: Vec<&str> = entries
            .map(|(_, entry)| entry)
            .filter(|entry| {
                let mut parts = entry.split('|');
                let key = parts.next().unwrap_or_default().to_owned();
                let mut names = parts.peekable();
                if names.peek().is_none() {
                    return allowed(&Change::RegKey { key }).is_err();
                }
                names.any(|name| allowed(&Change::RegValue { key: key.clone(), name: name.into() }).is_err())
            })
            .collect();
        let meant = [
            // Settings, no traces: which program opens what, the media keys, scan profiles, autostart that somebody
            // switched off, crash dumps, where Windows asks for its files, and a list of the disk cleanup itself.
            r"hkcu\software\microsoft\windows\currentversion\explorer\fileexts",
            r"hku\.default\software\microsoft\windows\currentversion\explorer\fileexts",
            r"hkcu\software\classes\mime\database\content type",
            r"hkcu\software\microsoft\keyboard\native media players",
            r"hkcu\software\microsoft\windows\currentversion\wia",
            r"hk*\software\microsoft\windows\currentversion\run*\apr_deactivated",
            r"hklm\software\microsoft\windows\windows error reporting\localdumps",
            r"hklm\software\microsoft\windows\currentversion\setup|installation sources",
            r"hklm\software\*microsoft\windows\currentversion\explorer\volumecaches\active setup temp folders|folder",
            // Everybody may write there, so with administrator rights nothing goes.
            r"hklm\software\*microsoft\tracing",
            r"hklm\software\microsoft\windows\currentversion\installservice\state\categorycache",
            // Below `SYSTEM`. Windows writes it again from memory when it shuts down.
            r"hklm\system\currentcontrolset\control\session manager\appcompatcache|*",
            // A program for passwords: its driver, and classes whose names do not say whose they are.
            r"hklm\system\currentcontrolset\*\*block_reader",
            r"hklm\software\classes\.mpf",
            r"hklm\software\classes\mpr.dochostuihandler",
        ];
        let more: Vec<_> = refused
            .iter()
            .filter(|entry| !meant.iter().any(|pattern| wildcard(pattern, &entry.to_lowercase())))
            .collect();
        assert!(more.is_empty() && !refused.is_empty(), "{more:#?}");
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
                rights: None,
            };
            serves_windows(&[SavedKey { key: key.into(), ..SavedKey::default() }, server])
        };
        assert!(class(r"%SystemRoot%\System32\shell32.dll") && class(r"C:\Windows\x.dll") && class("ole32.dll"));
        assert!(!class(r"C:\Program Files\Old\x.dll"));
    }

    #[test]
    fn a_firewall_rule_names_its_program() {
        let key = r"HKLM\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
        let rule = |text: &str| RegData { kind: 1, data: text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let program = |text: &str| program_of_rule(key, &rule(text));
        assert_eq!(program(r"v2.31|Action=Allow|App=C:\Old\x.exe|Name=Old|").as_deref(), Some(r"C:\Old\x.exe"));
        assert_eq!(program("v2.31|Action=Allow|Name=Old|").as_deref(), Some(""));
        assert_eq!(program_of_rule(r"HKCU\Software\Some Maker", &rule("App=x")), None);
    }

    /// Only reads. With administrator rights nothing is changed where everybody may put a link in the way.
    #[cfg(windows)]
    #[test]
    fn keys_of_the_computer_have_to_be_closed_to_others() {
        for closed in [
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKLM\SOFTWARE\Classes\CLSID",
            r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            r"HKLM\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules",
        ] {
            assert_eq!(is_reachable(closed), Ok(true), "{closed}");
        }
        let open = is_reachable(r"HKLM\SOFTWARE\Microsoft\Tracing");
        assert!(open.is_err_and(|why| why.en.contains("nobody else")));
    }

    /// Works in a branch of its own that carries a run number, so nothing real is touched.
    #[cfg(windows)]
    #[test]
    fn trees_come_back_with_type_and_bytes() {
        let branch = format!(r"HKCU\Software\The Cleaner Test\tree {}", crate::journal::new_run());
        let sub = format!(r"{branch}\Sub ä\Deep");
        let saved = |key: &str, values: Vec<(&str, u32, Vec<u8>)>| SavedKey {
            key: key.into(),
            values: values.into_iter().map(|(name, kind, data)| (name.to_owned(), RegData { kind, data })).collect(),
            rights: None,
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
        restore(&[SavedKey { key: sub.clone(), values: many, rights: None }]).unwrap();
        assert!(tree(&branch).is_err(), "too much is refused, not cut");
        delete_all(&branch).unwrap();
        assert_eq!(value(&branch, "").unwrap(), None);
        // Leaves nothing behind. Fails while another test run still has a branch here, and that is fine.
        let _ = delete_tree(&[saved(r"HKCU\Software\The Cleaner Test", vec![])]);
    }
}
