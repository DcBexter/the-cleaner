//! The command line. One table says which commands and options there are, and the help, the completions for four shells
//! and the man page come from it.

use crate::say::t;
use cleaner_core::Area;
use cleaner_core::schedule::Every;
use std::fmt::Write;

/// What there is to do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Do {
    /// The view with the keys
    #[default]
    View,
    Scan,
    Clean,
    Orphans,
    /// The drives, or what is in this one or in a folder
    Space(Option<String>),
    Background,
    Switch(String, bool),
    Programs,
    Remove(String),
    Speed,
    History,
    Undo(u64),
    Clear,
    Schedule,
    SetSchedule(Option<Every>),
    Rules,
    RulesList,
    RulesUpdate,
    Update,
    Completions(Shell),
    Man,
    Help(Option<&'static Command>),
    Version,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    Pwsh,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub what: Do,
    pub json: bool,
    pub demo: bool,
    pub yes: bool,
    pub dry_run: bool,
    pub scheduled: bool,
    pub long: bool,
    pub leftovers: bool,
    pub advised: bool,
    pub files: bool,
    pub duplicates: bool,
    /// So many lines, `None` when nobody said
    pub lines: Option<usize>,
    pub only: Vec<String>,
    pub area: Option<Area>,
}

type Both = (&'static str, &'static str);

#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    pub name: &'static str,
    /// What may follow, for the help
    usage: Both,
    /// The first word that may follow, for the completions
    words: &'static [&'static str],
    options: &'static [&'static str],
    what: Both,
}

#[rustfmt::skip]
pub const COMMANDS: &[Command] = &[
    Command { name: "scan", usage: ("", ""), words: &[], options: &["--area", "--long"],
        what: ("Alles suchen und auflisten. Ändert nichts.", "Search for everything and list it. Changes nothing.") },
    Command { name: "clean", usage: ("", ""), words: &[], options: &["--yes", "--dry-run", "--only", "--scheduled", "--long"],
        what: ("Aufräumen, was angehakt ist, nach einer Rückfrage. Spuren und Heikles nur mit --only.",
            "Clean up what is ticked, after a question. Traces and touchy things only with --only.") },
    Command { name: "orphans", usage: ("", ""), words: &[], options: &["--long"],
        what: ("Nur Verwaistes auflisten: Einträge, deren Programm es nicht mehr gibt.",
            "List only orphans: entries whose program no longer exists.") },
    Command { name: "space", usage: ("[ORDNER]", "[FOLDER]"), words: &[], options: &["--lines", "--files", "--duplicates"],
        what: ("Was den Platz belegt: die Laufwerke, oder das Größte in einem Laufwerk oder Ordner. Ändert nichts.",
            "What takes up the space: the drives, or the largest in a drive or folder. Changes nothing.") },
    Command { name: "background", usage: ("[on|off KENNUNG]", "[on|off ID]"), words: &["on", "off"], options: &["--advised", "--long"],
        what: ("Was von selbst startet und was es verbraucht, oder einen Eintrag ein- und ausschalten.",
            "What starts by itself and what it uses, or switch an entry on or off.") },
    Command { name: "programs", usage: ("[remove KENNUNG]", "[remove ID]"), words: &["remove"], options: &["--yes", "--leftovers", "--long"],
        what: ("Installierte Programme, oder eines entfernen und danach nach Resten suchen.",
            "Installed programs, or remove one and then look for leftovers.") },
    Command { name: "speed", usage: ("", ""), words: &[], options: &[],
        what: ("Was den Computer belegbar bremst.", "What provably slows the computer down.") },
    Command { name: "history", usage: ("[undo LAUF | clear]", "[undo RUN | clear]"), words: &["undo", "clear"], options: &["--yes", "--long"],
        what: ("Die Läufe der letzten 90 Tage, einen zurückholen oder den Verlauf leeren.",
            "The runs of the last 90 days, undo one, or empty the history.") },
    Command { name: "schedule", usage: ("[weekly|monthly|off]", "[weekly|monthly|off]"), words: &["weekly", "monthly", "off"], options: &[],
        what: ("Von selbst aufräumen: nur Sicheres, ohne Adminrechte.", "Clean up by itself: only what is safe, without administrator rights.") },
    Command { name: "rules", usage: ("[list|update]", "[list|update]"), words: &["list", "update"], options: &[],
        what: ("Stand der Winapp2-Regeln, die passenden auflisten oder eine neuere Liste holen.",
            "State of the Winapp2 rules, list those that fit, or fetch a newer list.") },
    Command { name: "update", usage: ("", ""), words: &[], options: &["--dry-run"],
        what: ("Die neueste Version installieren. Mit --dry-run nur nachsehen.", "Install the newest version. With --dry-run only look.") },
    Command { name: "completions", usage: ("bash|zsh|fish|powershell", "bash|zsh|fish|powershell"), words: &["bash", "zsh", "fish", "powershell"], options: &[],
        what: ("Vervollständigung mit der Tabulatortaste für diese Shell ausgeben.", "Print the completion with the Tab key for this shell.") },
    Command { name: "man", usage: ("", ""), words: &[], options: &[],
        what: ("Die Handbuchseite ausgeben (man-Format).", "Print the manual page (man format).") },
];

