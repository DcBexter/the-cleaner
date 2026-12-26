//! One settings file for window, terminal and schedule: `%APPDATA%\The Cleaner\settings.json`,
//! `~/.config/the-cleaner/settings.json`. The window keeps language, look and updates in the same file, see
//! [`Settings::extra`]. So whoever saves never loses what the others have set.

use crate::browsers::Keep;
use crate::finding::Finding;
use crate::journal;
use crate::places;
use crate::scan::Wanted;
use crate::text::{Text, t};
use rust_bausteine::settings;
pub use rust_bausteine::settings::Problem;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

/// A folder of the user that is emptied along with the rest, see `rules::mine`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub path: PathBuf,
    /// Only what nobody has changed for so many days. Zero is everything.
    #[serde(default)]
    pub days: u32,
}

impl Folder {
    /// The ages to choose from
    pub const AGES: [u32; 6] = [0, 1, 7, 30, 90, 365];

    /// What goes of files with this age.
    pub fn age(days: u32) -> Text {
        match days {
            0 => t("alles darin", "everything in it"),
            1 => t("was älter als 1 Tag ist", "what is older than 1 day"),
            _ => t(&format!("was älter als {days} Tage ist"), &format!("what is older than {days} days")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Keep a log of what was cleaned. Backups for undoing do not depend on it.
    pub log: bool,
    /// Fetch a newer winapp2 list by itself, at most once a day
    pub update_rules: bool,
    /// Sites whose cookies stay
    pub keep_sites: Vec<String>,
    /// That list was in a file that got damaged. Until somebody sets it again, or says here that there is none, cookies
    /// and data of sites are not offered.
    pub keep_sites_lost: bool,
    /// Folders that are emptied into the recycle bin along with the rest
    pub folders: Vec<Folder>,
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
            keep_sites_lost: false,
            folders: Vec::new(),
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

    /// What to go on with when [`Settings::load`] failed: the defaults, without what needs the list of kept sites.
    pub fn unread() -> Self {
        Self { keep_sites_lost: true, ..Self::default() }
    }

    /// The settings, or the defaults when there are none yet. A damaged file is put aside, and that stays an error until
    /// somebody saves again.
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
            other => other.unwrap_or_else(|_| Self::unread()),
        };
        let sites = settings.keep_sites.clone();
        work(&mut settings);
        // Whoever changes the list sees what is on it.
        settings.keep_sites_lost &= settings.keep_sites == sites;
        settings::save(file, &settings)?;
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
        Wanted {
            areas: Vec::new(),
            keep: Keep { sites: self.keep_sites.clone(), lost: self.keep_sites_lost },
            ignored: self.ignored.clone(),
            folders: self.folders.clone(),
        }
    }

    /// Enters a folder to be emptied, once. Ask `rules::mine::problem` before.
    pub fn add_folder(&mut self, path: PathBuf) {
        if !self.folders.iter().any(|folder| places::same(&folder.path, &path)) {
            self.folders.push(Folder { path, days: 0 });
        }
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
    fn a_damaged_file_costs_nobody_the_kept_sites() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        crate::journal::write_fixture(&file, r#"{"keep_sites":["example.com""#);
        for _ in 0..3 {
            assert!(matches!(Settings::load(&file), Err(Problem::Damaged { .. })));
        }
        assert!(Settings::unread().wanted().keep.lost);
        // Any other change makes a new file, but the list is still unknown.
        Settings::change(&file, |settings| settings.log = false).unwrap();
        assert!(Settings::load(&file).unwrap().wanted().keep.lost);
        Settings::change(&file, |settings| settings.keep_sites.push("example.com".into())).unwrap();
        assert!(!Settings::load(&file).unwrap().wanted().keep.lost);
    }

    #[test]
    fn nobody_loses_what_the_others_have_set() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let window = Settings::load(&file).unwrap();
        assert!(window.log && window.update_rules);
        Settings::change(&file, |window| window.set_extra(&Window { dark: true })).unwrap();
        Settings::change(&file, |terminal| terminal.keep_sites.push("example.com".into())).unwrap();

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
