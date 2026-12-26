//! What only the terminal needs: whole lists at once, and the settings file.

use crate::say;
use crate::world::{Installed, World};
use cleaner_core::Progress;
use cleaner_core::finding::Finding;
use cleaner_core::programs::Program;
use cleaner_core::settings::{Problem, Settings};
use cleaner_core::speed::{Card, Help};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// All programs with their sizes.
pub fn installed(world: World, measure: bool, progress: &Progress) -> Vec<Program> {
    let (mut programs, mut sizes) = (Vec::new(), HashMap::new());
    for one in all(|found| world.programs(measure, progress, found)) {
        match one {
            Installed::Program(program) => programs.push(program),
            Installed::Size(id, size) => _ = sizes.insert(id, size),
        }
    }
    for program in &mut programs {
        program.bytes = program.bytes.or_else(|| sizes.get(&program.id).copied());
    }
    programs
}

/// Everything a call reports one by one, as a list.
pub fn all<T: Send>(work: impl FnOnce(&(dyn Fn(T) + Sync))) -> Vec<T> {
    let list = Mutex::new(Vec::new());
    work(&|one| list.lock().unwrap_or_else(|e| e.into_inner()).push(one));
    list.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// What the speed check can do by itself.
pub fn fix(card: &Card) -> Option<&Finding> {
    match &card.help {
        Some(Help::Finding(finding)) => Some(finding),
        _ => None,
    }
}

/// May settings and rules be written? With `sudo` the folder can still be that of the person, and files of the
/// administrator in there could not be changed by them any more.
#[cfg(unix)]
pub fn may_write() -> bool {
    use std::os::unix::fs::MetadataExt;
    let home = std::env::var_os("HOME").and_then(|home| std::fs::metadata(home).ok());
    !cleaner_core::context::is_elevated() || home.is_none_or(|home| home.uid() == 0)
}

#[cfg(windows)]
pub fn may_write() -> bool {
    true
}

/// The settings of the person. When they exist but cannot be read, this says why: then nobody knows what was unticked
/// or hidden. Unlike `Settings::load` it leaves a damaged file where it is: an update only asks for our version, and
/// nobody would hear of it.
pub fn settings(file: &Path) -> Result<Settings, String> {
    let damaged = |file: &Path| {
        format!("{} {}", say::t("Die Einstellungen sind beschädigt:", "The settings are damaged:"), file.display())
    };
    if let Ok(bytes) = std::fs::read(file) {
        return serde_json::from_slice(&bytes).map_err(|_| damaged(file));
    }
    // Missing, or held by somebody for a moment. This also sees one that was put aside before.
    Settings::load(file).map_err(|problem| match problem {
        Problem::Damaged { kept } => damaged(&kept),
        Problem::Unreadable(error) => {
            let text = say::t("Die Einstellungen ließen sich nicht lesen:", "The settings could not be read:");
            format!("{text} {error}")
        }
    })
}

/// Why cookies are missing in the list, see `Settings::keep_sites_lost`.
pub fn lost_sites() -> &'static str {
    say::t(
        "Die Liste der Seiten, deren Cookies bleiben, ging mit den Einstellungen verloren. Cookies und Daten von \
         Webseiten fehlen hier deshalb, bis sie in der Ansicht unter s wieder steht.",
        "The list of sites whose cookies stay was lost with the settings. Cookies and data of websites are missing here \
         until it is set again in the view, key s.",
    )
}

/// Changes the settings on the disk, and gives back how they are now.
pub fn save(file: &Option<PathBuf>, work: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
    use crate::say::t;
    let Some(file) = file else {
        return Err(t("Hier werden keine Einstellungen gespeichert.", "No settings are saved here.").into());
    };
    let failed = |error| format!("{} {error}", t("Nicht gespeichert:", "Not saved:"));
    Settings::change(file, work).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_changed_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let file = Some(dir.path().join("settings.json"));
        save(&file, |set| set.log = false).unwrap();
        let set = save(&file, |set| set.keep_sites.push("example.com".into())).unwrap();
        assert!(!set.log && set.keep_sites == ["example.com"]);
        assert!(save(&None, |_| ()).is_err());
    }
}