/// Name, what follows it, and what it does.
type Opt = (&'static str, Both, Both);

const OPTIONS: &[Opt] = &[
    ("--yes", ("", ""), ("Nicht nachfragen", "Do not ask")),
    ("--dry-run", ("", ""), ("Nur zeigen, was geschähe", "Only show what would happen")),
    (
        "--only",
        ("KENNUNG", "ID"),
        (
            "Nur diesen Fund, auch Spuren und Heikles, mehrfach möglich. Leerzeichen, * und # in '…'",
            "Only this finding, traces and touchy ones too, can be repeated. Spaces, * and # in '…'",
        ),
    ),
    (
        "--scheduled",
        ("", ""),
        (
            "Für den Zeitplan: nur Sicheres, ohne Fragen und Ausgabe, holt vorher neue Regeln",
            "For the schedule: only what is safe, no questions, no output, fetches new rules first",
        ),
    ),
    (
        "--area",
        ("BEREICH", "AREA"),
        ("Nur programs, system, developer, traces oder orphans", "Only programs, system, developer, traces or orphans"),
    ),
    ("--long", ("", ""), ("Mit Erklärung und Ort", "With explanation and place")),
    (
        "--leftovers",
        ("", ""),
        (
            "Mit --yes auch die Reste in den Papierkorb. Später findet sie niemand mehr",
            "With --yes the leftovers go to the recycle bin too. Nobody finds them later",
        ),
    ),
    ("--lines", ("ZAHL", "NUMBER"), ("So viele Zeilen, sonst 20", "So many lines, otherwise 20")),
    ("--files", ("", ""), ("Die größten Dateien aus allen Ordnern darin", "The largest files of all folders in it")),
    ("--duplicates", ("", ""), ("Dateien ab 1 MB mit gleichem Inhalt", "Files of 1 MB and more with the same content")),
    ("--advised", ("", ""), ("Nur was von selbst startet und aus kann", "Only what starts by itself and can be off")),
];

/// These go with every command.
const EVERYWHERE: &[Opt] = &[
    ("--json", ("", ""), ("Ausgabe als JSON, feste Form", "Output as JSON, in a fixed form")),
    ("--demo", ("", ""), ("Erfundene Beispieldaten, ändert nie etwas", "Invented sample data, never changes anything")),
    (
        "--help",
        ("", ""),
        ("Diese Hilfe, hinter einem Befehl die zu ihm", "This help, after a command the one about it"),
    ),
    ("--version", ("", ""), ("Die Version", "The version")),
];

const ENDS: &[(u8, Both)] = &[
    (0, ("alles erledigt", "everything done")),
    (1, ("nicht möglich oder abgelehnt", "not possible or declined")),
    (2, ("Befehl falsch geschrieben", "wrong command line")),
    (3, ("einiges blieb offen, die Gründe stehen dabei", "some of it stayed open, with the reasons")),
];

/// The names under which the shells know the program: `the-cleaner` by way of `launcher.rs`.
const NAMES: [&str; 2] = ["the-cleaner", "the-cleaner-cli"];

fn both(text: Both) -> &'static str {
    t(text.0, text.1)
}

