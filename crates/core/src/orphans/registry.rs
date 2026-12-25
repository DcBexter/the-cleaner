//! Dienste, Autostart und App-Pfade aus der Registry. Jede Art ist ein Fund mit allen Einträgen als Beispiele.
//! Entfernen geschieht über `Change` (Sicherung im Journal), `sweep` prüft, was davon erlaubt ist.

use super::command::{Presence, Probe, Verdict, judge};
use crate::context::Context;
use crate::finding::{Area, Change, Finding, Part, Plan, Risk};
use crate::text::{Text, t};
use std::fs;
use std::thread;
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegEnumValueW,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows::core::{PCWSTR, PWSTR};

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
/// Windows-Wert für „fest eingebaut“ bei GetDriveTypeW.
const DRIVE_FIXED: u32 = 3;
/// Dienst-Typen für Treiber. Die fallen nicht unter Dienste und sind nie ein Fund.
const SERVICE_KERNEL_DRIVER: u32 = 1;
const SERVICE_FILE_SYSTEM_DRIVER: u32 = 2;

const SERVICES: &str = r"SYSTEM\CurrentControlSet\Services";
const RUN: &[&str] =
    &[r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run"];
const APP_PATHS: &[&str] = &[
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths",
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths",
];

/// Ein Eintrag, dessen Programm fehlt: Anzeige, die Änderung zum Entfernen und ob Adminrechte nötig sind.
struct Hit {
    label: String,
    change: Change,
    admin: bool,
}

/// Die Arten laufen gleichzeitig, jede in ihrem eigenen Thread. Die langsamste bestimmt die Zeit, nicht die Summe.
pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    let probe = System { cx };
    let probe: &dyn Probe = &probe;
    thread::scope(|scope| {
        scope.spawn(|| {
            emit(
                found,
                "orphan:services",
                t("Dienst ohne Programm", "Service without a program"),
                t("Ein Dienst, dessen Programm nicht mehr da ist.", "A service whose program is gone."),
                t("Der Dienst wird entfernt und startet nicht mehr.", "The service is removed and no longer starts."),
                services(probe),
            )
        });
        scope.spawn(|| {
            let autostart =
                run_keys().into_iter().flat_map(|(root, path, admin)| values_gone(probe, root, path, admin));
            emit(
                found,
                "orphan:autostart",
                t("Autostart ohne Programm", "Autostart without a program"),
                t(
                    "Ein Programm, das beim Anmelden starten soll, dessen Datei fehlt.",
                    "A program that should start at sign-in, whose file is missing.",
                ),
                t("Beim Anmelden startet dieser Eintrag nicht mehr.", "This entry no longer starts at sign-in."),
                autostart.collect(),
            )
        });
        scope.spawn(|| {
            let app_paths =
                app_path_keys().into_iter().flat_map(|(root, path, admin)| app_paths_gone(probe, root, path, admin));
            emit(
                found,
                "orphan:app-paths",
                t("Startpfad ohne Programm", "App path without a program"),
                t(
                    "Ein Eintrag, mit dem Windows ein Programm über seinen Namen findet, dessen Datei fehlt.",
                    "An entry Windows uses to find a program by name, whose file is missing.",
                ),
                t("Der Name findet danach kein Programm mehr.", "The name no longer finds a program."),
                app_paths.collect(),
            )
        });
    });
}

/// Schickt einen Fund, wenn es Einträge gibt. Adminrechte gelten, sobald ein Eintrag aus HKLM stammt.
fn emit(found: &(dyn Fn(Finding) + Sync), id: &str, title: Text, what: Text, after: Text, hits: Vec<Hit>) {
    if hits.is_empty() {
        return;
    }
    let admin = hits.iter().any(|hit| hit.admin);
    let count = hits.len() as u64;
    let parts = hits.iter().map(|hit| Part { name: hit.label.clone(), bytes: 0 }).collect();
    let plan = Plan::Changes(hits.into_iter().map(|hit| hit.change).collect());
    // Riskant, aber nie vorausgewählt: Ein Dienst oder Autostart kann auch Eigenes enthalten.
    let mut finding = Finding::new(id, Area::Orphans, Risk::Touchy, title, what, after, plan).measured(0, count, parts);
    finding.admin = admin;
    found(finding);
}

