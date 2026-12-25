//! Orte aus Regeln: Variablen einsetzen, Platzhalter-Ordner auflösen. Alles nur lesend.
//! Gelesen wird über `Context`, damit jeder Ordner höchstens einmal angefasst wird.

use crate::context::Context;
use std::fs;
use std::path::{Path, PathBuf};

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
}