fn unknown(word: &str) -> String {
    format!("{} {word}", t("Unbekannt:", "Unknown:"))
}

pub fn area(name: &str) -> Option<Area> {
    let all = [Area::Programs, Area::System, Area::Developer, Area::Traces, Area::Orphans];
    all.into_iter().find(|area| format!("{area:?}").eq_ignore_ascii_case(name))
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args::default();
    let (mut words, mut given, mut help) = (Vec::new(), Vec::new(), false);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        // `--only=ID` as well as `--only ID`
        let (name, mut value) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name.to_owned(), Some(value.to_owned())),
            _ => (arg, None),
        };
        let mut need = |value: &mut Option<String>| {
            let text = value.take().or_else(|| args.next()).filter(|text| !text.is_empty());
            text.ok_or_else(|| format!("{name} {}", t("braucht eine Angabe dahinter.", "needs something after it.")))
        };
        match name.as_str() {
            "-h" | "--help" => help = true,
            "-V" | "--version" => out.what = Do::Version,
            "--json" => out.json = true,
            "--demo" => out.demo = true,
            "-y" | "--yes" => (out.yes, _) = (true, given.push("--yes")),
            // the same letter as in Platzwart, and `space` never deletes anything
            "--lines" | "-n" if name == "--lines" || words.first().is_some_and(|word| word == "space") => {
                let text = need(&mut value)?;
                out.lines = Some(text.parse().ok().filter(|&lines| lines > 0).ok_or_else(|| unknown(&text))?);
                given.push("--lines");
            }
            "--files" => (out.files, _) = (true, given.push("--files")),
            "--duplicates" => (out.duplicates, _) = (true, given.push("--duplicates")),
            "-n" | "--dry-run" => (out.dry_run, _) = (true, given.push("--dry-run")),
            "-l" | "--long" => (out.long, _) = (true, given.push("--long")),
            "--scheduled" => (out.scheduled, _) = (true, given.push("--scheduled")),
            "--leftovers" => (out.leftovers, _) = (true, given.push("--leftovers")),
            "--advised" => (out.advised, _) = (true, given.push("--advised")),
            "--only" => {
                out.only.push(need(&mut value)?);
                given.push("--only");
            }
            "--area" => {
                let text = need(&mut value)?;
                out.area = Some(area(&text).ok_or_else(|| unknown(&text))?);
                given.push("--area");
            }
            _ if name.starts_with('-') => return Err(unknown(&name)),
            _ => words.push(name.clone()),
        }
        if value.is_some() {
            return Err(unknown(&format!("{name}=")));
        }
    }
    if out.what == Do::Version {
        return Ok(out);
    }
    let mut words = words.into_iter();
    let first = words.next();
    let named = |word: &str| COMMANDS.iter().find(|command| command.name == word);
    if first.as_deref() == Some("help") {
        let about = words.next().map(|word| named(&word).ok_or_else(|| unknown(&word))).transpose()?;
        out.what = Do::Help(about);
        return Ok(out);
    }
    let command = first.map(|word| named(&word).ok_or_else(|| unknown(&word))).transpose()?;
    if help {
        out.what = Do::Help(command);
        return Ok(out);
    }
    if let Some(option) = given.iter().find(|name| command.is_none_or(|command| !command.options.contains(name))) {
        let text = t("{} geht hier nicht.", "{} does not work here.");
        return Err(text.replace("{}", option));
    }
    let Some(command) = command else {
        if out.json {
            return Err(t("--json braucht einen Befehl.", "--json needs a command.").into());
        }
        return Ok(out);
    };
    let word = words.next();
    let mut after = |what: Both| {
        let missing = || format!("{} {}", t("Es fehlt:", "Missing:"), both(what));
        words.next().filter(|word| !word.is_empty()).ok_or_else(missing)
    };
    let id = ("die Kennung", "the ID");
    // The rest of an ID that the shell has taken apart
    let stray = |word: &str| {
        if given.contains(&"--only") || matches!(command.name, "background" | "programs") {
            let quotes = t(
                "Eine Kennung mit Leerzeichen, * oder # braucht Anführungszeichen.",
                "An ID with spaces, * or # needs quotes.",
            );
            return format!("{}\n{quotes}", unknown(word));
        }
        unknown(word)
    };
    out.what = match (command.name, word.as_deref()) {
        ("scan", None) => Do::Scan,
        ("clean", None) => Do::Clean,
        ("orphans", None) => Do::Orphans,
        ("space", folder) => Do::Space(folder.map(str::to_owned)),
        ("background", None) => Do::Background,
        ("background", Some(way @ ("on" | "off"))) => Do::Switch(after(id)?, way == "on"),
        ("programs", None) => Do::Programs,
        ("programs", Some("remove")) => Do::Remove(after(id)?),
        ("speed", None) => Do::Speed,
        ("history", None) => Do::History,
        ("history", Some("undo")) => {
            let run = after(("die Nummer des Laufs", "the number of the run"))?;
            Do::Undo(run.parse().map_err(|_| unknown(&run))?)
        }
        ("history", Some("clear")) => Do::Clear,
        ("schedule", None) => Do::Schedule,
        ("schedule", Some("weekly")) => Do::SetSchedule(Some(Every::Week)),
        ("schedule", Some("monthly")) => Do::SetSchedule(Some(Every::Month)),
        ("schedule", Some("off")) => Do::SetSchedule(None),
        ("rules", None) => Do::Rules,
        ("rules", Some("list")) => Do::RulesList,
        ("rules", Some("update")) => Do::RulesUpdate,
        ("update", None) => Do::Update,
        ("completions", Some("bash")) => Do::Completions(Shell::Bash),
        ("completions", Some("zsh")) => Do::Completions(Shell::Zsh),
        ("completions", Some("fish")) => Do::Completions(Shell::Fish),
        ("completions", Some("powershell" | "pwsh")) => Do::Completions(Shell::Pwsh),
        ("man", None) => Do::Man,
        (_, Some(word)) => return Err(stray(word)),
        (_, None) => return Err(format!("{} {}", t("Es fehlt:", "Missing:"), both(command.usage))),
    };
    if let Some(word) = words.next() {
        return Err(stray(&word));
    }
    if out.what == Do::Space(None) && !given.is_empty() {
        return Err(t("Dafür fehlt der Ordner.", "The folder for this is missing.").into());
    }
    if out.files && out.duplicates {
        return Err(t(
            "--files und --duplicates gehen nicht zusammen.",
            "--files and --duplicates do not go together.",
        )
        .into());
    }
    if out.scheduled && !out.only.is_empty() {
        return Err(
            t("--scheduled und --only gehen nicht zusammen.", "--scheduled and --only do not go together.").into()
        );
    }
    Ok(out)
}

