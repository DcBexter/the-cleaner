//! Generische Regeln aus `rules/generic.toml`: Zwischenspeicher am Aufbau erkannt statt am Programmnamen.
//! Ein Ordner gilt nur, wenn sein Nachweis (`proof`) daneben liegt. So fängt es auch Programme ohne eigene Regel.

use super::paths::{self, expand, measure};
use super::{pair, par_map};
use crate::context::Context;
use crate::finding::{Area, Finding, Part, Plan, Risk, Way};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

const FILE: &str = include_str!("../../../../rules/generic.toml");

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    generic: Vec<Rule>,
}

#[derive(Deserialize)]
struct Rule {
    id: String,
    title: String,
    area: String,
    risk: String,
    what: Vec<String>,
    after: Vec<String>,
    #[serde(default)]
    windows: Vec<String>,
    #[serde(default)]
    linux: Vec<String>,
    /// Dateien oder Ordner, die neben dem gefundenen Ordner liegen müssen ("../Update.exe" geht eine Ebene hoch)
    #[serde(default)]
    proof: Vec<String>,
    /// Unterordner, die weg kommen ("Default/Cache"). Fehlt die Liste, ist es der gefundene Ordner selbst.
    #[serde(default)]
    folders: Vec<String>,
    /// Dateien im gefundenen Ordner statt des Ordners selbst
    #[serde(default)]
    only: Vec<String>,
    /// Der neueste Ordner einer Reihe (Squirrel-Reste) bleibt
    #[serde(default)]
    keep_newest: bool,
    /// Ordnernamen (oder Pfadenden wie "Google/Chrome"), die nie gemeldet werden
    #[serde(default, rename = "not")]
    not: Vec<String>,
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| toml::from_str::<File>(FILE).map(|f| f.generic).unwrap_or_default())
}

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    for rule in rules() {
        let mut candidates = candidates(cx, rule);
        if rule.keep_newest {
            drop_newest_per_parent(&mut candidates);
        }
        par_map(&candidates, |folder| build(cx, rule, folder).map(found));
    }
}

/// Die Ordner, auf die eine Regel passt: die Muster der Plattform, nur echte Ordner.
fn candidates(cx: &Context, rule: &Rule) -> Vec<PathBuf> {
    let patterns = if cfg!(windows) { &rule.windows } else { &rule.linux };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for pattern in patterns {
        for folder in expand(cx, pattern) {
            if folder.is_dir() && seen.insert(folder.clone()) {
                out.push(folder);
            }
        }
    }
    out
}

/// Von jeder Reihe (gleicher Elternordner) den neuesten Ordner aus der Liste nehmen.
fn drop_newest_per_parent(candidates: &mut Vec<PathBuf>) {
    let mut newest: HashMap<PathBuf, (SystemTime, PathBuf)> = HashMap::new();
    for folder in candidates.iter() {
        let Some(parent) = folder.parent() else { continue };
        let modified = fs::metadata(folder).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        let entry = newest.entry(parent.to_path_buf()).or_insert((modified, folder.clone()));
        if modified > entry.0 {
            *entry = (modified, folder.clone());
        }
    }
    let skip: Vec<PathBuf> = newest.into_values().map(|(_, folder)| folder).collect();
    candidates.retain(|folder| !skip.contains(folder));
}

fn is_present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink())
}

/// Der Name, den der Text an `{app}` bekommt. Bei WebView2 und Qt ist es der Ordner darüber.
fn app_name(folder: &Path) -> String {
    let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match name.as_str() {
        "EBWebView" | "QtWebEngine" => {
            folder.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or(name)
        }
        _ => name,
    }
}

/// Ist der Ordner ausgeschlossen? Gilt für den Namen oder für das Pfadende.
fn excluded(rule: &Rule, folder: &Path) -> bool {
    let name = folder.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let full = folder.to_string_lossy().replace('\\', "/").to_lowercase();
    rule.not.iter().any(|not| {
        let not = not.replace('\\', "/").to_lowercase();
        not == name || full.ends_with(&format!("/{not}"))
    })
}

fn build(cx: &Context, rule: &Rule, folder: &Path) -> Option<Finding> {
    if excluded(rule, folder) || !rule.proof.iter().all(|p| is_present(&folder.join(p))) {
        return None;
    }
    let (area, risk) = (area(&rule.area)?, risk(&rule.risk)?);
    let app = app_name(folder);
    let fill = |values: &[String]| {
        let filled: Vec<String> = values.iter().map(|v| v.replace("{app}", &app)).collect();
        pair(&filled)
    };
    let (what, after) = (fill(&rule.what)?, fill(&rule.after)?);
    let title = rule.title.replace("{app}", &app);

    let mut sets = Vec::new();
    if rule.folders.is_empty() {
        if rule.only.is_empty() {
            sets.push(paths::set(folder.to_path_buf(), None, None, Way::ForGood));
        } else {
            sets.extend(
                rule.only.iter().map(|p| paths::set(folder.to_path_buf(), Some(p.clone()), None, Way::ForGood)),
            );
        }
    } else {
        for sub_path in &rule.folders {
            // "Service Worker/CacheStorage": im Ordner "Service Worker" den Eintrag "CacheStorage" wegnehmen
            let (parent, name) = match sub_path.rsplit_once('/') {
                Some((parent, name)) => (folder.join(parent), name),
                None => (folder.to_path_buf(), sub_path.as_str()),
            };
            if is_present(&parent.join(name)) {
                sets.push(paths::set(parent, Some(name.to_owned()), None, Way::ForGood));
            }
        }
    }

    let (mut bytes, mut count) = (0u64, 0u64);
    let mut parts = Vec::new();
    let mut kept = Vec::new();
    for set in sets.into_iter().filter_map(paths::guarded) {
        let (set_bytes, set_count) = measure(cx, &set);
        if set_bytes == 0 && set_count == 0 {
            continue;
        }
        bytes += set_bytes;
        count += set_count;
        parts.push(Part { name: set.folder.display().to_string(), bytes: set_bytes });
        kept.push(set);
    }
    if kept.is_empty() {
        return None;
    }
    let id = format!("generic:{}:{}", rule.id, app);
    let admin = kept.iter().any(|set| paths::needs_admin(&set.folder));
    let mut finding =
        Finding::new(&id, area, risk, &title, what, after, Plan::Files(kept)).measured(bytes, count, parts);
    finding.admin = admin;
    Some(finding)
}

fn area(text: &str) -> Option<Area> {
    Some(match text {
        "programs" => Area::Programs,
        "system" => Area::System,
        "developer" => Area::Developer,
        "traces" => Area::Traces,
        _ => return None,
    })
}

fn risk(text: &str) -> Option<Risk> {
    Some(match text {
        "safe" => Risk::Safe,
        "costs" => Risk::Costs,
        "touchy" => Risk::Touchy,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_generic_rules_parse() {
        let all = rules();
        assert!(all.len() >= 10, "generic.toml liest nur {} Regeln", all.len());
        assert!(all.iter().all(|r| !r.what.is_empty() && !r.after.is_empty()));
    }

    #[test]
    fn app_name_takes_the_folder_above_webview_and_qt() {
        assert_eq!(app_name(Path::new("C:/Users/x/AppData/Local/Foo/EBWebView")), "Foo");
        assert_eq!(app_name(Path::new("C:/Users/x/AppData/Local/Bar/Cache")), "Cache");
    }
}
