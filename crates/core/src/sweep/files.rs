//! Löscht Dateien über `rust_bausteine::files`. Die Regel wird beim Löschen neu geprüft, nicht nur bei der Suche.

use super::Outcome;
use crate::finding::FileSet;
use crate::journal;
use crate::text::t;
use rust_bausteine::files::{self, Entry, Place};
use std::sync::atomic::AtomicBool;

const DAY: i64 = 24 * 60 * 60;

/// Löscht, was alle Ordner der Regel hergeben. Was übrig bleibt, steht im Grund.
pub(super) fn clean(sets: &[FileSet], stop: &AtomicBool) -> Outcome {
    let now = journal::now();
    let (mut bytes, mut count, mut refused, mut left) = (0, 0, 0u64, 0u64);
    for set in sets {
        // Ein Ordner, den wir nicht öffnen dürfen, überspringen wir und machen mit dem nächsten weiter.
        let Ok(place) = Place::open(&set.folder) else {
            refused += 1;
            continue;
        };
        let way = match set.way {
            crate::finding::Way::Bin => files::Way::Bin,
            crate::finding::Way::ForGood => files::Way::ForGood,
        };
        let gone = files::remove(&place, &|entry: &Entry| accepts(set, entry, now), way, stop);
        bytes += gone.bytes;
        count += gone.files;
        left += gone.skipped.len() as u64;
    }
    let open = match (left, refused) {
        (0, 0) => None,
        (n, 0) => {
            Some(t(&format!("{n} Dateien ließen sich nicht löschen"), &format!("{n} files could not be deleted")))
        }
        _ => Some(t("Ein Ordner ließ sich nicht öffnen", "A folder could not be opened")),
    };
    Outcome { bytes, count, open }
}

/// Passt eine Datei zur Regel? Verknüpfungen nie, sie werden nicht verfolgt.
fn accepts(set: &FileSet, entry: &Entry, now: i64) -> bool {
    if entry.is_folder || entry.is_link {
        return false;
    }
    if let Some(pattern) = &set.pattern
        && !wildcard(pattern, &entry.name.to_string_lossy())
    {
        return false;
    }
    match set.older_than_days {
        Some(days) => entry.modified < now - i64::from(days) * DAY,
        None => true,
    }
}

/// `*` für beliebig viele Zeichen, `?` für eines. Groß und klein egal.
fn wildcard(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::wildcard;

    #[test]
    fn patterns_match_names() {
        assert!(wildcard("*.log", "Setup.LOG"));
        assert!(wildcard("cache?", "cache1"));
        assert!(wildcard("a*b*c", "axxbyyc"));
        assert!(!wildcard("*.log", "log.txt"));
        assert!(!wildcard("cache?", "cache"));
    }
}
