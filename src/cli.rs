//! The Cleaner im Terminal, für Server und Skripte: `scan`, `clean [--dry-run] [--yes] [--only ID]`, `history [undo LAUF]`.
//! Mit `--json` kommt die Ausgabe als JSON. Ohne `--yes` zeigt `clean` nur die Vorschau.

use cleaner_core::context::{self, Context};
use cleaner_core::finding::{Area, Finding, Report, Risk};
use cleaner_core::journal::{Journal, Run};
use cleaner_core::settings::Settings;
use cleaner_core::text::{Text, t};
use cleaner_core::{Progress, elevate, scan, schedule, sweep};
use serde::Serialize;
use std::process::ExitCode;
use std::sync::Mutex;

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Scan,
    Clean { dry_run: bool, yes: bool, only: Option<String> },
    Scheduled,
    History,
    Undo(u64),
    Help,
    Version,
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    json: bool,
    command: Command,
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut json = false;
    let mut words = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => return Ok(Args { json, command: Command::Help }),
            "-V" | "--version" => return Ok(Args { json, command: Command::Version }),
            _ => words.push(arg),
        }
    }
    let mut words = words.into_iter();
    let command = match words.next().as_deref() {
        None | Some("help") => Command::Help,
        Some("scan") => Command::Scan,
        Some("clean") => {
            let (mut dry_run, mut yes, mut only) = (false, false, None);
            while let Some(flag) = words.next() {
                match flag.as_str() {
                    // So ruft es der Zeitplan auf. Alles andere daneben wäre ein Versehen.
                    "--scheduled" if yes && !dry_run && only.is_none() && words.len() == 0 => {
                        return Ok(Args { json, command: Command::Scheduled });
                    }
                    "--dry-run" => dry_run = true,
                    "--yes" => yes = true,
                    "--only" => only = Some(words.next().ok_or("--only braucht eine Kennung")?),
                    other => return Err(format!("Unbekannt: {other}")),
                }
            }
            Command::Clean { dry_run, yes, only }
        }
        Some("history") => match words.next().as_deref() {
            None => Command::History,
            Some("undo") => {
                let run = words.next().ok_or("undo braucht die Laufnummer")?;
                Command::Undo(run.parse().map_err(|_| format!("Keine Laufnummer: {run}"))?)
            }
            Some(other) => return Err(format!("Unbekannt: {other}")),
        },
        Some(other) => return Err(format!("Unbekannt: {other}")),
    };
    Ok(Args { json, command })
}

const HELP: &str = "Aufruf: the-cleaner-cli [--json] BEFEHL

  scan                       alles suchen und auflisten
  clean [--dry-run]          Vorschau der angehakten Funde
  clean --yes                wirklich aufräumen (angehakt, oder mit --only ID)
  clean --only ID            nur diesen Fund
  clean --yes --scheduled    für den Zeitplan: nur, was sicher ist, ohne Ausgabe
  history                    die letzten Läufe
  history undo LAUF          einen Lauf zurückholen

Mit LANG=en_US.UTF-8 kommt alles auf Englisch.";

/// Die Ausgabe für `scan --json`. Ein Fund ist groß, daher nur das, was ein Skript braucht.
#[derive(Serialize)]
struct View<'a> {
    id: &'a str,
    area: Area,
    risk: Risk,
    title: &'a Text,
    bytes: u64,
    count: u64,
    ticked: bool,
    admin: bool,
    /// Programs that run right now and have to be closed first
    busy: Vec<&'a str>,
}

/// The programs in `busy` that really run
fn running<'a>(cx: &Context, finding: &'a Finding) -> Vec<&'a str> {
    finding.busy.iter().map(String::as_str).filter(|program| context::is_running(cx.running(), program)).collect()
}