fn option_line(&(name, value, what): &Opt) -> String {
    let short = match name {
        "--yes" => "-y, ",
        "--dry-run" | "--lines" => "-n, ",
        "--long" => "-l, ",
        "--help" => "-h, ",
        "--version" => "-V, ",
        _ => "    ",
    };
    format!("  {short}{:<18} {}\n", format!("{name} {}", both(value)), both(what))
}

pub fn help(about: Option<&Command>) -> String {
    let mut out = String::new();
    if let Some(command) = about {
        let call = format!("{} {}", command.name, both(command.usage));
        let _ = writeln!(out, "{}: the-cleaner-cli {}\n", t("Aufruf", "Usage"), call.trim_end());
        let _ = writeln!(out, "{}\n", both(command.what));
        let own = OPTIONS.iter().filter(|option| command.options.contains(&option.0));
        own.chain(EVERYWHERE).for_each(|option| out += &option_line(option));
        return out.trim_end().to_owned();
    }
    out += t(
        "Räumt den Computer auf und erklärt vorher, was weg kann und warum.

Aufruf: the-cleaner-cli                       die Ansicht mit den Tasten, ? hilft
        the-cleaner-cli [Optionen] BEFEHL

Befehle:
",
        "Cleans up your computer and explains first what can go and why.

Usage: the-cleaner-cli                       the view with the keys, ? helps
       the-cleaner-cli [options] COMMAND

Commands:
",
    );
    for command in COMMANDS {
        let call = format!("{} {}", command.name, both(command.usage));
        let _ = writeln!(out, "  {}\n      {}", call.trim_end(), both(command.what));
    }
    let _ = writeln!(out, "\n{}:", t("Optionen", "Options"));
    OPTIONS.iter().chain(EVERYWHERE).for_each(|option| out += &option_line(option));
    let _ = writeln!(out, "\n{}:", t("Rückgabewert", "Exit code"));
    ENDS.iter().for_each(|(code, what)| _ = writeln!(out, "  {code}  {}", both(*what)));
    out += t(
        "\nOhne Farben: NO_COLOR=1. Die Sprache kommt vom System oder aus den Einstellungen.",
        "\nWithout colours: NO_COLOR=1. The language comes from the system or from the settings.",
    );
    out
}

