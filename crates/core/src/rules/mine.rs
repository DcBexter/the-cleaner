//! Folders somebody entered in the settings to have them emptied along with the rest. What is in them goes into the
//! recycle bin, never for good: no rule knows what is in there. Somebody asked for it, so it is ticked and the schedule
//! takes it too.

use super::Draft;
use crate::context::Context;
use crate::finding::{Area, FileSet, Risk, Way};
use crate::places;
use crate::settings::Folder;
use crate::text::{Text, t};
use std::path::Path;

pub(super) const ID: &str = "folder:";

pub(super) fn drafts(cx: &Context) -> Vec<Draft> {
    cx.folders().iter().filter(|folder| problem(&folder.path).is_none()).map(|folder| draft(cx, folder)).collect()
}

/// Why this folder cannot be emptied here, before somebody enters it and for those that are entered already.
pub fn problem(folder: &Path) -> Option<Text> {
    if let Err(why) = places::may_choose(folder) {
        return Some(why);
    }
    if !folder.is_dir() {
        return Some(t("Diesen Ordner gibt es gerade nicht", "This folder is not there right now"));
    }
    // The helper with administrator rights takes no folders from the settings: every program can write to those.
    places::needs_admin(folder)
        .then(|| t("Dafür fehlen die Rechte", "The rights for this are missing"))
        .filter(|_| !crate::context::is_elevated())
}

fn draft(cx: &Context, folder: &Folder) -> Draft {
    // Each folder in it goes as a whole, so it can be put back from the recycle bin. The folder itself stays.
    let top = FileSet {
        chosen: true,
        older_than_days: (folder.days > 0).then_some(folder.days),
        ..FileSet::all(folder.path.clone(), Way::Bin)
    };
    let below = cx.listing(&folder.path);
    let below = below.iter().filter(|entry| entry.is_dir);
    let mut sets: Vec<FileSet> = below.map(|entry| FileSet { whole: true, ..top.inside(&entry.name) }).collect();
    sets.push(FileSet { deep: false, ..top });
    let after = match folder.days {
        0 => t(
            "Der Inhalt liegt im Papierkorb, der Ordner bleibt.",
            "Its content is in the recycle bin, the folder stays.",
        ),
        days => t(
            &format!("Was seit {days} Tagen niemand geändert hat, liegt im Papierkorb. Der Ordner bleibt."),
            &format!("What nobody has changed for {days} days is in the recycle bin. The folder stays."),
        ),
    };
    let name = folder.path.file_name().map_or_else(|| folder.path.display().to_string(), |n| n.display().to_string());
    Draft {
        id: format!("{ID}{}", folder.path.display()),
        area: Area::System,
        risk: Risk::Safe,
        title: t(&format!("Eigener Ordner: {name}"), &format!("Your own folder: {name}")),
        what: t("In den Einstellungen zum Aufräumen eingetragen", "Entered in the settings to be cleaned"),
        after,
        source: None,
        reviewed: true,
        fresh: false,
        admin: false,
        busy: Vec::new(),
        sets,
        command: None,
        changes: Vec::new(),
        app: None,
    }
}

#[cfg(test)]
mod tests {
    use crate::finding::{Finding, WayBack};
    use crate::scan::{Wanted, scan};
    use crate::settings::{Folder, Settings};
    use crate::{Progress, context::Context};
    use std::fs;
    use std::sync::Mutex;

    fn with(folders: &[Folder]) -> Settings {
        let mut settings = Settings::default();
        settings.folders = folders.to_vec();
        settings
    }

    fn found(folders: &[Folder]) -> Vec<Finding> {
        let settings = with(folders);
        let all = Mutex::new(Vec::new());
        let cx = Context::fake(&[("PATH", ""), ("LOCALAPPDATA", ""), ("APPDATA", "")], &[]);
        cx.only(folders.iter().map(|folder| format!("folder:{}", folder.path.display())).collect());
        scan(&cx, &settings.wanted(), &Progress::new(), &|finding| all.lock().unwrap().push(finding));
        all.into_inner().unwrap()
    }

    #[test]
    fn a_folder_from_the_settings_is_offered_and_goes_into_the_bin() {
        let dir = crate::sweep::rights::test_dir();
        let root = dir.path().join("export");
        for file in ["old/a.txt", "old/deep/b.txt", "c.txt", "old/key4.db"] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            crate::journal::write_fixture(&root.join(file), "12345");
        }
        let one = |days| Folder { path: root.clone(), days };
        let all = found(&[one(0), Folder { path: dir.path().join("gone"), days: 0 }]);
        assert_eq!(all.len(), 1, "{all:#?}");
        assert_eq!((all[0].count, all[0].bytes, all[0].ticked), (3, 15, true), "without the passwords");
        assert_eq!((all[0].way_back(), all[0].admin), (WayBack::Bin, false));
        assert_eq!(found(&[one(7)])[0].count, 3, "in tests everything is a month old");
        assert!(found(&[one(60)]).is_empty(), "too new");
        // The helper with administrator rights never hears of them: every program can write the settings.
        let sent = serde_json::to_string(&with(&[one(0)]).wanted()).unwrap();
        assert!(serde_json::from_str::<Wanted>(&sent).unwrap().folders.is_empty() && !sent.contains("export"));
    }

    #[test]
    fn what_nobody_may_choose_is_never_emptied() {
        let home = std::env::home_dir().unwrap();
        for path in [home.as_path(), std::path::Path::new(if cfg!(windows) { r"C:\Windows" } else { "/usr" })] {
            assert!(super::problem(path).is_some());
            assert!(found(&[Folder { path: path.to_path_buf(), days: 0 }]).is_empty());
        }
    }
}
