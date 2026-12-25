//! Eigene Regeln aus `rules/own`, geprüft und in das Programm eingebaut. Sie löschen endgültig.
//! Was hier nicht gilt, steht unten bei `build`: Regeln mit `command` werden noch nicht angeboten.

use super::paths::expand;
use super::{area, pair, par_map, risk};
use crate::context::Context;
use crate::finding::{FileSet, Finding, Way};
use crate::text::Text;
use serde::Deserialize;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

const FILES: &[&str] = &[
    include_str!("../../../../rules/own/dev-container-cloud-git.toml"),
    include_str!("../../../../rules/own/dev-jvm-dotnet-spiele-editoren.toml"),
    include_str!("../../../../rules/own/dev-native-paketverwaltungen.toml"),
    include_str!("../../../../rules/own/dev-web-python-ki.toml"),
    include_str!("../../../../rules/own/linux-apps.toml"),
    include_str!("../../../../rules/own/linux-system.toml"),
    include_str!("../../../../rules/own/windows-apps.toml"),
    include_str!("../../../../rules/own/windows-system.toml"),
];

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    rule: Vec<Rule>,
}

#[derive(Deserialize)]
pub(super) struct Rule {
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
    /// "VARIABLE/Rest": ist die Variable gesetzt, kommt der Rest dahinter dazu
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    only: Vec<String>,
    #[serde(default)]
    keep: Vec<String>,
    #[serde(default)]
    min_age_days: u32,
    #[serde(default)]
    busy: Vec<String>,
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    admin: bool,
    #[serde(default)]
    source: String,
}

/// Alle Regeln aus den eingebauten Dateien. Einmal je Programmlauf gelesen, danach nur noch aus dem Speicher.
fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        FILES.iter().filter_map(|text| toml::from_str::<File>(text).ok()).flat_map(|file| file.rule).collect()
    })
}

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    par_map(rules(), |rule| build(cx, rule).map(found));
}

/// Die Orte dieser Regel auf diesem System. Leer heißt: nichts zu tun oder nicht passend.
fn places(cx: &Context, rule: &Rule) -> Vec<PathBuf> {
    let own_places = if cfg!(windows) { &rule.windows } else { &rule.linux };
    let mut out: Vec<PathBuf> = own_places.iter().flat_map(|raw| expand(cx, raw)).collect();
    for raw in &rule.env {
        let Some((name, rest)) = raw.split_once('/') else { continue };
        if let Some(value) = cx.var(name) {
            out.extend(expand(cx, &format!("{value}/{rest}")));
        }
    }
    out
}

/// Baut den Fund einer Regel. Gibt `None` zurück, wenn es nichts zu finden gibt oder die Regel nicht sicher ist.
fn build(cx: &Context, rule: &Rule) -> Option<Finding> {
    // Eigene Befehle der Werkzeuge gehen über `Plan::Command`. Bis der Bereich regeln das baut, werden sie nicht
    // angeboten statt ihre Dateien zu löschen.
    if !rule.command.is_empty() {
        return None;
    }
    let (area, risk) = (area(&rule.area)?, risk(&rule.risk)?);
    let (what, after) = (pair(&rule.what)?, pair(&rule.after)?);
    let older_than_days = (rule.min_age_days > 0).then_some(rule.min_age_days);
    let sets = places(cx, rule)
        .into_iter()
        .filter_map(|place| {
            // Eine einzelne Datei: ihr Ordner mit ihrem Namen als Muster, sonst kommt der Ordner daneben mit.
            if fs::metadata(&place).is_ok_and(|m| m.is_file()) {
                let name = place.file_name()?.to_string_lossy().into_owned();
                let file = FileSet::file(place.parent()?.to_path_buf(), &name, Way::ForGood);
                return Some(FileSet { older_than_days, ..file });
            }
            Some(FileSet {
                only: rule.only.clone(),
                keep: rule.keep.clone(),
                // Ein Muster gilt nur für den genannten Ordner, nicht für alles darunter.
                deep: rule.only.is_empty(),
                older_than_days,
                ..FileSet::all(place, Way::ForGood)
            })
        })
        .collect();
    let title = Text::same(&rule.title);
    let mut finding = Finding::of_files(cx, &format!("own:{}", rule.id), area, risk, title, what, after, sets)?;
    finding.busy = rule.busy.clone();
    finding.admin |= rule.admin;
    finding.source = Some(rule.source.clone()).filter(|source| !source.is_empty());
    Some(finding)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_rule_has_a_known_area_and_risk_and_two_texts() {
        let all = rules();
        assert!(all.len() > 100, "die eingebauten Regeln fehlen: {}", all.len());
        for rule in all {
            assert!(area(&rule.area).is_some(), "{}: area", rule.id);
            assert!(risk(&rule.risk).is_some(), "{}: risk", rule.id);
            assert!(pair(&rule.what).is_some() && pair(&rule.after).is_some(), "{}: texts", rule.id);
        }
    }
}
