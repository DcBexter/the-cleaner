//! Der Vertrag zwischen Quellen (suchen) und `sweep` (löschen). Quellen bauen Funde, nur `sweep` führt sie aus.

use crate::text::Text;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Area {
    Programs,
    System,
    Developer,
    Traces,
    Orphans,
}

/// Sicher, Kostet etwas, Heikel. Vorausgewählt wird nur Sicher.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Risk {
    Safe,
    Costs,
    Touchy,
}

/// Ein Beispiel für die Erklärung: Pfad oder Eintrag mit Größe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    pub bytes: u64,
}

/// Wohin eine Löschung geht.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Way {
    Bin,
    ForGood,
}

/// Ein Ordner mit Muster und Alter. Wird beim Löschen neu ausgewertet, nicht die Liste von der Suche.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSet {
    pub folder: PathBuf,
    /// Glob-Muster für Dateinamen, leer heißt alles
    pub pattern: Option<String>,
    /// nur Einträge, die so viele Tage nicht geändert wurden
    pub older_than_days: Option<u32>,
    pub way: Way,
}

/// Ein fester Befehl aus unserem Code oder unseren Regeln. Nie aus winapp2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fixed {
    /// absoluter Pfad, sonst lehnt `run` ihn ab
    pub program: PathBuf,
    /// jedes Argument einzeln, keine Shell
    pub args: Vec<String>,
}

/// Eine umkehrbare Änderung. `sweep` sichert sie im Journal, bevor sie angewendet wird.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    /// Datei verschieben; Zurückholen verschiebt sie zurück
    MoveFile { from: PathBuf, to: PathBuf },
    /// Textdatei ersetzen, etwa eine Autostart-Datei mit `Hidden=true`. Der alte Inhalt kommt erst beim Sichern dazu,
    /// damit die Sicherung den Stand von jetzt hat und nicht den von der Suche.
    WriteText { path: PathBuf, after: String },
    /// Registry-Wert löschen, etwa ein Autostart-Eintrag. `key` mit Hive, z. B. `HKCU\Software\…`. Die Sicherung hält
    /// Typ und Daten, Zurückholen schreibt sie wieder.
    RegValue { key: String, name: String },
    /// Registry-Schlüssel löschen, der keine Unterschlüssel hat. Die Sicherung hält alle seine Werte.
    RegKey { key: String },
}

/// Zeilen in einer SQLite-Datei. `sweep` sichert die ganze Datei, bevor es löscht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Rows {
    /// Alle Zeilen dieser Tabellen weg, etwa der Verlauf. Eine Tabelle, die es nicht gibt, wird übergangen.
    Clear { db: PathBuf, tables: Vec<&'static str> },
    /// Nur Zeilen weg, deren Host nicht auf der Liste steht. Die Liste behält Seiten samt Unterseiten.
    Unkept { db: PathBuf, table: &'static str, column: &'static str, keep: Vec<String> },
}

/// Was `sweep` ausführt. Von außen nicht zu bauen, nur über die Konstruktoren unten.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code, reason = "die Quellen bauen die Pläne, sie kommen mit den Regeln")]
pub(crate) enum Plan {
    Files(Vec<FileSet>),
    Command(Fixed),
    Changes(Vec<Change>),
    Rows(Rows),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// gleich bei jedem Lauf, z. B. `rule:npm-cache`, `winapp2:7-Zip *`, `orphan:firewall`
    pub id: String,
    pub area: Area,
    pub risk: Risk,
    pub title: String,
    /// ein Satz: was ist das
    pub what: Text,
    /// ein Satz: was ist danach anders
    pub after: Text,
    /// wird auf dem Laufwerk frei
    pub bytes: u64,
    pub count: u64,
    /// größte zuerst, höchstens 50
    pub parts: Vec<Part>,
    /// vorausgewählt
    pub ticked: bool,
    /// braucht Adminrechte, sonst meldet `sweep` es als offen
    pub admin: bool,
    /// läuft gerade und muss vorher zu
    pub busy: Vec<String>,
    pub(crate) plan: Plan,
}

/// Höchstens so viele Beispiele je Fund, damit ein Fund klein bleibt.
pub const MAX_PARTS: usize = 50;

#[allow(dead_code, reason = "die Quellen bauen die Funde, sie kommen mit den Regeln")]
impl Finding {
    /// Ein Fund mit einem Plan. Vorausgewählt wird nur, was sicher ist und weder zu den Spuren noch zur Entwicklung
    /// gehört. Projekte bekommen den Haken erst nach 14 Tagen Ruhe, das prüfen ihre Quellen, wenn sie es bauen.
    /// Der Aufrufer setzt Größe, Beispiele und Adminrechte danach.
    pub(crate) fn new(id: &str, area: Area, risk: Risk, title: &str, what: Text, after: Text, plan: Plan) -> Self {
        let ticked = risk == Risk::Safe && !matches!(area, Area::Traces | Area::Developer);
        Self {
            id: id.to_owned(),
            area,
            risk,
            title: title.to_owned(),
            what,
            after,
            bytes: 0,
            count: 0,
            parts: Vec::new(),
            ticked,
            admin: false,
            busy: Vec::new(),
            plan,
        }
    }

    /// Setzt Größe und Beispiele. Die Beispiele werden größte zuerst sortiert und gekürzt.
    pub(crate) fn measured(mut self, bytes: u64, count: u64, mut parts: Vec<Part>) -> Self {
        self.bytes = bytes;
        self.count = count;
        parts.sort_by_key(|part| std::cmp::Reverse(part.bytes));
        parts.truncate(MAX_PARTS);
        self.parts = parts;
        self
    }

    pub fn plan_files(&self) -> Option<&[FileSet]> {
        match &self.plan {
            Plan::Files(sets) => Some(sets),
            _ => None,
        }
    }
}

/// Das Ergebnis von `sweep`: was getan wurde und was offen blieb.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub done: Vec<Done>,
    pub open: Vec<Open>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub id: String,
    pub bytes: u64,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    pub id: String,
    pub why: Text,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::t;

    fn make(area: Area, risk: Risk) -> Finding {
        Finding::new("rule:x", area, risk, "x", t("", ""), t("", ""), Plan::Files(Vec::new()))
    }

    #[test]
    fn only_safe_programs_and_system_are_ticked_by_default() {
        assert!(make(Area::Programs, Risk::Safe).ticked);
        assert!(!make(Area::Developer, Risk::Safe).ticked, "Projekte erst nach 14 Tagen Ruhe");
        assert!(!make(Area::Traces, Risk::Safe).ticked);
        assert!(!make(Area::Programs, Risk::Costs).ticked);
    }
}