/// The size, or for lists such as the history the number of entries
fn amount(finding: &Finding, german: bool) -> String {
    match (finding.bytes, finding.count) {
        (0, 0) => "?".to_owned(),
        (0, count) => format!("{count} {}", t("Einträge", "entries").get(german)),
        (bytes, _) => human(bytes),
    }
}

fn german() -> bool {
    !std::env::var("LANG").is_ok_and(|lang| lang.starts_with("en"))
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Byte", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} Byte") } else { format!("{size:.1} {}", UNITS[unit]) }
}

/// Sucht alles und sammelt die Funde ein.
fn find_all(cx: &Context, settings: &Settings) -> Vec<Finding> {
    let found = Mutex::new(Vec::new());
    let progress = Progress::new();
    scan(cx, &settings.wanted(), &progress, &|finding: Finding| {
        found.lock().unwrap_or_else(|e| e.into_inner()).push(finding);
    });
    let mut all = found.into_inner().unwrap_or_else(|e| e.into_inner());
    all.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.id.cmp(&b.id)));
    all
}

fn print_scan(cx: &Context, findings: &[Finding], json: bool, german: bool) -> Result<(), String> {
    if json {
        let views: Vec<View> = findings
            .iter()
            .map(|f| View {
                id: &f.id,
                area: f.area,
                risk: f.risk,
                title: &f.title,
                bytes: f.bytes,
                count: f.count,
                ticked: f.ticked,
                admin: f.admin,
                busy: running(cx, f),
            })
            .collect();
        println!("{}", serde_json::to_string(&views).map_err(|e| e.to_string())?);
        return Ok(());
    }
    for f in findings {
        let mark = if f.ticked { "[x]" } else { "[ ]" };
        let what = f.what.get(german);
        let busy = running(cx, f).join(", ");
        let first = t(&format!("  Erst schließen: {busy}"), &format!("  Close first: {busy}"));
        let first = if busy.is_empty() { "" } else { first.get(german) };
        println!("{mark} {:>10}  {}  {}  {what}{first}", amount(f, german), f.id, f.title.get(german));
    }
    let total: u64 = findings.iter().map(|f| f.bytes).sum();
    println!("{} Funde, {} insgesamt", findings.len(), human(total));
    Ok(())
}

fn print_report(report: &Report, json: bool, german: bool) -> Result<(), String> {
    if json {
        println!("{}", serde_json::to_string(report).map_err(|e| e.to_string())?);
        return Ok(());
    }
    for done in &report.done {
        println!("erledigt {}: {} in {} Einträgen", done.id, human(done.bytes), done.count);
    }
    for open in &report.open {
        println!("offen {}: {}", open.id, open.why.get(german));
    }
    Ok(())
}

