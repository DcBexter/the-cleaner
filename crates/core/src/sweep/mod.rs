//! Der einzige Ort, der fremde Dateien, Registry und Befehle ändert. Jede Änderung wird vorher gesichert (journal),
//! was Adminrechte braucht, kommt als offen zurück. Der Quelltext-Test in `tests/guard.rs` wacht darüber.

mod files;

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
        // ponytail: Registry-Werte und -Schlüssel löschen fehlt noch. Bis dahin meldet es sich als offen.
        Plan::Registry(_) => {
            Outcome::stuck(t("Registry-Einträge sind noch nicht eingebaut", "Registry entries are not built yet"))
        }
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

/// Umkehrbare Änderungen. Erst sichern, dann ändern. Scheitert die Sicherung, bleibt alles unverändert.
fn changes(list: &[Change], journal: &Journal, run: u64, backups: &mut usize) -> Outcome {
    let mut done = Outcome::default();
    for change in list {
        *backups += 1;
        if let Err(e) = journal.backup(run, *backups, change) {
            return Outcome { open: Some(failed(format!("Sicherung ging nicht, nichts geändert: {e}"))), ..done };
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

fn apply_change(change: &Change) -> Result<(), String> {
    match change {
        Change::MoveFile { from, to } => {
            if !is_plain_file(from) {
                return Err(format!("{} ist keine gewöhnliche Datei", from.display()));
            }
            fs::rename(from, to).map_err(|e| e.to_string())
        }
        Change::WriteText { path, after } => {
            if path.exists() && !is_plain_file(path) {
                return Err(format!("{} ist keine gewöhnliche Datei", path.display()));
            }
            fs::write(path, after).map_err(|e| e.to_string())
        }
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
    fn a_symlink_is_never_changed() {
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("target");
            fs::write(&target, "alt").unwrap();
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let change = Change::WriteText { path: link, after: "neu".into() };
            assert!(apply_change(&change).is_err());
            assert_eq!(fs::read_to_string(&target).unwrap(), "alt");
        }
    }
}