/// Every word that can follow a command, or that can come first.
fn follows(command: Option<&Command>) -> String {
    let everywhere = EVERYWHERE.iter().map(|option| option.0);
    match command {
        None => COMMANDS.iter().map(|command| command.name).chain(everywhere).collect::<Vec<_>>().join(" "),
        Some(command) => {
            let own = command.words.iter().chain(command.options).copied();
            own.chain(everywhere).collect::<Vec<_>>().join(" ")
        }
    }
}

const BASH: &str = r#"_the_cleaner() {
    local word command=
    for word in "${COMP_WORDS[@]:1:COMP_CWORD-1}"; do
        [[ $word != -* ]] && { command=$word; break; }
    done
    case $command in
@        {command}) word="{words}" ;;
        *) word= ;;
    esac
    COMPREPLY=($(compgen -W "$word" -- "${COMP_WORDS[COMP_CWORD]}"))
}
complete -F _the_cleaner {names}"#;

// Works from `source <(…)` as well as from a file `_the_cleaner` in the fpath.
const ZSH: &str = r#"#compdef {names}
_the_cleaner() {
    local word command=
    for word in ${words[2,CURRENT-1]}; do
        [[ $word != -* ]] && { command=$word; break; }
    done
    case $command in
@        {command}) compadd -- {words} ;;
    esac
}
if [[ $funcstack[1] == _the_cleaner ]]; then _the_cleaner "$@"; else compdef _the_cleaner {names}; fi"#;

const POWERSHELL: &str = r#"Register-ArgumentCompleter -Native -CommandName {names} -ScriptBlock {
    param($word, $line, $at)
    $before = $line.CommandElements | Select-Object -Skip 1 | Where-Object { $_.Extent.EndOffset -lt $at }
    $command = $before | ForEach-Object { "$_" } | Where-Object { $_ -notlike '-*' } | Select-Object -First 1
    $words = switch ("$command") {
@        '{command}' { '{words}' }
    }
    -split $words | Where-Object { $_ -like "$word*" } | ForEach-Object {
        [System.Management.Automation.CompletionResult]::new($_)
    }
}"#;

