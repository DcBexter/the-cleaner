//! Eigene Regeln aus `rules/own`, geprüft und in das Programm eingebaut. Sie löschen endgültig.
//! Was hier nicht gilt, steht unten bei `build`: Regeln mit `keep` oder `command` werden nicht angeboten.

use super::paths::{self, expand, measure};
use super::{pair, par_map};
use crate::context::Context;
use crate::finding::{Area, Finding, Part, Plan, Risk, Way};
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
    // Ausschlusslisten (`keep`) und fremde Befehle (`command`) gibt es in der Ausführung noch nicht: Solche
    // Regeln werden lieber nicht angeboten als falsch gelöscht.
    if !rule.keep.is_empty() || !rule.command.is_empty() {
        return None;
    }
    let (area, risk) = (area(&rule.area)?, risk(&rule.risk)?);
    let (what, after) = (pair(&rule.what)?, pair(&rule.after)?);
    let age = (rule.min_age_days > 0).then_some(rule.min_age_days);
    let patterns: Vec<Option<String>> =
        if rule.only.is_empty() { vec![None] } else { rule.only.iter().cloned().map(Some).collect() };

    let mut sets = Vec::new();
    let mut parts = Vec::new();
    let (mut bytes, mut count) = (0u64, 0u64);
    for place in places(cx, rule) {
        // Eine einzelne Datei: ihr Ordner mit ihrem Namen als Muster, sonst kommt der Ordner daneben mit.
        let targets = if fs::metadata(&place).is_ok_and(|m| m.is_file()) {
            let folder = place.parent()?.to_path_buf();
            let name = place.file_name()?.to_string_lossy().into_owned();
            vec![paths::set(folder, Some(name), age, Way::ForGood)]
        } else {
            patterns.iter().map(|p| paths::set(place.clone(), p.clone(), age, Way::ForGood)).collect()
        };
        for set in targets.into_iter().filter_map(paths::guarded) {
            let (set_bytes, set_count) = measure(cx, &set);
            if set_bytes == 0 && set_count == 0 {
                continue;
            }
            bytes += set_bytes;
            count += set_count;
            parts.push(Part {
                name: set.folder.join(set.pattern.as_deref().unwrap_or("")).display().to_string(),
                bytes: set_bytes,
            });
            sets.push(set);
        }
    }
    if sets.is_empty() {
        return None;
    }
    let admin = rule.admin || sets.iter().any(|set| paths::needs_admin(&set.folder));
    let mut finding =
        Finding::new(&format!("rule:{}", rule.id), area, risk, &rule.title, what, after, Plan::Files(sets))
            .measured(bytes, count, parts);
    finding.busy = rule.busy.clone();
    finding.admin = admin;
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

    #[test]
    fn rules_with_keep_or_command_are_not_offered() {
        let cx = Context::new();
        let mut rule = rules()[0].clone_for_test();
        rule.keep = vec!["*.json".into()];
        assert!(build(&cx, &rule).is_none());
    }

    impl Rule {
        fn clone_for_test(&self) -> Rule {
            Rule {
                id: self.id.clone(),
                title: self.title.clone(),
                area: self.area.clone(),
                risk: self.risk.clone(),
                what: self.what.clone(),
                after: self.after.clone(),
                windows: self.windows.clone(),
                linux: self.linux.clone(),
                env: self.env.clone(),
                only: self.only.clone(),
                keep: self.keep.clone(),
                min_age_days: self.min_age_days,
                busy: self.busy.clone(),
                command: self.command.clone(),
                admin: self.admin,
            }
        }
    }
}
