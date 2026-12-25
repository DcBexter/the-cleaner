//! Orte aus Regeln: Variablen einsetzen, Platzhalter-Ordner auflösen, Größe messen. Alles nur lesend.
//! Gelesen wird über `Context`, damit jeder Ordner höchstens einmal angefasst wird.

use crate::context::Context;
use crate::finding::{FileSet, Way};
use rust_bausteine::files;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

/// `*` steht für beliebig viele Zeichen, auch keine. Unter Windows zählt Groß und Klein nicht.
pub fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    // Anfang und Ende dürfen sich nicht überlappen, sonst passt "a*a" nicht auf "a".
    if text.len() < first.len() + last.len() || !text.starts_with(first) || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    // Die Mitte wird von links nach dem ersten Treffer gesucht. Das reicht für Muster nur mit "*".
    for middle in &parts[1..parts.len() - 1] {
        match rest.find(middle) {
            Some(at) => rest = &rest[at + middle.len()..],
            None => return false,
        }
    }
    true
}

/// Passt ein Muster auf einen Namen, so wie die Platte ihn schreibt.
fn name_matches(pattern: &str, name: &str) -> bool {
    if cfg!(windows) { glob(&pattern.to_lowercase(), &name.to_lowercase()) } else { glob(pattern, name) }
}

/// Setzt die Variablen ein. Unter Windows %NAME%, unter Linux ~ und $NAME (mit XDG-Standard).
/// Fehlt eine Variable, gibt es für diesen Pfad keinen Ort.
pub fn resolve(cx: &Context, raw: &str) -> Option<String> {
    if cfg!(windows) {
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(start) = rest.find('%') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let end = after.find('%')?;
            out.push_str(&cx.var(&after[..end])?);
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Some(out)
    } else {
        let home = || cx.var("HOME");
        if let Some(tail) = raw.strip_prefix('~') {
            return Some(home()? + tail);
        }
        let Some(tail) = raw.strip_prefix('$') else { return Some(raw.to_owned()) };
        let (name, after) = tail.split_once('/').unwrap_or((tail, ""));
        // Ohne XDG-Variable gilt der Standard aus der Spezifikation.
        let fallback = match name {
            "XDG_CACHE_HOME" => "/.cache",
            "XDG_CONFIG_HOME" => "/.config",
            "XDG_DATA_HOME" => "/.local/share",
            "XDG_STATE_HOME" => "/.local/state",
            _ => return None,
        };
        let base = cx.var(name).or_else(|| home().map(|h| h + fallback))?;
        Some(if after.is_empty() { base } else { format!("{base}/{after}") })
    }
}

/// Die Kinder eines Ordners, deren Name passt. Ordner nur, wenn `files_too` nicht gesetzt ist.
fn children(cx: &Context, folder: &Path, pattern: &str, files_too: bool) -> Vec<PathBuf> {
    cx.listing(folder)
        .iter()
        .filter(|e| (e.is_dir || files_too) && name_matches(pattern, &e.name.to_string_lossy()))
        .map(|e| folder.join(&e.name))
        .collect()
}

/// Ein Ordner und alle Unterordner darunter, höchstens sechs Ebenen tief (für `**`).
fn descend(cx: &Context, folder: PathBuf, depth: u32) -> Vec<PathBuf> {
    let mut out = vec![folder.clone()];
    if depth < 6 {
        for sub in children(cx, &folder, "*", false) {
            out.extend(descend(cx, sub, depth + 1));
        }
    }
    out
}

/// Alle Orte, die es gerade gibt, zu einem Regelpfad. `*` passt auf Namen, `**` auf beliebig viele Ordner.
/// Verknüpfungen werden nicht betreten und nicht als Ort gemeldet: sweep lehnt sie ohnehin ab.
pub fn expand(cx: &Context, raw: &str) -> Vec<PathBuf> {
    expand_up_to(cx, raw, usize::MAX)
}

/// Gibt es mindestens einen Ort? Hört beim ersten auf, das spart bei Erkennung tausender Einträge viel Arbeit.
pub fn exists(cx: &Context, raw: &str) -> bool {
    !expand_up_to(cx, raw, 1).is_empty()
}

fn expand_up_to(cx: &Context, raw: &str, limit: usize) -> Vec<PathBuf> {
    let Some(path) = resolve(cx, raw) else { return Vec::new() };
    let (start, segments) = split_start(&path);
    let mut out = Vec::new();
    walk(cx, start, &segments, limit, &mut out);
    out
}

