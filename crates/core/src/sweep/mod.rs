//! Der einzige Ort, der fremde Dateien, Registry und Befehle ändert. Jede Änderung wird vorher gesichert (journal),
//! was Adminrechte braucht, kommt als offen zurück. Der Quelltext-Test in `tests/guard.rs` wacht darüber.

mod files;
pub(crate) mod registry;

use crate::context;
use crate::finding::{Change, Done, Finding, Fixed, Open, Plan, Report};
use crate::journal::{self, Entry, Journal};
use crate::progress::Progress;
use crate::run::{self, Limits};
use crate::text::{Text, t};
use std::fmt::Display;
use std::fs;
use std::time::Duration;

/// Was bei einem Fund herauskam: was weg ist und, wenn nicht alles ging, der Grund.
#[derive(Default)]
struct Outcome {
    bytes: u64,
    count: u64,
    open: Option<Text>,
}

impl Outcome {
    fn stuck(why: Text) -> Self {
        Self { open: Some(why), ..Self::default() }
    }
}

/// Führt die Funde aus, die der Aufrufer ausgewählt hat. Ein Fehler bei einem Fund stoppt nicht die anderen.
pub fn sweep(findings: &[Finding], journal: &Journal, progress: &Progress) -> Report {
    let run = journal::new_run();
    let mut report = Report::default();
    let mut backups = 0;
    for finding in findings {
        let cancelled = progress.cancelled();
        let outcome = if cancelled {
            Outcome::stuck(t("Abgebrochen, nichts mehr angefasst", "Cancelled, nothing more touched"))
        } else if finding.admin && !context::is_elevated() {
            Outcome::stuck(t("Braucht Adminrechte", "Needs administrator rights"))
        } else if !finding.busy.is_empty() {
            Outcome::stuck(t("Ein Programm läuft noch", "A program is still running"))
        } else {
            apply(finding, journal, run, &mut backups, progress)
        };
        let Outcome { bytes, count, open } = outcome;
        if count > 0 || bytes > 0 {
            report.done.push(Done { id: finding.id.clone(), bytes, count });
        }
        if let Some(why) = &open {
            report.open.push(Open { id: finding.id.clone(), why: why.clone() });
        }
        // Abbruch steht nicht im Protokoll, es war keine Entscheidung über den Fund
        if !cancelled {
            let result = open.map_or_else(|| "ok".to_owned(), |why| why.de);
            let entry = Entry {
                time: journal::now(),
                run,
                finding: finding.id.clone(),
                path: first_path(finding),
                bytes,
                result,
            };
            // Das Protokoll darf das Aufräumen nicht aufhalten, ein Fehler dort wird übergangen.
            let _ = journal.record(&entry);
        }
    }
    let _ = journal.prune(journal::now());
    report
}

fn apply(finding: &Finding, journal: &Journal, run: u64, backups: &mut usize, progress: &Progress) -> Outcome {
    match &finding.plan {
        Plan::Files(sets) => files::clean(sets, progress.flag()),
        Plan::Command(fixed) => command(fixed, finding.bytes, progress),
        Plan::Changes(list) => changes(list, journal, run, backups),
    }
}

/// Startet einen festen Befehl. Die Ausgabe wird begrenzt, das Zeitlimit gilt.
fn command(fixed: &Fixed, bytes: u64, progress: &Progress) -> Outcome {
    let args: Vec<&str> = fixed.args.iter().map(String::as_str).collect();
    let limits = Limits { timeout: Duration::from_secs(600), max_output: 64 * 1024 };
    match run::run(&fixed.program, &args, limits, progress.flag()) {
        Ok(out) if out.success() => Outcome { bytes, count: 1, open: None },
        Ok(out) if out.timed_out => Outcome::stuck(t("Der Befehl brauchte zu lange", "The command took too long")),
        Ok(_) => Outcome::stuck(t("Der Befehl meldete einen Fehler", "The command reported an error")),
        Err(e) => Outcome::stuck(failed(e)),
    }
}

