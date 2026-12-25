//! winapp2.ini: die Regelliste, eingestuft über classes.toml, mit Ausnahmen aus overrides.toml.
//! Reihenfolge wie bei Trim: zuerst erkennen, was zum Rechner passt, nur dafür einstufen und messen.
//! Alles übrige (Einträge ohne Treffer) wird nicht einmal angefasst.

use super::paths::{exists, expand, glob};
use super::{area, pair, par_map, risk};
use crate::context::{self, Context};
use crate::finding::{Area, FileSet, Finding, Risk, Way};
use crate::places;
use crate::text::{Text, t};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const INI: &str = include_str!("../../../../rules/winapp2/winapp2.ini");
const CLASSES: &str = include_str!("../../../../rules/winapp2/classes.toml");
const OVERRIDES: &str = include_str!("../../../../rules/winapp2/overrides.toml");

/// Aus Temp-Ordnern nimmt winapp2 nur, was so viele Tage alt ist.
const TEMP_DAYS: u32 = 7;

/// Ein Abschnitt der Liste. Nur die Teile, die wir brauchen, plus die Zeilen für den Fingerabdruck.
pub struct Entry {
    pub name: String,
    /// alle Schlüssel=Wert-Zeilen, getrimmt, in Dateireihenfolge (für `fingerprint`)
    lines: Vec<String>,
    /// `Detect=`: Registry-Schlüssel oder Pfad, einer davon reicht
    detect: Vec<String>,
    /// `DetectFile=`: Pfad, einer davon reicht
    detect_file: Vec<String>,
    keys: Vec<Key>,
    /// `ExcludeKey`: Ausnahmen, "PATH|Ordner|Muster" oder "FILE|Ordner|Name"
    excludes: Vec<String>,
}

/// Ein `FileKey` oder `RegKey` mit seinem Wert.
pub struct Key {
    pub file: bool,
    #[cfg_attr(not(test), allow(dead_code, reason = "nur der Prüfbericht zählt die Nummer mit"))]
    pub nr: u32,
    pub value: String,
}

/// Die ganze Liste, so wie sie gelesen wurde.
pub struct List {
    pub entries: Vec<Entry>,
    /// Stand aus der Zeile `; Version: 261121`, 0 wenn sie fehlt
    pub version: u64,
}

/// Eine Klasse aus classes.toml. Die erste passende gewinnt.
pub struct Class {
    /// 1-basiert, so wie in der Datei gezählt. 0 heißt "nicht eingestuft".
    pub nr: usize,
    matches: Vec<String>,
    not: Vec<String>,
    pub area: Area,
    pub risk: Risk,
    what: Text,
    after: Text,
    /// Zwischenspeicher, Protokolle und Ähnliches: darf nach der Prüfung endgültig gelöscht werden
    permanent: bool,
}

/// Eine Ausnahme aus overrides.toml für einen Abschnitt.
struct Override {
    risk: Option<Risk>,
    /// der Fingerabdruck, mit dem der Eintrag geprüft wurde
    reviewed: Option<String>,
    what: Option<Text>,
    after: Option<Text>,
}

struct Rules {
    classes: Vec<Class>,
    skip: HashSet<String>,
    overrides: HashMap<String, Override>,
}

#[derive(Deserialize)]
struct ClassFile {
    #[serde(default)]
    class: Vec<ClassDef>,
}

#[derive(Deserialize)]
struct ClassDef {
    #[serde(rename = "match")]
    matches: Vec<String>,
    #[serde(default)]
    not: Vec<String>,
    area: String,
    risk: String,
    what: Vec<String>,
    after: Vec<String>,
}

#[derive(Deserialize, Default)]
struct OverrideFile {
    #[serde(default)]
    skip: Vec<String>,
    #[serde(default)]
    rule: HashMap<String, OverrideDef>,
}