/// Anfang eines Pfads: "/" unter Linux, "C:\" als Laufwerk, sonst relativ. Dann die übrigen Teile.
fn split_start(path: &str) -> (PathBuf, Vec<&str>) {
    let mut parts: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if path.starts_with('/') {
        return (PathBuf::from("/"), parts);
    }
    if let Some(first) = parts.first().filter(|s| s.ends_with(':')) {
        let start = PathBuf::from(format!("{first}\\"));
        parts.remove(0);
        return (start, parts);
    }
    (PathBuf::new(), parts)
}

/// Geht die Teile entlang und sammelt bis `limit` vorhandene Orte.
fn walk(cx: &Context, base: PathBuf, segments: &[&str], limit: usize, out: &mut Vec<PathBuf>) {
    if out.len() >= limit {
        return;
    }
    let Some((segment, tail)) = segments.split_first() else {
        if fs::symlink_metadata(&base).is_ok_and(|m| !m.file_type().is_symlink()) {
            out.push(base);
        }
        return;
    };
    if *segment == "**" {
        for dir in descend(cx, base, 0) {
            walk(cx, dir, tail, limit, out);
            if out.len() >= limit {
                return;
            }
        }
    } else if segment.contains('*') {
        // Der letzte Teil darf auch Dateien treffen, die Teile davor nur Ordner
        for child in children(cx, &base, segment, tail.is_empty()) {
            walk(cx, child, tail, limit, out);
            if out.len() >= limit {
                return;
            }
        }
    } else {
        walk(cx, base.join(segment), tail, limit, out);
    }
}

/// Die Einträge, die ein Satz wegnimmt, so wie `sweep` sie auswählt: oberste Ebene, Muster, Alter.
/// Zählt Dateien und den Inhalt von Ordnern. Gibt (Bytes, Anzahl) zurück.
pub fn measure(cx: &Context, set: &FileSet) -> (u64, u64) {
    let stop = AtomicBool::new(false);
    let cutoff = set.older_than_days.map(|days| SystemTime::now() - Duration::from_secs(u64::from(days) * 86_400));
    let (mut bytes, mut count) = (0u64, 0u64);
    for entry in cx.listing(&set.folder).iter() {
        let name = entry.name.to_string_lossy();
        if set.pattern.as_deref().is_some_and(|p| !name_matches(p, &name)) {
            continue;
        }
        let path = set.folder.join(&entry.name);
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        if let Some(cutoff) = cutoff
            && meta.modified().is_ok_and(|m| m > cutoff)
        {
            continue;
        }
        if entry.is_dir {
            let sum = files::measure(&path, &stop);
            bytes += sum.bytes;
            count += sum.files;
        } else {
            bytes += meta.len();
            count += 1;
        }
    }
    (bytes, count)
}

/// Temp-Ordner werden nur mit Abstand angefasst: was in den letzten Tagen geschrieben wurde, bleibt.
/// Ein Programm hält dort noch Dateien offen, und andere Sitzungen legen dort ihre Arbeit ab.
const TEMP_DAYS: u32 = 7;

/// Ordner, die nie als Ganzes geleert werden, und die Temp-Ordner. Einmal je Programmlauf bestimmt.
struct Places {
    /// Profil, Anwendungsdaten, Programme, Windows, Laufwerke: nur der Ordner selbst ist geschützt
    whole: Vec<String>,
    /// Benutzerbibliotheken (Dokumente, Bilder …): der Ordner und alles darunter ist geschützt
    libraries: Vec<String>,
    /// Temp-Ordner, bei denen nur ältere Einträge gehen
    temp: Vec<String>,
    windir: Option<String>,
    /// Das Profil des Benutzers. Alles darunter braucht keine Adminrechte.
    profile: Option<String>,
}

fn places() -> &'static Places {
    static PLACES: OnceLock<Places> = OnceLock::new();
    PLACES.get_or_init(|| {
        let cx = Context::new();
        let var = |name: &str| cx.var(name).map(|v| norm(Path::new(&v)));
        // Das Profil: unter Windows USERPROFILE, unter Linux HOME
        let profile = var("USERPROFILE").or_else(|| var("HOME"));
        let whole: Vec<String> = [
            "USERPROFILE",
            "HOME",
            "APPDATA",
            "LOCALAPPDATA",
            "PROGRAMDATA",
            "PROGRAMFILES",
            "PROGRAMFILES(X86)",
            "PUBLIC",
            "SYSTEMROOT",
            "WINDIR",
            "SYSTEMDRIVE",
        ]
        .iter()
        .filter_map(|name| var(name))
        .collect();
        // Auch die deutschen Namen der Bibliotheken, falls das Profil sie so hat
        let libraries: Vec<String> = profile
            .iter()
            .flat_map(|profile| {
                [
                    "Documents",
                    "Desktop",
                    "Pictures",
                    "Music",
                    "Videos",
                    "Downloads",
                    "OneDrive",
                    "Dokumente",
                    "Bilder",
                    "Musik",
                ]
                .map(|library| format!("{profile}/{}", library.to_lowercase()))
            })
            .collect();
        let windir = var("WINDIR");
        let temp: Vec<String> = ["TEMP", "TMP"]
            .iter()
            .filter_map(|name| var(name))
            .chain(var("LOCALAPPDATA").map(|l| format!("{l}/temp")))
            .chain(windir.as_ref().map(|w| format!("{w}/temp")))
            .collect();
        Places { whole, libraries, temp, windir, profile }
    })
}