/// Umkehrbare Änderungen. Erst prüfen, dann sichern, dann ändern. Scheitert eine Prüfung oder die Sicherung,
/// bleibt die Änderung aus, und die Liste stoppt dort.
fn changes(list: &[Change], journal: &Journal, run: u64, backups: &mut usize) -> Outcome {
    let mut done = Outcome::default();
    for change in list {
        *backups += 1;
        let backed_up = check(change).map_err(failed).and_then(|()| {
            journal
                .backup(run, *backups, change)
                .map_err(|e| failed(format!("Sicherung ging nicht, nichts geändert: {e}")))
        });
        if let Err(why) = backed_up {
            done.open = Some(why);
            return done;
        }
        match apply_change(change) {
            Ok(()) => done.count += 1,
            Err(e) => {
                done.open = Some(failed(e));
                return done;
            }
        }
    }
    done
}

/// Darf diese Änderung überhaupt geschehen? Prüft vor der Sicherung, damit nichts Halbes entsteht.
// ponytail: Zwischen Prüfung und Schreiben kann eine andere Programm-Aktion die Datei tauschen. Ganz ausschließen geht
// nur mit Handles wie im Baustein `files`; für Autostart-Dateien ist das Fenster zu klein, um es jetzt zu bauen.
fn check(change: &Change) -> Result<(), String> {
    match change {
        Change::MoveFile { from, to } => {
            if !is_plain_file(from) {
                return Err(format!("{} ist keine gewöhnliche Datei", from.display()));
            }
            // Ein Ziel, das schon da ist, würde überschrieben. Zurückholen könnte es nicht wieder bringen.
            if fs::symlink_metadata(to).is_ok() {
                return Err(format!("{} gibt es schon, nichts überschrieben", to.display()));
            }
            Ok(())
        }
        Change::WriteText { path, .. } => match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_file() => Ok(()),
            Ok(_) => Err(format!("{} ist keine gewöhnliche Datei", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        },
        // Nur Stellen, die die Suche meldet. Ob der Wert noch da ist, prüft die Sicherung.
        Change::RegValue { .. } | Change::RegKey { .. } => registry::allowed(change),
    }
}

fn apply_change(change: &Change) -> Result<(), String> {
    match change {
        Change::MoveFile { from, to } => fs::rename(from, to).map_err(|e| e.to_string()),
        Change::WriteText { path, after } => fs::write(path, after).map_err(|e| e.to_string()),
        Change::RegValue { key, name } => registry::delete_value(key, name),
        Change::RegKey { key } => registry::delete_key(key),
    }
}

/// Eine Datei, keine Verknüpfung und kein Ordner. Verknüpfungen werden nie verfolgt.
fn is_plain_file(path: &std::path::Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// Der Pfad für das Protokoll: der erste Ordner oder die erste Änderung.
fn first_path(finding: &Finding) -> String {
    match &finding.plan {
        Plan::Files(sets) => sets.first().map(|set| set.folder.display().to_string()),
        Plan::Changes(list) => list.first().map(|change| match change {
            Change::MoveFile { from, .. } => from.display().to_string(),
            Change::WriteText { path, .. } => path.display().to_string(),
            Change::RegValue { key, .. } | Change::RegKey { key } => key.clone(),
        }),
        _ => None,
    }
    .unwrap_or_default()
}

fn failed(error: impl Display) -> Text {
    let text = error.to_string();
    Text { de: text.clone(), en: text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_backed_up_before_it_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        let file = dir.path().join("startup.desktop");
        fs::write(&file, "Hidden=false").unwrap();
        let list = [Change::WriteText { path: file.clone(), after: "Hidden=true".into() }];
        let mut backups = 0;
        let outcome = changes(&list, &journal, 42, &mut backups);
        assert_eq!((outcome.count, outcome.open.is_none()), (1, true));
        assert_eq!(fs::read_to_string(&file).unwrap(), "Hidden=true");
        assert_eq!(journal.undo(42).unwrap(), 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "Hidden=false");
    }

    #[test]
    fn a_move_never_overwrites_an_existing_target() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        let (from, to) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        fs::write(&from, "neu").unwrap();
        fs::write(&to, "wichtig").unwrap();
        let mut backups = 0;
        let outcome = changes(&[Change::MoveFile { from: from.clone(), to: to.clone() }], &journal, 43, &mut backups);
        assert!(outcome.open.is_some());
        assert_eq!(fs::read_to_string(&to).unwrap(), "wichtig");
        assert_eq!(fs::read_to_string(&from).unwrap(), "neu");
    }

    #[test]
    fn a_registry_change_outside_the_list_is_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        // Der Testzweig ist nie auf der Liste, also bleibt die Registry in jedem Fall unberührt.
        let test_key = r"HKCU\Software\The Cleaner Test\nie-erlaubt".to_owned();
        let list = [Change::RegValue { key: test_key.clone(), name: "App".into() }, Change::RegKey { key: test_key }];
        let mut backups = 0;
        let outcome = changes(&list, &journal, 45, &mut backups);
        assert_eq!(outcome.count, 0);
        assert!(outcome.open.is_some());
        assert_eq!(journal.undo(45).ok(), None, "nichts gesichert");
    }

    /// Eine Verknüpfung auf ein Ziel, das es nicht gibt. Im Systemtest-Lauf (Adminrechte) muss sie angelegt werden
    /// können, sonst scheitert der Test. Ohne Systemtests darf er sich bei fehlenden Rechten überspringen.
    fn make_link(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(target, link);
    }

    #[test]
    fn system_a_dangling_link_is_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.desktop");
        let link = dir.path().join("autostart.desktop");
        if let Err(e) = make_link(&outside, &link) {
            assert!(std::env::var_os("CLEANER_SYSTEM_TESTS").is_none(), "Verknüpfung ging nicht: {e}");
            return;
        }
        let journal = Journal::new(dir.path().join("h"), true);
        let change = Change::WriteText { path: link, after: "neu".into() };
        let mut backups = 0;
        let outcome = changes(&[change], &journal, 44, &mut backups);
        assert!(outcome.open.is_some() && outcome.count == 0, "eine Verknüpfung wird nie beschrieben");
        assert!(!outside.exists(), "außerhalb des Ortes darf nichts entstehen");
    }

    /// Ein Wert und ein Schlüssel werden in einem Testzweig gelöscht und über das Journal zurückgeholt. Der Zweig
    /// heißt „The Cleaner Test“ und trägt eine Laufnummer, damit nichts Echtes berührt wird.
    #[cfg(windows)]
    #[test]
    fn a_registry_value_and_key_come_back_from_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("h"), true);
        let branch = format!(r"HKCU\Software\The Cleaner Test\{}", journal::new_run());
        // Ein gültiger Text (UTF-16 mit Endnull), so wie Windows ihn speichert. Ungültige Längen würde Windows auffüllen.
        let value = crate::journal::SavedValue { name: "App".into(), kind: 1, data: vec![b'x', 0, 0, 0] };
        registry::restore(&format!(r"{branch}\Run"), std::slice::from_ref(&value)).unwrap();
        registry::restore(&format!(r"{branch}\Tool"), std::slice::from_ref(&value)).unwrap();

        // Wert löschen: die Sicherung hält ihn, Zurückholen bringt ihn mit Typ und Daten zurück.
        let one = Change::RegValue { key: format!(r"{branch}\Run"), name: "App".into() };
        journal.backup(46, 1, &one).unwrap();
        registry::delete_value(&format!(r"{branch}\Run"), "App").unwrap();
        assert!(registry::snapshot(&format!(r"{branch}\Run"), Some("App")).is_err());
        assert_eq!(journal.undo(46).unwrap(), 1);
        assert_eq!(registry::snapshot(&format!(r"{branch}\Run"), Some("App")).unwrap(), vec![value.clone()]);

        // Schlüssel löschen: alle Werte kommen zurück.
        let whole = Change::RegKey { key: format!(r"{branch}\Tool") };
        journal.backup(47, 1, &whole).unwrap();
        registry::delete_key(&format!(r"{branch}\Tool")).unwrap();
        assert_eq!(journal.undo(47).unwrap(), 1);
        assert_eq!(registry::snapshot(&format!(r"{branch}\Tool"), None).unwrap(), vec![value]);

        // Aufräumen: der Testzweig bleibt nicht zurück.
        registry::delete_key(&format!(r"{branch}\Tool")).unwrap();
        registry::delete_key(&format!(r"{branch}\Run")).unwrap();
        registry::delete_key(&branch).unwrap();
    }
}