#[derive(Deserialize)]
struct OverrideDef {
    risk: Option<String>,
    /// Fingerabdruck als Text. Der alte Wert `true` zählt nicht, er ist kein Nachweis.
    reviewed: Option<toml::Value>,
    what: Option<Vec<String>>,
    after: Option<Vec<String>>,
}

/// Die eingebauten Regeln, einmal je Programmlauf gelesen.
fn embedded_rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| {
        let classes = toml::from_str::<ClassFile>(CLASSES).map(|f| f.class).unwrap_or_default();
        let classes = classes.into_iter().enumerate().map(|(i, def)| compile_class(i + 1, def)).collect();
        let file = toml::from_str::<OverrideFile>(OVERRIDES).unwrap_or_default();
        let overrides = file
            .rule
            .into_iter()
            .map(|(name, def)| {
                let text = |values: Option<Vec<String>>| values.and_then(|v| pair(&v));
                let over = Override {
                    risk: def.risk.as_deref().and_then(risk),
                    reviewed: def.reviewed.as_ref().and_then(|v| v.as_str()).map(str::to_owned),
                    what: text(def.what),
                    after: text(def.after),
                };
                (name, over)
            })
            .collect();
        Rules { classes, skip: file.skip.into_iter().collect(), overrides }
    })
}

/// Die eingebaute Liste.
pub fn built_in() -> &'static List {
    static LIST: OnceLock<List> = OnceLock::new();
    LIST.get_or_init(|| parse_list(INI))
}

/// Liest eine Liste. Zeilen ohne `=` und Kommentare fallen weg, wie beim Prüfen in tools/check_rules.py.
pub fn parse_list(text: &str) -> List {
    let mut entries: Vec<Entry> = Vec::new();
    let mut version = 0;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix(';') {
            if version == 0
                && let Some(number) = comment.trim().strip_prefix("Version:")
                && let Ok(parsed) = number.trim().parse()
            {
                version = parsed;
            }
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            entries.push(Entry {
                name: line[1..line.len() - 1].to_owned(),
                lines: Vec::new(),
                detect: Vec::new(),
                detect_file: Vec::new(),
                keys: Vec::new(),
                excludes: Vec::new(),
            });
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let Some(entry) = entries.last_mut() else { continue };
        entry.lines.push(line.to_owned());
        if let Some(nr) = key.strip_prefix("FileKey").and_then(number) {
            entry.keys.push(Key { file: true, nr, value: value.to_owned() });
        } else if let Some(nr) = key.strip_prefix("RegKey").and_then(number) {
            entry.keys.push(Key { file: false, nr, value: value.to_owned() });
        } else if key == "Detect" {
            entry.detect.push(value.to_owned());
        } else if key == "DetectFile" {
            entry.detect_file.push(value.to_owned());
        } else if key.strip_prefix("ExcludeKey").and_then(number).is_some() {
            entry.excludes.push(value.to_owned());
        }
    }
    List { entries, version }
}

/// Nur Ziffern, mindestens eine: "1" ja, "" und "1a" nein.
fn number(suffix: &str) -> Option<u32> {
    (!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())).then(|| suffix.parse().ok()).flatten()
}

/// Der Stand der Liste aus ihrem Kopf, `None` wenn er fehlt.
pub fn version_of(text: &str) -> Option<u64> {
    let list_version = parse_list(text).version;
    (list_version > 0).then_some(list_version)
}