pub fn completions(shell: Shell) -> String {
    let (pattern, names, nothing) = match shell {
        Shell::Bash => (BASH, NAMES.join(" "), "''"),
        Shell::Zsh => (ZSH, NAMES.join(" "), "''"),
        Shell::Pwsh => (POWERSHELL, NAMES.join(", "), ""),
        Shell::Fish => return fish(),
    };
    let mut out = String::new();
    for line in pattern.replace("{names}", &names).lines() {
        // The line with the mark stands once for each command, and for none.
        let Some(line) = line.strip_prefix('@') else {
            let _ = writeln!(out, "{line}");
            continue;
        };
        let mut one = |name, command| {
            let _ = writeln!(out, "{}", line.replace("{command}", name).replace("{words}", &follows(command)));
        };
        one(nothing, None);
        COMMANDS.iter().for_each(|command| one(command.name, Some(command)));
    }
    out.trim_end().to_owned()
}

fn fish() -> String {
    let mut out = String::new();
    let quoted = |text: &str| format!("'{}'", text.replace('\\', r"\\").replace('\'', r"\'"));
    for name in NAMES {
        let _ = writeln!(out, "complete -c {name} -f");
        let option = |out: &mut String, when: &str, option: &Opt| {
            let more = if option.1.0.is_empty() { "" } else { " -x" };
            let what = quoted(both(option.2));
            let _ = writeln!(out, "complete -c {name}{when} -l {}{more} -d {what}", &option.0[2..]);
        };
        EVERYWHERE.iter().for_each(|one| option(&mut out, "", one));
        for command in COMMANDS {
            let what = quoted(both(command.what));
            let _ = writeln!(out, "complete -c {name} -n __fish_use_subcommand -a {} -d {what}", command.name);
            let when = format!(" -n '__fish_seen_subcommand_from {}'", command.name);
            if !command.words.is_empty() {
                let _ = writeln!(out, "complete -c {name}{when} -a '{}'", command.words.join(" "));
            }
            let own = OPTIONS.iter().filter(|one| command.options.contains(&one.0));
            own.for_each(|one| option(&mut out, &when, one));
        }
    }
    out.trim_end().to_owned()
}