/// Kleingeschrieben, mit `/` und ohne `/` am Ende. So vergleichen wir Ordner.
fn norm(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// Darf dieser Ordner als Ganzes weg? Nein für Laufwerke, Profil, Programme, Windows und Benutzerbibliotheken
/// samt allem darunter. Unter Windows liegt nur `Temp` offen, sonst nichts.
fn protected(folder: &Path) -> bool {
    if folder.parent().is_none() {
        return true;
    }
    let key = norm(folder);
    let places = places();
    if places.whole.contains(&key)
        || places.libraries.iter().any(|library| key == *library || key.starts_with(&format!("{library}/")))
    {
        return true;
    }
    if let Some(windir) = &places.windir {
        let inside = key.starts_with(&format!("{windir}/"));
        let temp = key == format!("{windir}/temp") || key.starts_with(&format!("{windir}/temp/"));
        return inside && !temp;
    }
    false
}

/// Braucht das Löschen dieses Ordners Adminrechte? Alles außerhalb des Benutzerprofils, und ohne bekanntes Profil alles.
/// Sweep meldet solche Funde dann als offen, statt sie ohne Rechte zu versuchen.
pub fn needs_admin(folder: &Path) -> bool {
    let key = norm(folder);
    match &places().profile {
        Some(profile) => !(key == *profile || key.starts_with(&format!("{profile}/"))),
        None => true,
    }
}

/// Ein Satz, den wir annehmen. Ganze geschützte Ordner fallen weg, Temp-Ordner bekommen Abstand.
/// Hier entscheidet sich, ob ein Fund überhaupt entstehen darf: alle Quellen gehen hier durch.
pub fn guarded(set: FileSet) -> Option<FileSet> {
    let key = norm(&set.folder);
    if protected(&set.folder) && set.pattern.as_deref().is_none_or(|p| p == "*") {
        return None;
    }
    let mut set = set;
    if places().temp.contains(&key) {
        set.older_than_days = Some(set.older_than_days.map_or(TEMP_DAYS, |days| days.max(TEMP_DAYS)));
    }
    Some(set)
}

/// Ein Satz für sweep: Ordner, Muster (`None` heißt alles), Alter, Ziel.
pub fn set(folder: PathBuf, pattern: Option<String>, older_than_days: Option<u32>, way: Way) -> FileSet {
    FileSet { folder, pattern, older_than_days, way }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_matches_any_run_and_never_overlaps_the_ends() {
        assert!(glob("*.log", "a.log"));
        assert!(glob("a*b", "ab"), "leer ist erlaubt");
        assert!(glob("a*b", "a-x-b"));
        assert!(!glob("a*a", "a"), "Anfang und Ende dürfen sich nicht teilen");
        assert!(!glob("*.log", "a.txt"));
        assert!(glob("*", "alles"));
        assert!(!glob("LastURL.da*", "lasturl.dat"), "glob selbst achtet auf Groß und Klein, name_matches nicht");
    }

    #[test]
    fn a_drive_root_is_never_a_target() {
        assert!(protected(Path::new(if cfg!(windows) { "C:\\" } else { "/" })));
    }

    #[test]
    fn a_whole_profile_root_is_refused_but_a_pattern_inside_it_is_not() {
        let cx = Context::new();
        let Some(profile) = cx.var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) else { return };
        let root = PathBuf::from(&profile);
        assert!(guarded(set(root.clone(), None, None, Way::Bin)).is_none());
        assert!(guarded(set(root.clone(), Some("*".into()), None, Way::Bin)).is_none());
        assert!(guarded(set(root.join("Documents"), None, None, Way::Bin)).is_none(), "Bibliothek");
        assert!(guarded(set(root.join("Documents").join("x"), None, None, Way::Bin)).is_none(), "unter Bibliothek");
        assert!(guarded(set(root, Some("ntuser.*".into()), None, Way::Bin)).is_some());
    }

    #[test]
    fn a_folder_inside_the_profile_needs_no_admin() {
        let cx = Context::new();
        let Some(profile) = cx.var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) else { return };
        assert!(!needs_admin(&PathBuf::from(&profile).join("x")));
        assert!(needs_admin(Path::new(if cfg!(windows) { "C:\\ProgramData\\x" } else { "/usr/x" })));
    }
}