/// Fingerabdruck eines Eintrags: die ersten 16 Zeichen von SHA-256 über Name und alle Zeilen, mit `\n` verbunden.
/// So steht es in tools/check_rules.py, und jede Änderung am Eintrag macht ihn ungültig.
pub fn fingerprint(entry: &Entry) -> String {
    let mut hasher = Sha256::new();
    hasher.update(entry.name.as_bytes());
    for line in &entry.lines {
        hasher.update(b"\n");
        hasher.update(line.as_bytes());
    }
    hasher.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Die Teile eines `FileKey`-Werts: Pfad und jedes Muster einzeln. Ohne Muster gilt "*".
pub fn file_parts(value: &str) -> Vec<(&str, &str)> {
    let mut fields = value.split('|');
    let path = fields.next().unwrap_or("");
    let patterns = match fields.next() {
        Some(list) if !list.is_empty() => list.split(';').collect(),
        _ => vec!["*"],
    };
    patterns.into_iter().map(|pattern| (path, pattern)).collect()
}

/// Die Tiefe eines `FileKey`-Werts: auch Unterordner (RECURSE), auch der Ordner selbst (REMOVESELF, schließt RECURSE ein).
fn depth(value: &str) -> (bool, bool) {
    let flag = value.split('|').nth(2).unwrap_or("").trim();
    let whole = flag.eq_ignore_ascii_case("REMOVESELF");
    (whole || flag.eq_ignore_ascii_case("RECURSE"), whole)
}

/// Die Teile eines `RegKey`-Werts: Schlüssel und jeder Wertname einzeln. Ohne Namen gilt "".
#[cfg(test)]
fn reg_parts(value: &str) -> Vec<(&str, &str)> {
    let (path, names) = value.split_once('|').unwrap_or((value, ""));
    if names.is_empty() {
        return vec![(path, "")];
    }
    names.split(';').map(|name| (path, name)).collect()
}

fn compile_class(nr: usize, def: ClassDef) -> Class {
    let normalise = |globs: Vec<String>| globs.iter().map(|g| g.to_lowercase().replace('\\', "/")).collect();
    let what = pair(&def.what).unwrap_or_else(|| t("Zwischenspeicher von {app}", "Cache of {app}"));
    let de = what.de.to_lowercase();
    let permanent =
        ["zwischenspeicher", "protokoll", "absturz", "temporär", "installationsrest", "miniatur", "telemetrie"]
            .iter()
            .any(|word| de.contains(word));
    Class {
        nr,
        matches: normalise(def.matches),
        not: normalise(def.not),
        area: area(&def.area).unwrap_or(Area::Programs),
        risk: risk(&def.risk).unwrap_or(Risk::Touchy),
        what,
        after: pair(&def.after).unwrap_or_else(|| {
            t("Unklar, was danach fehlt. Nicht angehakt.", "Unclear what will be missing afterwards. Not ticked.")
        }),
        permanent,
    }
}

/// Die erste Klasse, die passt und nicht ausgeschlossen ist. `text` ist schon klein geschrieben, mit `/`.
fn classify<'a>(classes: &'a [Class], text: &str) -> Option<&'a Class> {
    classes.iter().find(|c| c.matches.iter().any(|g| glob(g, text)) && !c.not.iter().any(|g| glob(g, text)))
}

/// Die Liste, die gerade gilt: eine neuere heruntergeladene, sonst die eingebaute.
/// Mit Adminrechten immer die eingebaute: In die Ablage kann jedes Programm des Benutzers schreiben.
pub fn with_active<R>(cx: &Context, use_list: impl FnOnce(&List) -> R) -> R {
    if !context::is_elevated()
        && let Some(text) = super::store::installed_text(cx)
    {
        let list = parse_list(&text);
        if list.version > built_in().version {
            return use_list(&list);
        }
    }
    use_list(built_in())
}

/// Ein Registry-Schlüssel "HKCU\…" aus einem Detect-Wert. `None`, wenn es ein Pfad ist.
fn registry_key(value: &str) -> Option<(&str, &str)> {
    let (root, rest) = value.split_once('\\')?;
    let upper = root.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "HKCU"
            | "HKEY_CURRENT_USER"
            | "HKLM"
            | "HKEY_LOCAL_MACHINE"
            | "HKCR"
            | "HKEY_CLASSES_ROOT"
            | "HKU"
            | "HKEY_USERS"
    )
    .then_some((root, rest))
}

