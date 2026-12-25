//! Entscheidet, ob eine Befehlszeile auf ein Programm zeigt, das fehlt. Im Zweifel gilt: behalten. Nur wenn der Pfad
//! eindeutig zu lesen ist, auf einem festen Laufwerk liegt, nicht zu Windows gehört und trotzdem fehlt, ist es verwaist.

/// `Gone` nur bei belegtem Fehlen. Alles andere ist `Keep`, auch wenn wir es nicht sicher lesen können.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Gone,
    Keep,
}

/// Was die Prüfung vom System wissen muss. Im Programm das echte System, in Tests eine feste Liste.
pub trait Probe {
    /// Wert einer Umgebungsvariable ohne die %-Zeichen. `None`, wenn es sie nicht gibt.
    fn var(&self, name: &str) -> Option<String>;
    /// Gibt es unter diesem Pfad einen Eintrag (Datei, Ordner oder Verknüpfung, die selbst zählt)?
    fn exists(&self, path: &str) -> bool;
    /// Ist das Laufwerk mit diesem Buchstaben angeschlossen und fest eingebaut?
    fn fixed_drive(&self, letter: char) -> bool;
}

/// Prüft eine Befehlszeile aus der Registry, etwa `"C:\Program Files\App\app.exe" --start`.
pub fn judge(line: &str, probe: &dyn Probe) -> Verdict {
    let Some(raw) = program(line.trim()) else { return Verdict::Keep };
    let Some(path) = expand(raw, probe) else { return Verdict::Keep };
    // Nur ein Pfad mit Laufwerksbuchstaben. Relative Namen, UNC und \??\ sind nicht eindeutig.
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return Verdict::Keep;
    }
    let lower = path.to_ascii_lowercase();
    // rundll32 führt eine DLL aus, deren Name in der Zeile steht. Das ist nicht das Programm, also nie verwaist.
    if lower.contains("rundll32") {
        return Verdict::Keep;
    }
    // Alles unter %SystemRoot% gehört zu Windows. Ohne den Wert wissen wir es nicht, also behalten.
    match probe.var("SystemRoot") {
        Some(root) if !root.is_empty() && lower.starts_with(&root.to_ascii_lowercase()) => return Verdict::Keep,
        Some(_) => {}
        None => return Verdict::Keep,
    }
    if !probe.fixed_drive(char::from(bytes[0]).to_ascii_uppercase()) {
        return Verdict::Keep;
    }
    // Ein Eintrag, der nur als Verknüpfung oder Verweis da ist, zählt als vorhanden.
    if probe.exists(&path) { Verdict::Keep } else { Verdict::Gone }
}

/// Das Programm am Anfang der Zeile. In Anführungszeichen steht es zwischen den Zeichen. Ohne sie endet es bei der
/// ersten Stelle `.exe` vor einem Leerzeichen oder am Ende. Alles andere ist nicht eindeutig.
fn program(line: &str) -> Option<&str> {
    if let Some(quoted) = line.strip_prefix('"') {
        let end = quoted.find('"')?;
        let inside = &quoted[..end];
        return (!inside.is_empty()).then_some(inside);
    }
    // ASCII-Kleinbuchstaben ändern die Länge nicht, die Stelle passt also auch im Original.
    let lower = line.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(".exe") {
        let end = from + found + 4;
        if lower[end..].is_empty() || lower[end..].starts_with(char::is_whitespace) {
            return Some(&line[..end]);
        }
        from = end;
    }
    None
}

/// Ersetzt %NAME% durch den Wert. Eine unbekannte Variable oder ein offenes % machen den Pfad unlesbar.
fn expand(text: &str, probe: &dyn Probe) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after.find('%')?;
        let name = &after[..end];
        if name.is_empty() {
            return None;
        }
        out.push_str(&probe.var(name)?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    // Reste wie $VAR oder \SystemRoot sind mit dieser Prüfung nicht zu deuten.
    (!out.contains('$') && !out.starts_with('\\')).then_some(out)
}

/// Nur für Tests: dieselbe Frage an eine feste Liste statt an die Platte.
#[cfg(test)]
struct Fake {
    vars: Vec<(&'static str, &'static str)>,
    existing: Vec<&'static str>,
    fixed: Vec<char>,
}

#[cfg(test)]
impl Probe for Fake {
    fn var(&self, name: &str) -> Option<String> {
        self.vars.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| (*v).to_owned())
    }
    fn exists(&self, path: &str) -> bool {
        self.existing.iter().any(|p| p.eq_ignore_ascii_case(path))
    }
    fn fixed_drive(&self, letter: char) -> bool {
        self.fixed.contains(&letter)
    }
}

#[cfg(test)]
fn fake() -> Fake {
    Fake {
        vars: vec![("SystemRoot", r"C:\Windows"), ("ProgramFiles", r"C:\Program Files")],
        existing: vec![r"C:\Program Files\Here Tool\tool.exe"],
        fixed: vec!['C'],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_program_on_a_fixed_drive_is_gone() {
        let p = fake();
        assert_eq!(judge(r"C:\Program Files\Old App\app.exe", &p), Verdict::Gone);
        assert_eq!(judge(r#""C:\Program Files\Old App\app.exe" --start"#, &p), Verdict::Gone);
        assert_eq!(judge(r"%ProgramFiles%\Old App\app.exe -k x", &p), Verdict::Gone);
    }

    #[test]
    fn an_existing_program_is_kept() {
        let p = fake();
        assert_eq!(judge(r#""C:\Program Files\Here Tool\tool.exe" /s"#, &p), Verdict::Keep);
        assert_eq!(judge(r"%ProgramFiles%\Here Tool\tool.exe", &p), Verdict::Keep);
    }

    #[test]
    fn unclear_lines_are_kept() {
        let p = fake();
        assert_eq!(judge("notepad.exe", &p), Verdict::Keep, "relativer Name");
        assert_eq!(judge(r"rundll32 C:\x\a.dll,Start", &p), Verdict::Keep);
        assert_eq!(judge(r#""C:\Old\app.exe"#, &p), Verdict::Keep, "Anführungszeichen offen");
        assert_eq!(judge(r"%NoSuchVar%\app.exe", &p), Verdict::Keep, "Variable unbekannt");
        assert_eq!(judge(r"\??\C:\Old\app.exe", &p), Verdict::Keep);
        assert_eq!(judge(r"\\server\share\app.exe", &p), Verdict::Keep, "Netzwerk");
        assert_eq!(judge(r"C:\Old\script.cmd", &p), Verdict::Keep, "nur .exe ist eindeutig");
    }

    #[test]
    fn windows_own_and_detached_drives_are_kept() {
        let p = fake();
        assert_eq!(judge(r"C:\Windows\System32\gone.exe", &p), Verdict::Keep);
        assert_eq!(judge(r"D:\Old\app.exe", &p), Verdict::Keep, "Laufwerk nicht fest");
    }
}
