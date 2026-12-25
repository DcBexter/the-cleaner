//! What is known about background programs. `rules/background.toml` is built in and never read from the disk.

use super::{Advice, Kind};
use crate::finding::wildcard;
use crate::text::{Text, t};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::LazyLock;

const LIST: &str = include_str!("../../../../rules/background.toml");

#[derive(Debug, Deserialize)]
#[serde(from = "Raw")]
pub(super) struct Rule {
    pattern: String,
    kind: Kind,
    windows: bool,
    pub advice: Advice,
    pub what: Text,
    /// Why this advice, always there except for `keep`
    pub why: Option<Text>,
    pub source: String,
}

/// An entry as it stands in the file. An unknown word is an error, and the test below reads the whole file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(rename = "match")]
    pattern: String,
    os: Os,
    kind: RawKind,
    advice: RawAdvice,
    what: [String; 2],
    why: Option<[String; 2]>,
    source: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Os {
    Windows,
    Linux,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawKind {
    Service,
    Task,
    Timer,
    Autostart,
    Process,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawAdvice {
    Keep,
    Optional,
    Off,
}

impl From<Raw> for Rule {
    fn from(raw: Raw) -> Self {
        let both = |[de, en]: [String; 2]| t(&de, &en);
        Self {
            pattern: raw.pattern.to_lowercase(),
            kind: match raw.kind {
                RawKind::Service => Kind::Service,
                RawKind::Task | RawKind::Timer => Kind::Task,
                RawKind::Autostart => Kind::Autostart,
                RawKind::Process => Kind::Process,
            },
            windows: matches!(raw.os, Os::Windows),
            advice: match raw.advice {
                RawAdvice::Keep => Advice::Keep,
                RawAdvice::Optional => Advice::Optional,
                RawAdvice::Off => Advice::Off,
            },
            what: both(raw.what),
            why: raw.why.map(both),
            source: raw.source,
        }
    }
}

struct Rules {
    names: HashMap<(Kind, String), Rule>,
    patterns: Vec<Rule>,
}

/// The rules of this system. Hundreds of entries are looked up, so whole names go through a table.
static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let ours = parse().into_iter().filter(|rule| rule.windows == cfg!(windows));
    let (patterns, names): (Vec<_>, Vec<_>) = ours.partition(|rule| rule.pattern.contains('*'));
    Rules { names: names.into_iter().map(|rule| ((rule.kind, rule.pattern.clone()), rule)).collect(), patterns }
});

fn parse() -> Vec<Rule> {
    #[derive(Deserialize)]
    struct File {
        entry: Vec<Rule>,
    }
    toml::from_str::<File>(LIST).map(|file| file.entry).unwrap_or_default()
}

/// The rule for the first of these names that has one. A whole name is stronger than a pattern.
pub(super) fn find(kind: Kind, names: &[&str]) -> Option<&'static Rule> {
    names.iter().find_map(|name| RULES.names.get(&(kind, name.to_lowercase()))).or_else(|| {
        RULES.patterns.iter().find(|rule| rule.kind == kind && names.iter().any(|name| wildcard(&rule.pattern, name)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_is_read_and_says_what_a_person_needs() {
        let rules = parse();
        assert_eq!(rules.len(), LIST.matches("\n[[entry]]").count(), "every rule is read");
        let mut seen = std::collections::HashSet::new();
        for rule in &rules {
            let name = &rule.pattern;
            assert!(seen.insert((rule.windows, rule.kind, name)), "{name} is there twice");
            assert!(rule.source.starts_with("https://"), "{name}: source");
            assert!(rule.why.is_some() || rule.advice == Advice::Keep, "{name}: why is missing");
            for text in [Some(&rule.what), rule.why.as_ref()].into_iter().flatten() {
                assert!(!text.de.is_empty() && !text.en.is_empty(), "{name}: a language is missing");
                assert!(!text.de.contains(" du ") && !text.de.contains('–'), "{name}: {}", text.de);
            }
            // Sentences, so interfaces can put more behind them
            assert!(rule.why.as_ref().is_none_or(|why| why.de.ends_with('.') && why.en.ends_with('.')), "{name}");
        }
    }

    /// What Windows itself says these tasks are for: telemetry. That is nothing a computer needs.
    #[cfg(windows)]
    #[test]
    fn tasks_that_only_collect_are_not_called_needed() {
        for name in [
            r"Sustainability\SustainabilityTelemetry",
            r"Flighting\FeatureConfig\UsageDataReporting",
            r"Flighting\FeatureConfig\UsageDataFlushing",
            r"Flighting\FeatureConfig\BootstrapUsageDataReporting",
            r"PerformanceTrace\ShowFeedbackToast",
            r"Feedback\Siuf\DmClient",
        ] {
            let rule = find(Kind::Task, &[&format!(r"\Microsoft\Windows\{name}")]).unwrap();
            assert_eq!(rule.advice, Advice::Optional, "{name}");
        }
        for name in [r"Sustainability\PowerGridForecastTask", r"Flighting\FeatureConfig\ReconcileFeatures"] {
            let rule = find(Kind::Task, &[&format!(r"\Microsoft\Windows\{name}")]).unwrap();
            assert_eq!(rule.advice, Advice::Keep, "{name}");
        }
    }

    #[test]
    fn a_whole_name_is_stronger_than_a_pattern_and_case_does_not_matter() {
        let (kind, name) = if cfg!(windows) { (Kind::Service, "sYsMain") } else { (Kind::Service, "Cron.service") };
        assert_eq!(find(kind, &["surely not known", name]).map(|rule| rule.advice), Some(Advice::Keep));
        assert!(find(Kind::Process, &["surely not known"]).is_none());
        if cfg!(unix) {
            assert_eq!(find(kind, &["systemd-udevd.service"]).map(|rule| rule.advice), Some(Advice::Keep));
            let waits = find(kind, &["systemd-networkd-wait-online.service"]);
            assert_eq!(waits.map(|rule| rule.advice), Some(Advice::Optional));
        }
    }
}