fn services(probe: &dyn Probe) -> Vec<Hit> {
    let Some(root) = Key::open(HKEY_LOCAL_MACHINE, SERVICES) else { return Vec::new() };
    let mut hits = Vec::new();
    for name in root.subkeys() {
        let Some(service) = Key::open(HKEY_LOCAL_MACHINE, &format!(r"{SERVICES}\{name}")) else { continue };
        // Ohne Typ oder mit Treiber-Typ ist es kein Dienst im Sinne dieser Suche.
        let Some(kind) = service.dword("Type") else { continue };
        if kind == SERVICE_KERNEL_DRIVER || kind == SERVICE_FILE_SYSTEM_DRIVER {
            continue;
        }
        let Some(image) = service.text("ImagePath") else { continue };
        if judge(&image, probe) == Verdict::Gone {
            hits.push(Hit { label: format!("{name} -> {image}"), change: Change::ServiceGone { name }, admin: true });
        }
    }
    hits
}

/// Alle Autostart-Einträge mit ihrer Befehlszeile. Die Wurzel sagt, ob es Adminrechte braucht.
fn run_keys() -> Vec<(HKEY, &'static str, bool)> {
    let mut keys: Vec<(HKEY, &'static str, bool)> = RUN.iter().map(|path| (HKEY_LOCAL_MACHINE, *path, true)).collect();
    keys.push((HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", false));
    keys
}

fn app_path_keys() -> Vec<(HKEY, &'static str, bool)> {
    let mut keys: Vec<(HKEY, &'static str, bool)> =
        APP_PATHS.iter().map(|path| (HKEY_LOCAL_MACHINE, *path, true)).collect();
    keys.push((HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\App Paths", false));
    keys
}

fn values_gone(probe: &dyn Probe, root: HKEY, path: &str, admin: bool) -> Vec<Hit> {
    let Some(key) = Key::open(root, path) else { return Vec::new() };
    let hive = if admin { "HKLM" } else { "HKCU" };
    key.strings()
        .into_iter()
        .filter(|(_, command)| judge(command, probe) == Verdict::Gone)
        .map(|(name, command)| Hit {
            label: format!("{name} -> {command}"),
            change: Change::RegValue { key: format!(r"{hive}\{path}"), name },
            admin,
        })
        .collect()
}

fn app_paths_gone(probe: &dyn Probe, root: HKEY, path: &str, admin: bool) -> Vec<Hit> {
    let Some(key) = Key::open(root, path) else { return Vec::new() };
    let hive = if admin { "HKLM" } else { "HKCU" };
    let mut hits = Vec::new();
    for name in key.subkeys() {
        let Some(entry) = Key::open(root, &format!(r"{path}\{name}")) else { continue };
        let Some(target) = entry.text("") else { continue };
        if judge(&target, probe) == Verdict::Gone {
            hits.push(Hit {
                label: format!("{name} -> {target}"),
                change: Change::RegKey { key: format!(r"{hive}\{path}\{name}") },
                admin,
            });
        }
    }
    hits
}

/// Die Umgebung für `judge`: Variablen aus dem Kontext, Dateien auf der Platte, feste Laufwerke aus Windows.
struct System<'a> {
    cx: &'a Context,
}

impl Probe for System<'_> {
    fn var(&self, name: &str) -> Option<String> {
        self.cx.var(name)
    }

    fn exists(&self, path: &str) -> Presence {
        // Eine Verknüpfung zählt selbst, auch wenn ihr Ziel fehlt. Nur „nicht gefunden“ heißt fehlend. Zugriff
        // verweigert oder ein anderer Fehler heißt unklar, und unklar bleibt stehen.
        match fs::symlink_metadata(path) {
            Ok(_) => Presence::Here,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Presence::Missing,
            Err(_) => Presence::Unknown,
        }
    }

    fn fixed_drive(&self, letter: char) -> bool {
        let root = wide(&format!("{letter}:\\"));
        // SAFETY: root ist nullterminiert und lebt während des Aufrufs.
        unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED }
    }
}

/// Ein offener Registry-Schlüssel. Wird beim Verlassen des Gültigkeitsbereichs geschlossen.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: der Schlüssel kommt aus RegOpenKeyExW und wird nur hier einmal geschlossen.
        // Ein Fehler beim Schließen ändert nichts mehr, der Griff ist in jedem Fall weg.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(root: HKEY, path: &str) -> Option<Key> {
        let path = wide(path);
        let mut key = HKEY::default();
        // SAFETY: path ist nullterminiert und lebt während des Aufrufs. key ist gültiger Speicher für das Ergebnis.
        let rc = unsafe { RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) };
        (rc == ERROR_SUCCESS).then_some(Key(key))
    }

    /// Namen der Unterschlüssel. Jeder Fehler außer „zu lang“ beendet die Liste, dann ist sie nicht vollständig.
    /// Das ist gewollt: Lieber ein Eintrag weniger als eine halbe Liste, die falsch wirkt.
    fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0..u32::MAX {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            // SAFETY: buf hat die Länge, die len nennt. Die optionalen Zeiger bleiben leer.
            let rc = unsafe {
                RegEnumKeyExW(self.0, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None)
            };
            if rc == ERROR_SUCCESS {
                names.push(String::from_utf16_lossy(&buf[..len as usize]));
            } else if rc != ERROR_MORE_DATA {
                break;
            }
        }
        names
    }

    /// Textwerte (Name, Inhalt). Andere Typen und zu große Werte werden übergangen.
    fn strings(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for index in 0..u32::MAX {
            let mut name = [0u16; 512];
            let mut name_len = name.len() as u32;
            let mut kind = 0u32;
            let mut data = vec![0u8; 32 * 1024];
            let mut data_len = data.len() as u32;
            // SAFETY: alle Zeiger zeigen auf Speicher, dessen Länge in den zugehörigen Zählern steht.
            let rc = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if rc == ERROR_SUCCESS && (kind == REG_SZ || kind == REG_EXPAND_SZ) {
                let title = String::from_utf16_lossy(&name[..name_len as usize]);
                out.push((title, decode(&data[..data_len as usize])));
            } else if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
                // Ende der Liste oder ein Fehler: weiter zählen hätte keinen Sinn, also hier aufhören.
                break;
            }
        }
        out
    }

    /// Ein Textwert, Standardwert mit leerem Namen.
    fn text(&self, name: &str) -> Option<String> {
        let name = wide(name);
        let mut kind = REG_VALUE_TYPE(0);
        let mut len = 0u32;
        // SAFETY: ohne Datenpuffer fragt Windows nur Typ und Länge ab.
        let rc =
            unsafe { RegQueryValueExW(self.0, PCWSTR(name.as_ptr()), None, Some(&mut kind), None, Some(&mut len)) };
        if rc != ERROR_SUCCESS || !(kind.0 == REG_SZ || kind.0 == REG_EXPAND_SZ) {
            return None;
        }
        let mut data = vec![0u8; len as usize];
        let mut got = len;
        // SAFETY: data hat genau die Länge, die Windows eben genannt hat.
        let rc = unsafe {
            RegQueryValueExW(
                self.0,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut got),
            )
        };
        (rc == ERROR_SUCCESS).then(|| decode(&data[..got as usize]))
    }

    /// Eine Zahl (DWORD).
    fn dword(&self, name: &str) -> Option<u32> {
        let name = wide(name);
        let mut kind = REG_VALUE_TYPE(0);
        let mut data = [0u8; 4];
        let mut len = 4u32;
        // SAFETY: data ist genau 4 Byte groß, len nennt diese Größe.
        let rc = unsafe {
            RegQueryValueExW(
                self.0,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut len),
            )
        };
        (rc == ERROR_SUCCESS && kind.0 == REG_DWORD && len == 4).then(|| u32::from_le_bytes(data))
    }
}

/// Windows-Text (UTF-16, little endian) in Rust-Text, ohne abschließende Nullen.
fn decode(bytes: &[u8]) -> String {
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    String::from_utf16_lossy(&units).trim_end_matches('\0').to_owned()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Liest nur die echte Registry. Jeder Windows-Rechner hat Dienste, und ein Schlüssel, den es nicht gibt, ist leer.
    #[test]
    fn the_registry_is_read_without_changes() {
        assert!(Key::open(HKEY_LOCAL_MACHINE, SERVICES).is_some_and(|key| !key.subkeys().is_empty()));
        assert!(Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\Nichts\Gibt\Es\Hier").is_none());
        // Jeder Fund muss Änderungen zum Entfernen haben, sonst wäre er nicht umkehrbar aufzuräumen.
        find(&Context::new(), &|finding| {
            assert!(matches!(&finding.plan, Plan::Changes(changes) if !changes.is_empty()));
        });
    }
}