/// Ob ein Detect-Wert zutrifft. Registry nur unter Windows, und HKLM\Software auch unter WOW6432Node.
fn detect_value(cx: &Context, value: &str) -> bool {
    let Some((root, rest)) = registry_key(value) else {
        return exists(cx, value);
    };
    let rest = rest.trim_end_matches('\\');
    if reg_exists(root, rest) {
        return true;
    }
    let is_software = rest.len() > 9 && rest[..9].eq_ignore_ascii_case("Software\\");
    root.eq_ignore_ascii_case("HKLM")
        && is_software
        && reg_exists(root, &format!("Software\\WOW6432Node\\{}", &rest[9..]))
}

/// Gilt der Eintrag für diesen Rechner? Ohne Detect-Zeile gilt er immer, sonst reicht ein Treffer.
fn applies(cx: &Context, entry: &Entry) -> bool {
    if entry.detect.is_empty() && entry.detect_file.is_empty() {
        return true;
    }
    entry.detect.iter().any(|v| detect_value(cx, v)) || entry.detect_file.iter().any(|v| exists(cx, v))
}

/// Liegt ein Ordner unter dem anderen oder ist er gleich? Dann zählt sein Inhalt nur einmal. Groß und Klein egal.
fn overlaps(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| format!("{}/", p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase());
    let (a, b) = (norm(a), norm(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// Alle Funde eines Eintrags, je Klasse einer. Die Größen werden hier gemessen.
fn plan(cx: &Context, rules: &Rules, entry: &Entry) -> Vec<Finding> {
    let over = rules.overrides.get(&entry.name);
    let reviewed = over.and_then(|o| o.reviewed.as_deref()).is_some_and(|stamp| stamp == fingerprint(entry));
    let excluded: Vec<PathBuf> =
        entry.excludes.iter().filter_map(|v| v.split('|').nth(1)).flat_map(|folder| expand(cx, folder)).collect();

    // Alle Klassen des Eintrags, auch der Teile, die es hier nicht gibt. So bleibt die Kennung immer dieselbe.
    let mut all_classes = BTreeSet::new();
    let mut groups: BTreeMap<usize, Vec<FileSet>> = BTreeMap::new();
    for key in entry.keys.iter().filter(|key| key.file && !of_a_browser(entry, key)) {
        let (deep, whole) = depth(&key.value);
        for (path, pattern) in file_parts(&key.value) {
            let text = format!("{path}|{pattern}").to_lowercase().replace('\\', "/");
            let nr = classify(&rules.classes, &text).map_or(0, |c| c.nr);
            all_classes.insert(nr);
            for target in expand(cx, path) {
                let mut set = if target.is_dir() {
                    let everything = pattern == "*" || pattern == "*.*";
                    FileSet {
                        only: if everything { Vec::new() } else { vec![pattern.to_owned()] },
                        deep,
                        whole,
                        ..FileSet::all(target, Way::Bin)
                    }
                } else if target.is_file() {
                    let Some(name) = target.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
                    if !glob(&pattern.to_lowercase(), &name.to_lowercase()) {
                        continue;
                    }
                    let Some(folder) = target.parent().map(Path::to_path_buf) else { continue };
                    FileSet::file(folder, &name, Way::Bin)
                } else {
                    continue;
                };
                if places::temp_root(&set.folder) {
                    set.older_than_days = Some(TEMP_DAYS);
                }
                if !excluded.iter().any(|e| overlaps(&set.folder, e)) {
                    add(groups.entry(nr).or_default(), set);
                }
            }
        }
    }

    let title = entry.name.trim_end_matches(" *").trim().to_owned();
    let multi = all_classes.len() > 1;
    groups
        .into_iter()
        .filter_map(|(nr, mut sets)| {
            let class = nr.checked_sub(1).and_then(|i| rules.classes.get(i));
            let permanent = reviewed && class.is_some_and(|c| c.permanent);
            let way = if permanent { Way::ForGood } else { Way::Bin };
            for set in &mut sets {
                set.way = way;
            }
            let fill =
                |text: &Text| Text { de: text.de.replace("{app}", &title), en: text.en.replace("{app}", &title) };
            let (what, after) = match over {
                Some(o) => (
                    o.what.clone().unwrap_or_else(|| class.map_or_else(unclassified_what, |c| fill(&c.what))),
                    o.after.clone().unwrap_or_else(|| class.map_or_else(unclassified_after, |c| fill(&c.after))),
                ),
                None => (
                    class.map_or_else(unclassified_what, |c| fill(&c.what)),
                    class.map_or_else(unclassified_after, |c| fill(&c.after)),
                ),
            };
            let risk = over.and_then(|o| o.risk).or(class.map(|c| c.risk)).unwrap_or(Risk::Touchy);
            let area = class.map_or(Area::Programs, |c| c.area);
            let id = if multi { format!("winapp2:{}#{nr}", entry.name) } else { format!("winapp2:{}", entry.name) };
            let mut finding = Finding::of_files(cx, &id, area, risk, Text::same(&title), what, after, sets)?;
            finding.source = Some(format!("Winapp2: {}", entry.name));
            Some(if reviewed { finding } else { finding.unreviewed() })
        })
        .collect()
}

/// Mehrere Muster für denselben Ordner werden ein Satz: ein Durchgang, und keine Datei zählt doppelt.
fn add(sets: &mut Vec<FileSet>, set: FileSet) {
    let twin = sets.iter_mut().find(|old| {
        (&old.folder, old.deep, old.whole, old.older_than_days)
            == (&set.folder, set.deep, set.whole, set.older_than_days)
    });
    match twin {
        Some(old) if old.only.is_empty() || set.only.is_empty() => old.only.clear(),
        Some(old) => old.only.extend(set.only),
        None => sets.push(set),
    }
}

fn unclassified_what() -> Text {
    t("Nicht eingestuft, siehe Angaben zum Programm", "Not classified, see the program's details")
}

fn unclassified_after() -> Text {
    t("Unklar, was danach fehlt. Nicht angehakt.", "Unclear what will be missing afterwards. Not ticked.")
}

/// Der Fund aller passenden Einträge. Jeder Fund geht sofort an `found`, sobald er fertig ist.
pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    if !cfg!(windows) {
        // Die Pfade sind Windows-Pfade. Unter Linux gibt es hier nichts zu finden.
        return;
    }
    let rules = embedded_rules();
    with_active(cx, |list| {
        let hits = matching_entries(cx, rules, list);
        par_map(&hits, |entry| {
            for finding in plan(cx, rules, entry) {
                found(finding);
            }
            Some(())
        });
    });
}

/// Die Namen der Einträge, die zu diesem Rechner passen. Für die Anzeige "N von M Regeln passen".
pub fn matching(cx: &Context) -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let rules = embedded_rules();
    with_active(cx, |list| matching_entries(cx, rules, list).iter().map(|e| e.name.clone()).collect())
}

/// The fingerprints of the entries these IDs come from, without those of other sources. The same ID can mean something
/// else in a newer list, and the helper with administrator rights only has the one in the program: both sides compare.
pub fn stamps(cx: &Context, ids: &[String]) -> BTreeMap<String, String> {
    let ours: Vec<_> = ids.iter().filter_map(|id| Some((id, id.strip_prefix("winapp2:")?))).collect();
    if ours.is_empty() {
        return BTreeMap::new();
    }
    with_active(cx, |list| {
        let entries: HashMap<&str, &Entry> = list.entries.iter().map(|entry| (entry.name.as_str(), entry)).collect();
        let stamp = |rest: &str| {
            // Behind the name comes "#" and the class. A name may have a "#" too, so the longest one counts.
            let mut ends = std::iter::once(rest.len()).chain(rest.rmatch_indices('#').map(|(at, _)| at));
            ends.find_map(|end| entries.get(&rest[..end])).map(|entry| fingerprint(entry))
        };
        ours.iter().filter_map(|(id, rest)| Some(((*id).clone(), stamp(rest)?))).collect()
    })
}

/// Erkennen zuerst: nur Einträge, die passen und nicht übersprungen werden.
fn matching_entries<'a>(cx: &Context, rules: &Rules, list: &'a List) -> Vec<&'a Entry> {
    par_map(&list.entries, |entry| {
        let ours = rules.skip.contains(&entry.name)
            || crate::browsers::answers_for(&entry.name) && entry.keys.iter().all(|key| of_a_browser(entry, key));
        (!ours && applies(cx, entry)).then_some(entry)
    })
}

