//! One settings file for window, terminal and schedule: `%APPDATA%\The Cleaner\settings.json`,
//! `~/.config/the-cleaner/settings.json`. The window keeps language, look and updates in the same file, see
//! [`Settings::extra`]. So whoever saves never loses what the others have set.

use crate::browsers::Keep;
use crate::finding::Finding;
use crate::journal;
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

    /// The settings, or the defaults when there are none yet.
    pub fn load(file: &Path) -> Result<Self, Problem> {
        Ok(settings::load(file)?.unwrap_or_default())
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        settings::save(file, self)
    }

    /// Changes the file: read, change, write, with nobody in between. Window, terminal and schedule may run at the
    /// same time, and whoever saved a copy from some minutes ago would take back what the others have set. A damaged
    /// file was put aside by [`Settings::load`], this starts a new one.
    pub fn change(file: &Path, work: impl FnOnce(&mut Self)) -> io::Result<Self> {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let _lock = journal::lock(&file.with_extension("lock"))?;
        let mut settings = match Self::load(file) {
            Err(Problem::Unreadable(e)) => return Err(e),
            other => other.unwrap_or_default(),
        };
        work(&mut settings);
        settings.save(file)?;
        Ok(settings)
    }

    /// The fields of an interface, such as `rust_bausteine::update::Settings`.
    pub fn extra<T: DeserializeOwned + Default>(&self) -> T {
        serde_json::from_value(Value::Object(self.rest.clone())).unwrap_or_default()
    }

    /// Takes over the fields of an interface. Fields with other names stay. One with the name of a field up here is
    /// left out: twice in the file it would make all of it unreadable.
    pub fn set_extra(&mut self, fields: &impl Serialize) {
        if let (Ok(Value::Object(fields)), Ok(Value::Object(own))) =
            (serde_json::to_value(fields), serde_json::to_value(Self::default()))
        {
            self.rest.extend(fields.into_iter().filter(|(name, _)| !own.contains_key(name)));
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

    #[test]
    fn changes_at_the_same_time_all_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("new").join("settings.json");
        std::thread::scope(|scope| {
            for n in 0..8 {
                let file = &file;
                scope.spawn(move || Settings::change(file, |s| _ = s.ignored.insert(format!("own:{n}"))).unwrap());
            }
        });
        assert_eq!(Settings::load(&file).unwrap().ignored.len(), 8);
    }

    #[test]
    fn a_field_of_an_interface_never_stands_twice() {
        let mut settings = Settings::default();
        settings.set_extra(&serde_json::json!({ "log": false, "dark": true }));
        let text = serde_json::to_string(&settings).unwrap();
        assert!(serde_json::from_str::<Settings>(&text).unwrap().log && text.contains("dark"));
    }
}