fn run(args: Args) -> Result<(), String> {
    let cx = Context::new();
    let german = german();
    // Damaged or missing settings hold nothing up, the defaults apply.
    let settings = match Settings::file().map(|file| Settings::load(&file)) {
        Some(Err(_)) => Settings::unread(),
        loaded => loaded.and_then(Result::ok).unwrap_or_default(),
    };
    let search = || {
        if settings.keep_sites_lost {
            let why = t(
                "Die Einstellungen waren nicht lesbar, und mit ihnen die Liste der Seiten, deren Cookies bleiben. Cookies und Daten von Webseiten werden deshalb nicht angeboten, bis die Liste wieder gespeichert ist.",
                "The settings could not be read, and with them the list of sites whose cookies stay. Cookies and data of websites are therefore not offered until the list is saved again.",
            );
            eprintln!("{}", why.get(german));
        }
        find_all(&cx, &settings)
    };
    match args.command {
        Command::Help => println!("{HELP}"),
        Command::Version => println!("the-cleaner-cli {}", env!("CARGO_PKG_VERSION")),
        Command::Scan => {
            let findings = search();
            print_scan(&cx, &findings, args.json, german)?;
        }
        Command::Clean { dry_run, yes, only } => {
            let all = search();
            let chosen: Vec<Finding> = match &only {
                Some(id) => {
                    let picked: Vec<Finding> = all.into_iter().filter(|f| &f.id == id).collect();
                    // Eine unbekannte Kennung ist ein Fehler, sonst läuft ein Skript mit Exit-Code 0 ins Leere.
                    if picked.is_empty() {
                        let why = t(
                            &format!("Keine Kennung „{id}“ gefunden. Die Kennungen zeigt „scan“."),
                            &format!("No ID “{id}” found. “scan” lists the IDs."),
                        );
                        return Err(why.get(german).to_owned());
                    }
                    picked
                }
                None => all.into_iter().filter(|f| settings.ticked(f)).collect(),
            };
            if dry_run || !yes {
                print_scan(&cx, &chosen, args.json, german)?;
                if !dry_run {
                    println!("Nur die Vorschau. Mit --yes wirklich aufräumen.");
                }
                return Ok(());
            }
            let dir = Journal::default_dir(&cx).ok_or("Kein Ort für das Protokoll gefunden")?;
            let journal = Journal::new(dir, settings.log);
            let report = sweep(&chosen, &journal, &Progress::new());
            print_report(&report, args.json, german)?;
        }
        Command::Scheduled => {
            // Was offen blieb, steht im Verlauf. Irgendetwas ist immer gerade in Gebrauch, das ist kein Fehler.
            schedule::clean_up().map_err(|why| why.get(german).to_owned())?;
        }
        Command::History => {
            let dir = Journal::default_dir(&cx).ok_or("Kein Ort für das Protokoll gefunden")?;
            print_history(&Journal::new(dir, false).runs(), args.json)?;
        }
        Command::Undo(run) => {
            let dir = Journal::default_dir(&cx).ok_or("Kein Ort für das Protokoll gefunden")?;
            print_report(&Journal::new(dir, false).undo(run), args.json, german)?;
        }
    }
    Ok(())
}

fn print_history(runs: &[Run], json: bool) -> Result<(), String> {
    if json {
        println!("{}", serde_json::to_string(runs).map_err(|e| e.to_string())?);
        return Ok(());
    }
    for r in runs {
        println!("{} {} {:>10} {} Funde, {} umkehrbar", r.run, r.time, human(r.bytes), r.entries.len(), r.undoable);
    }
    Ok(())
}

fn main() -> ExitCode {
    cleaner_core::libraries::only_from_the_system();
    let words: Vec<String> = std::env::args().skip(1).collect();
    // Der Helfer mit Adminrechten ist dasselbe Programm. Vor allem anderen, siehe cleaner_core::elevate.
    if let Some(end) = elevate::start(&words) {
        return end;
    }
    let args = match parse(words) {
        Ok(args) => args,
        Err(problem) => {
            eprintln!("{problem}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_commands_parse() {
        assert_eq!(parse(words(&["scan", "--json"])).unwrap(), Args { json: true, command: Command::Scan });
        assert_eq!(
            parse(words(&["clean", "--dry-run"])).unwrap().command,
            Command::Clean { dry_run: true, yes: false, only: None }
        );
        assert_eq!(parse(words(&["history", "undo", "42"])).unwrap().command, Command::Undo(42));
        assert_eq!(parse(words(&["clean", "--yes", "--scheduled"])).unwrap().command, Command::Scheduled);
        assert!(parse(words(&["clean", "--scheduled"])).is_err() && parse(words(&["putzen"])).is_err());
        assert!(parse(words(&["clean", "--nein"])).is_err());
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!(human(512), "512 Byte");
        assert_eq!(human(1536), "1.5 KB");
        let mut finding = cleaner_core::demo::findings().remove(0);
        (finding.bytes, finding.count) = (0, 28);
        assert_eq!(amount(&finding, true), "28 Einträge", "a history is not nothing");
        (finding.bytes, finding.count) = (0, 0);
        assert_eq!(amount(&finding, true), "?");
    }
}