pub fn man() -> String {
    // A minus would become a hyphen, and a backslash starts a command.
    let safe = |text: &str| text.replace('\\', r"\e").replace('-', r"\-");
    let mut out = String::from(".TH THE\\-CLEANER\\-CLI 1 \"\" \"The Cleaner ");
    let _ = writeln!(out, "{}\"", env!("CARGO_PKG_VERSION"));
    let about = t(
        "räumt den Computer auf und erklärt vorher, was weg kann und warum",
        "cleans up your computer and explains first what can go and why",
    );
    let _ = writeln!(out, ".SH NAME\nthe\\-cleaner\\-cli \\- {}", safe(about));
    let _ = writeln!(out, ".SH {}\n.B the\\-cleaner\\-cli", t("ÜBERSICHT", "SYNOPSIS"));
    let _ = writeln!(out, "[\\fI{}\\fR]", t("Optionen\\fR] [\\fIBefehl", "options\\fR] [\\fIcommand"));
    let _ = writeln!(out, ".SH {}", t("BEFEHLE", "COMMANDS"));
    let _ = writeln!(out, "{}", t("Ohne Befehl öffnet sich die Ansicht.", "Without a command the view opens."));
    for command in COMMANDS {
        let _ =
            writeln!(out, ".TP\n\\fB{}\\fR {}\n{}", command.name, safe(both(command.usage)), safe(both(command.what)));
    }
    let _ = writeln!(out, ".SH {}", t("OPTIONEN", "OPTIONS"));
    for (name, value, what) in OPTIONS.iter().chain(EVERYWHERE) {
        let _ = writeln!(out, ".TP\n\\fB{}\\fR \\fI{}\\fR\n{}", safe(name), both(*value), safe(both(*what)));
    }
    let _ = writeln!(out, ".SH {}", t("RÜCKGABEWERT", "EXIT STATUS"));
    ENDS.iter().for_each(|(code, what)| _ = writeln!(out, ".TP\n{code}\n{}", safe(both(*what))));
    let _ = write!(out, ".SH {}\n{}", t("QUELLTEXT", "SOURCE"), safe(env!("CARGO_PKG_REPOSITORY")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(line: &str) -> Result<Args, String> {
        parse(line.split_whitespace().map(str::to_owned))
    }

    fn what(line: &str) -> Do {
        ask(line).unwrap_or_else(|why| panic!("{line}: {why}")).what
    }

    #[test]
    fn every_command_is_understood() {
        assert_eq!(ask(""), Ok(Args::default()));
        assert_eq!(ask("--demo"), Ok(Args { demo: true, ..Args::default() }));
        assert_eq!(what("--json scan --area traces"), Do::Scan);
        assert_eq!(what("background off background:task:x"), Do::Switch("background:task:x".into(), false));
        assert_eq!(what("programs remove a --yes --leftovers"), Do::Remove("a".into()));
        assert_eq!((what("history undo 42"), what("history clear")), (Do::Undo(42), Do::Clear));
        assert_eq!((what("schedule off"), what("schedule")), (Do::SetSchedule(None), Do::Schedule));
        let args = ask("space D: -n 5 --files").unwrap();
        assert_eq!(
            (args.what, args.lines, args.files, args.dry_run),
            (Do::Space(Some("D:".into())), Some(5), true, false)
        );
        assert_eq!((what("space"), ask("clean -n").unwrap().dry_run), (Do::Space(None), true));
        assert_eq!((what("rules update"), what("update --dry-run")), (Do::RulesUpdate, Do::Update));
        assert_eq!(what("completions fish"), Do::Completions(Shell::Fish));
        assert_eq!(
            (what("clean --help"), what("help clean")),
            (Do::Help(Some(&COMMANDS[1])), Do::Help(Some(&COMMANDS[1])))
        );
        assert_eq!((what("--help"), what("clean -V")), (Do::Help(None), Do::Version));
        // what `schedule` writes into the system
        let args = ask("clean --yes --scheduled").unwrap();
        assert!(args.yes && args.scheduled && args.what == Do::Clean);
    }

    #[test]
    fn ids_may_hold_anything() {
        let words = ["clean", "--only", "winapp2:7-Zip *#temp", "--only=own:a=b"].map(str::to_owned);
        assert_eq!(parse(words).unwrap().only, ["winapp2:7-Zip *#temp", "own:a=b"]);
        // copied without quotes
        for line in
            ["clean --only winapp2:7-Zip *#temp", "background off background:task:My task", "programs remove a b"]
        {
            let why = ask(line).unwrap_err();
            assert!(why.contains("Anführungszeichen"), "{why}");
        }
        assert!(!ask("scan extra").unwrap_err().contains("Anführungszeichen"));
    }

    /// A misspelt option must never lead to more being deleted than was meant.
    #[test]
    fn what_is_not_understood_is_refused() {
        for wrong in [
            "putzen",
            "clean --nein",
            "clean --only",
            "clean --only=",
            "scan --yes",
            "scan extra",
            "--only a",
            "--json",
            "--yes",
            "history undo",
            "history undo x",
            "history undo 1 2",
            "schedule daily",
            "background on",
            "background x",
            "programs remove",
            "scan --area x",
            "completions",
            "completions tcsh",
            "clean --yes=no",
            "clean --scheduled --only a",
            "speed --long",
            "space a b",
            "space a -n",
            "space a -n 0",
            "space --files",
            "space a --files --duplicates",
            "space a --yes",
            "scan --files",
            "help putzen",
        ] {
            assert!(ask(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn help_completions_and_man_name_every_command() {
        let shells = [Shell::Bash, Shell::Zsh, Shell::Fish, Shell::Pwsh].map(completions);
        for text in shells.iter().chain([&help(None), &man()]) {
            for command in COMMANDS {
                assert!(text.contains(command.name), "{} is missing in\n{text}", command.name);
            }
            assert!(!text.contains('{') || !text.contains("{words}") && !text.contains("{names}"));
        }
        for command in COMMANDS {
            for option in command.options {
                assert!(help(Some(command)).contains(option) && OPTIONS.iter().any(|known| known.0 == *option));
            }
        }
        assert!(help(None).lines().all(|line| line.chars().count() <= 120));
    }
}