/// Does the browser module answer for this place?
fn of_a_browser(entry: &Entry, key: &Key) -> bool {
    crate::browsers::takes(&entry.name, key.value.split('|').next().unwrap_or_default())
}

#[cfg(windows)]
fn reg_exists(root: &str, sub: &str) -> bool {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_READ, RegCloseKey,
        RegOpenKeyExW,
    };
    use windows::core::PCWSTR;
    let hive = match root.to_ascii_uppercase().as_str() {
        "HKCU" | "HKEY_CURRENT_USER" => HKEY_CURRENT_USER,
        "HKLM" | "HKEY_LOCAL_MACHINE" => HKEY_LOCAL_MACHINE,
        "HKCR" | "HKEY_CLASSES_ROOT" => HKEY_CLASSES_ROOT,
        _ => HKEY_USERS,
    };
    let wide: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    // SAFETY: Nur lesend öffnen (KEY_READ). Der Name ist nullterminiert und lebt bis zum Aufruf.
    let status = unsafe { RegOpenKeyExW(hive, PCWSTR(wide.as_ptr()), None, KEY_READ, &mut key) };
    if status.is_ok() {
        // SAFETY: Der Schlüssel kommt aus dem erfolgreichen Öffnen oben und wird hier nur einmal geschlossen.
        unsafe {
            let _ = RegCloseKey(key);
        }
        true
    } else {
        false
    }
}

