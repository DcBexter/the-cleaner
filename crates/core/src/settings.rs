//! One settings file for window, terminal and schedule: `%APPDATA%\The Cleaner\settings.json`,
//! `~/.config/the-cleaner/settings.json`. The window keeps language, look and updates in the same file, see
//! [`Settings::extra`]. So whoever saves never loses what the others have set.

use crate::browsers::Keep;
use crate::finding::Finding;
use crate::scan::Wanted;
use rust_bausteine::settings;
pub use rust_bausteine::settings::Problem;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Keep a log of what was cleaned. Backups for undoing do not depend on it.
    pub log: bool,
    /// Fetch a newer winapp2 list by itself, at most once a day
    pub update_rules: bool,
    /// Sites whose cookies stay
    pub keep_sites: Vec<String>,
    /// "Do not suggest again": IDs of findings
    pub ignored: BTreeSet<String>,
    /// Ticks the user set or removed himself, by ID
    pub ticks: BTreeMap<String, bool>,
    /// What belongs to the interfaces and unknown fields of newer versions
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            log: true,
            update_rules: true,
            keep_sites: Vec::new(),
            ignored: BTreeSet::new(),
            ticks: BTreeMap::new(),
            rest: Map::new(),
        }
    }
}

impl Settings {
    /// Where the file is. `None` when the system names no such place.
    pub fn file() -> Option<PathBuf> {
        Some(settings::folder("The Cleaner", "the-cleaner")?.join("settings.json"))
    }

    /// The settings, or the defaults when there are none yet. A damaged file is put aside, and that stays an error until
    /// somebody saves again: the list of kept sites was in there, and an empty one would mean that all cookies go.
    pub fn load(file: &Path) -> Result<Self, Problem> {
        if let Some(settings) = settings::load(file)? {
            return Ok(settings);
        }
        // `settings.damaged.json`, `settings.damaged-2.json` …
        let kept = |path: &PathBuf| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            name.strip_prefix(&*stem).is_some_and(|rest| rest.starts_with(".damaged"))
        };
        let beside = file.parent().and_then(|folder| std::fs::read_dir(folder).ok()).into_iter().flatten().flatten();
        match beside.map(|entry| entry.path()).find(kept) {
            Some(kept) => Err(Problem::Damaged { kept }),
            None => Ok(Self::default()),
        }
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        settings::save(file, self)
    }

    /// The fields of an interface, such as `rust_bausteine::update::Settings`.
    pub fn extra<T: DeserializeOwned + Default>(&self) -> T {
        serde_json::from_value(Value::Object(self.rest.clone())).unwrap_or_default()
    }

    /// Takes over the fields of an interface. Fields with other names stay.
    pub fn set_extra(&mut self, fields: &impl Serialize) {
        if let Ok(Value::Object(fields)) = serde_json::to_value(fields) {
            self.rest.extend(fields);
        }
    }

    /// What to search for with these settings: all areas, without the ignored, cookies of the kept sites stay.
    pub fn wanted(&self) -> Wanted {
        Wanted { areas: Vec::new(), keep: Keep { sites: self.keep_sites.clone() }, ignored: self.ignored.clone() }
    }

    /// Is this finding chosen? The user's own tick wins over ours. An unreviewed rule needs a tick in every run.
    pub fn ticked(&self, finding: &Finding) -> bool {
        match self.ticks.get(&finding.id) {
            Some(own) if !finding.fresh => *own,
            _ => finding.ticked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default, Serialize, Deserialize)]
    struct Window {
        #[serde(default)]
        dark: bool,
    }

    /// The first call puts the damaged file aside. The second one must not take that for "no settings yet".
    #[test]
    fn a_damaged_file_stays_a_problem_until_somebody_saves() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        crate::journal::write_fixture(&file, r#"{"keep_sites":["example.com""#);
        for _ in 0..3 {
            assert!(matches!(Settings::load(&file), Err(Problem::Damaged { .. })));
        }
        Settings::default().save(&file).unwrap();
        assert!(Settings::load(&file).is_ok());
    }

    #[test]
    fn nobody_loses_what_the_others_have_set() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let mut window = Settings::load(&file).unwrap();
        assert!(window.log && window.update_rules);
        window.set_extra(&Window { dark: true });
        window.save(&file).unwrap();

        let mut terminal = Settings::load(&file).unwrap();
        terminal.keep_sites.push("example.com".into());
        terminal.save(&file).unwrap();

        let window = Settings::load(&file).unwrap();
        assert!(window.extra::<Window>().dark);
        assert_eq!(window.wanted().keep.sites, ["example.com"]);
    }
}