#[cfg(not(windows))]
fn reg_exists(_root: &str, _sub: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Das Ergebnis von tools/check_rules.py (über alle Einträge und Teile) als SHA-256. Ändert sich die Liste,
    /// ändert sich dieser Wert. Dann neu erzeugen und hier eintragen, nicht nur den Test anpassen.
    const PYTHON_DIGEST: &str = "315745514d9ae6819f0f303f6d8ed9ca99bdf3a1df09972317f466db44f53b58";

    #[test]
    fn the_built_in_list_has_all_entries() {
        let list = built_in();
        assert_eq!(list.entries.len(), 4068);
        assert_eq!(list.version, 261_121);
        assert_eq!(embedded_rules().classes.len(), 102);
    }

    #[test]
    fn the_classification_matches_the_python_checker_on_every_part() {
        let rules = embedded_rules();
        let mut hasher = Sha256::new();
        for entry in &built_in().entries {
            let mut lines = Vec::new();
            for key in &entry.keys {
                let (art, parts) =
                    if key.file { ("FileKey", file_parts(&key.value)) } else { ("RegKey", reg_parts(&key.value)) };
                for (path, pattern) in parts {
                    let text = format!("{path}|{pattern}").to_lowercase().replace('\\', "/");
                    let nr = classify(&rules.classes, &text).map_or(0, |c| c.nr);
                    lines.push(format!("{}\t{art}{}\t{path}|{pattern}\t{nr}", entry.name, key.nr));
                }
            }
            for line in lines {
                hasher.update(line.as_bytes());
                hasher.update(b"\n");
            }
        }
        let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(digest, PYTHON_DIGEST);
    }

    #[test]
    fn every_review_stamp_still_matches_its_entry() {
        let rules = embedded_rules();
        let mut last: HashMap<&str, &Entry> = HashMap::new();
        for entry in &built_in().entries {
            last.insert(&entry.name, entry);
        }
        let stamped: Vec<_> =
            rules.overrides.iter().filter_map(|(name, o)| o.reviewed.as_ref().map(|s| (name, s))).collect();
        assert!(stamped.len() > 2000, "zu wenige Fingerabdrücke: {}", stamped.len());
        let wrong: Vec<_> = stamped
            .iter()
            .filter(|(name, stamp)| last.get(name.as_str()).is_none_or(|e| fingerprint(e) != **stamp))
            .map(|(name, _)| name.as_str())
            .collect();
        assert!(wrong.is_empty(), "Fingerabdruck passt nicht mehr: {wrong:?}");
    }

    #[test]
    fn a_file_part_without_pattern_means_everything() {
        assert_eq!(file_parts("%AppData%\\x|*.log|RECURSE"), vec![("%AppData%\\x", "*.log")]);
        assert_eq!(file_parts("%AppData%\\x"), vec![("%AppData%\\x", "*")]);
        assert_eq!(file_parts("p|a;b"), vec![("p", "a"), ("p", "b")]);
        assert_eq!(
            [depth("p|a"), depth("p|a|RECURSE"), depth("p|a|REMOVESELF")],
            [(false, false), (true, false), (true, true)]
        );
    }

    #[test]
    fn a_registry_part_without_names_is_the_key_itself() {
        assert_eq!(reg_parts("HKCU\\Software\\X"), vec![("HKCU\\Software\\X", "")]);
        assert_eq!(reg_parts("HKCU\\Software\\X|a;b"), vec![("HKCU\\Software\\X", "a"), ("HKCU\\Software\\X", "b")]);
    }

    /// Liest nur und zählt. Läuft mit `--ignored --nocapture` und `--release`, nie im normalen Prüflauf.
    /// Jede Zeit ist das Minimum aus mehreren Läufen, damit fremde Last auf dem Rechner sie nicht verfälscht.
    #[test]
    #[ignore = "misst auf dem Rechner, nicht im Prüflauf"]
    fn measure_on_this_machine() {
        use std::time::{Duration, Instant};
        fn best(runs: u32, mut f: impl FnMut()) -> Duration {
            (0..runs)
                .map(|_| {
                    let start = Instant::now();
                    f();
                    start.elapsed()
                })
                .min()
                .unwrap_or_default()
        }
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let parse = best(5, || {
            let _ = parse_list(INI);
        });
        let rules_parse = best(5, || {
            let _ = toml::from_str::<OverrideFile>(OVERRIDES);
            let _ = toml::from_str::<ClassFile>(CLASSES);
        });
        let cx = Context::new();
        let cold = matching(&cx).len();
        let detect = best(5, || {
            let _ = matching(&cx);
        });
        let sizes = std::sync::Mutex::new((0usize, 0u64));
        let start = Instant::now();
        find(&cx, &|finding| {
            let mut t = sizes.lock().unwrap_or_else(|e| e.into_inner());
            t.0 += 1;
            t.1 += finding.bytes;
        });
        let sized = start.elapsed();
        let (findings, bytes) = *sizes.lock().unwrap_or_else(|e| e.into_inner());
        eprintln!("MESSUNG findings={findings} bytes={bytes} find_once_ms={:.1}", ms(sized));
        eprintln!("MESSUNG entries={} matching={cold}", built_in().entries.len());
        eprintln!(
            "MESSUNG parse_ini_ms={:.1} parse_rules_toml_ms={:.1} detect_min_ms={:.1}",
            ms(parse),
            ms(rules_parse),
            ms(detect)
        );
    }

    #[test]
    fn overlapping_folders_count_as_one() {
        assert!(overlaps(Path::new("C:/a/b"), Path::new("C:/A")));
        assert!(!overlaps(Path::new("C:/a/bc"), Path::new("C:/a/b")));
    }

    #[test]
    fn detect_values_split_registry_from_paths() {
        assert_eq!(registry_key("HKCU\\Software\\X"), Some(("HKCU", "Software\\X")));
        assert_eq!(registry_key("%AppData%\\x"), None);
    }
}
