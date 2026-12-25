//! A timer of systemd in the profile of the user, which runs only while he is signed in. Without systemd a line in his
//! crontab. Neither has more rights than he has.

use super::{ARGS, Every};
use crate::context::Context;
use crate::journal;
use crate::run::{self, Limits, Output};
use crate::text::{Text, t};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const SERVICE: &str = "the-cleaner.service";
const TIMER: &str = "the-cleaner.timer";
/// The end of our line in the crontab
const MARK: &str = " # the-cleaner";
const WEEK: (&str, &str) = ("Mon 12:00", "0 12 * * 1 ");
const MONTH: (&str, &str) = ("*-*-01 12:00", "0 12 1 * * ");

pub(super) fn current(program: &Path) -> Option<Every> {
    let cx = Context::new();
    units(&cx).and_then(|units| timer_of(&units, program)).or_else(|| line_of(&crontab().ok()??, program))
}

pub(super) fn set(program: &Path, every: Every) -> Result<(), Text> {
    // systemd takes no program with one of these in its path.
    let text = program.to_str().filter(|text| !text.contains(|c: char| c.is_control() || "\"'\\".contains(c)));
    let text = text.ok_or_else(|| t("Dieser Pfad geht nicht im Zeitplan", "This path does not work in a schedule"))?;
    let cx = Context::new();
    if let Some(units) = units(&cx).filter(|_| systemctl(&["show", "--property=Version"]).is_ok()) {
        // Only one of the two, otherwise it would run twice.
        remove_line(&cx)?;
        return set_timer(&units, text, every);
    }
    let Some(old) = crontab()? else {
        return Err(t(
            "Hier gibt es für Sie weder systemd noch cron",
            "There is neither systemd nor cron for you here",
        ));
    };
    if let Some(units) = units(&cx) {
        remove_timer(&units)?;
    }
    write_crontab(&cx, &format!("{}{}", without_line(&old), line(text, every)))
}

pub(super) fn remove() -> Result<(), Text> {
    let cx = Context::new();
    if let Some(units) = units(&cx) {
        remove_timer(&units)?;
    }
    remove_line(&cx)
}

fn failed(error: std::io::Error) -> Text {
    Text::same(error.to_string())
}

fn start(program: &str, args: &[&str]) -> Result<Output, Text> {
    let limits = Limits { timeout: Duration::from_secs(30), max_output: MAX_CRONTAB };
    run::run(Path::new(program), args, limits, &AtomicBool::new(false)).map_err(|e| Text::same(e.to_string()))
}

// systemd

fn systemctl(args: &[&str]) -> Result<(), Text> {
    let args: Vec<&str> = ["--user", "--quiet"].iter().chain(args).copied().collect();
    if start("/usr/bin/systemctl", &args)?.success() {
        return Ok(());
    }
    Err(t("systemctl meldete einen Fehler", "systemctl reported an error"))
}

/// Where a user keeps his own units. `None` when the computer does not run with systemd.
fn units(cx: &Context) -> Option<PathBuf> {
    if !Path::new("/run/systemd/system").is_dir() {
        return None;
    }
    let config = match cx.var("XDG_CONFIG_HOME") {
        Some(config) => PathBuf::from(config),
        None => Path::new(&cx.var("HOME")?).join(".config"),
    };
    config.is_absolute().then(|| config.join("systemd/user"))
}

/// Reads the files instead of asking `systemctl`, that is at once. The link is what makes a timer start.
fn timer_of(units: &Path, program: &Path) -> Option<Every> {
    std::fs::symlink_metadata(units.join("timers.target.wants").join(TIMER)).ok()?;
    let service = std::fs::read_to_string(units.join(SERVICE)).ok()?;
    if !service.contains(&format!("\n{}\n", exec(program.to_str()?))) {
        return None;
    }
    let timer = std::fs::read_to_string(units.join(TIMER)).ok()?;
    let when = timer.lines().find_map(|line| line.strip_prefix("OnCalendar="))?;
    [(WEEK.0, Every::Week), (MONTH.0, Every::Month)].into_iter().find(|(text, _)| *text == when).map(|(_, every)| every)
}

fn set_timer(units: &Path, program: &str, every: Every) -> Result<(), Text> {
    let when = if every == Every::Week { WEEK.0 } else { MONTH.0 };
    journal::replace_file(&units.join(SERVICE), service(program).as_bytes()).map_err(failed)?;
    journal::replace_file(&units.join(TIMER), timer(when).as_bytes()).map_err(failed)?;
    // `restart`, so a timer that runs already takes over the new time.
    let done = systemctl(&["daemon-reload"])
        .and_then(|()| systemctl(&["enable", TIMER]))
        .and_then(|()| systemctl(&["restart", TIMER]));
    done.inspect_err(|_| {
        // Half a schedule is none.
        let _ = remove_timer(units);
    })
}

fn remove_timer(units: &Path) -> Result<(), Text> {
    let files = [units.join(TIMER), units.join(SERVICE)];
    let link = units.join("timers.target.wants").join(TIMER);
    if files.iter().chain([&link]).all(|file| std::fs::symlink_metadata(file).is_err()) {
        return Ok(());
    }
    // Without a running systemd of the user the files are all there is, and they go below. What is left of the link
    // then goes too, it would lead nowhere.
    let _ = systemctl(&["disable", "--now", TIMER]);
    for file in files.iter().chain([&link]) {
        journal::drop_file(file).map_err(failed)?;
    }
    let _ = systemctl(&["daemon-reload"]);
    Ok(())
}

/// The `:` in front leaves `$` alone, and the quotes have to go around it. `%` would be a specifier of systemd.
fn exec(program: &str) -> String {
    format!("ExecStart=\":{}\" {ARGS}", program.replace('%', "%%"))
}

// ponytail: On battery this run is left out and the next one comes at the next date. Trying again until the cable is
// in would need a unit that fails and restarts.
fn service(program: &str) -> String {
    let path = program.replace('%', "%%");
    format!(
        "[Unit]\nDescription=The Cleaner\nConditionACPower=true\nConditionFileIsExecutable={path}\n\n\
         [Service]\nType=oneshot\n{}\nTimeoutStartSec=1h\nNice=19\nIOSchedulingClass=idle\n",
        exec(program)
    )
}

fn timer(when: &str) -> String {
    format!(
        "[Unit]\nDescription=The Cleaner\n\n[Timer]\nOnCalendar={when}\nPersistent=true\nAccuracySec=10min\n\n\
         [Install]\nWantedBy=timers.target\n"
    )
}

// cron

const CRONTAB: &str = "/usr/bin/crontab";
/// More is refused: written back cut off, the rest would be lost.
const MAX_CRONTAB: usize = 1024 * 1024;

/// The whole crontab, empty when the user has none. `None` when there is no cron.
fn crontab() -> Result<Option<String>, Text> {
    if !Path::new(CRONTAB).is_file() {
        return Ok(None);
    }
    let out = start(CRONTAB, &["-l"])?;
    let strange = out.stdout.len() >= MAX_CRONTAB || out.stdout.contains(char::REPLACEMENT_CHARACTER);
    match out.code {
        Some(0) if !strange => Ok(Some(out.stdout)),
        // What every cron answers when the user has none yet
        // ponytail: other errors have the same number, only the text says which. Then writing fails as well.
        Some(1) if out.stdout.is_empty() => Ok(Some(String::new())),
        _ => Err(t("Die crontab ist nicht lesbar, nichts geändert", "The crontab cannot be read, nothing changed")),
    }
}

fn write_crontab(cx: &Context, text: &str) -> Result<(), Text> {
    let place = journal::Journal::default_dir(cx).ok_or_else(|| t("Kein Ort zum Schreiben", "No place to write"))?;
    let file = place.join("crontab.new");
    journal::replace_file(&file, text.as_bytes()).map_err(failed)?;
    let path = file.to_str().ok_or_else(|| t("Kein Ort zum Schreiben", "No place to write"));
    let done = path.and_then(|path| start(CRONTAB, &[path]));
    let _ = journal::drop_file(&file);
    if done?.success() {
        return Ok(());
    }
    Err(t("crontab hat die Änderung abgelehnt", "crontab refused the change"))
}

fn remove_line(cx: &Context) -> Result<(), Text> {
    match crontab()? {
        Some(old) if old.lines().any(is_ours) => write_crontab(cx, &without_line(&old)),
        _ => Ok(()),
    }
}

fn is_ours(line: &str) -> bool {
    line.ends_with(MARK) && line.contains(ARGS)
}

/// Everything else as it was, with a line break at the end.
fn without_line(crontab: &str) -> String {
    crontab.lines().filter(|line| !is_ours(line)).map(|line| format!("{line}\n")).collect()
}

/// The command as a shell reads it. cron starts one in any case, and `%` would be a new line for it.
fn command(program: &str) -> String {
    format!("'{program}' {ARGS} >/dev/null 2>&1{MARK}").replace('%', r"\%")
}

// ponytail: cron does not catch up on a run that was missed while the computer was off, and does not know about
// batteries. Only computers without systemd get here.
fn line(program: &str, every: Every) -> String {
    let when = if every == Every::Week { WEEK.1 } else { MONTH.1 };
    format!("{when}{}\n", command(program))
}

fn line_of(crontab: &str, program: &Path) -> Option<Every> {
    let command = command(program.to_str()?);
    [(WEEK.1, Every::Week), (MONTH.1, Every::Month)]
        .into_iter()
        .find(|(when, _)| crontab.lines().any(|line| line.strip_prefix(when) == Some(command.as_str())))
        .map(|(_, every)| every)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = "/opt/100% $HOME/the-cleaner-cli";

    #[test]
    fn a_line_comes_and_goes_and_the_rest_stays() {
        let old = "# mine\nMAILTO=me\n5 4 * * * /usr/bin/true # the-cleaner";
        for every in [Every::Week, Every::Month] {
            let new = format!("{old}\n{}", line(PROGRAM, every));
            assert_eq!(line_of(&new, Path::new(PROGRAM)), Some(every));
            assert_eq!(line_of(&new, Path::new("/usr/bin/the-cleaner-cli")), None);
            assert_eq!(without_line(&new), format!("{old}\n"));
        }
        assert_eq!(line_of(old, Path::new(PROGRAM)), None);
        assert!(command(PROGRAM).starts_with(r"'/opt/100\% $HOME/the-cleaner-cli' clean"), "{}", command(PROGRAM));
        assert!(set(Path::new("/opt/it's/the-cleaner-cli"), Every::Week).is_err(), "before anything is changed");
    }

    #[test]
    fn a_timer_is_read_from_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let units = dir.path();
        let program = Path::new(PROGRAM);
        journal::write_fixture(&units.join(SERVICE), &service(PROGRAM));
        journal::write_fixture(&units.join(TIMER), &timer(MONTH.0));
        assert_eq!(timer_of(units, program), None, "not switched on");
        journal::replace_file(&units.join("timers.target.wants").join(TIMER), b"").unwrap();
        assert_eq!(timer_of(units, program), Some(Every::Month));
        assert_eq!(timer_of(units, Path::new("/usr/bin/the-cleaner-cli")), None);
        assert!(service(PROGRAM).contains(r#"ExecStart=":/opt/100%% $HOME/the-cleaner-cli" clean --yes"#));
    }

    /// Only on the runners of GitHub: the real crontab, then the timer.
    #[test]
    fn system_a_schedule_comes_and_goes() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        // Needs quotes and escapes everywhere. The same place in both rounds.
        let folder = std::env::temp_dir().join("the-cleaner-schedule-test");
        let program = &folder.join("100% $HOME a");
        if !program.exists() {
            std::fs::create_dir_all(&folder).unwrap();
            std::os::unix::fs::symlink("/usr/bin/true", program).unwrap();
        }
        let before = crontab().unwrap().expect("cron");
        let text = program.to_str().unwrap();
        for every in [Every::Week, Every::Month] {
            let old = crontab().unwrap().unwrap();
            let new = format!("{}{}", without_line(&old), line(text, every));
            write_crontab(&Context::new(), &new).unwrap();
            assert_eq!(crontab().unwrap().unwrap(), new);
            assert_eq!(line_of(&new, program), Some(every));
        }
        // As cron hands it to the shell
        assert!(start("/bin/sh", &["-c", &command(text).replace(r"\%", "%")]).unwrap().success());

        // Where systemd works, the line moves over to it.
        // SAFETY: getuid takes nothing and cannot fail.
        let place = format!("/run/user/{}", unsafe { libc::getuid() });
        let with_systemd = std::env::var("XDG_RUNTIME_DIR").is_ok_and(|dir| dir == place);
        for every in [Every::Week, Every::Month] {
            set(program, every).unwrap();
            assert_eq!(current(program), Some(every));
            // Only one of the two, never both.
            let timer = units(&Context::new()).and_then(|units| timer_of(&units, program));
            let line = line_of(&crontab().unwrap().unwrap(), program);
            assert_eq!((timer.is_some(), line.is_some()), (with_systemd, !with_systemd));
            if with_systemd {
                systemctl(&["is-active", TIMER]).unwrap();
                systemctl(&["start", SERVICE]).unwrap();
                let args = ["--user", "show", "--property=ConditionResult,Result,ExecMainPID", SERVICE];
                let shown = start("/usr/bin/systemctl", &args).unwrap().stdout;
                assert!(shown.contains("ConditionResult=yes") && shown.contains("Result=success"), "{shown}");
                assert!(!shown.contains("ExecMainPID=0"), "{shown}");
            }
        }
        if !with_systemd {
            // A job without a session. Its own systemd has to be started first, then all of this again with it. The
            // line in the crontab is still there and has to move over.
            let user = place.rsplit('/').next().unwrap();
            assert!(start("/usr/bin/sudo", &["-n", "/usr/bin/loginctl", "enable-linger", user]).unwrap().success());
            for _ in 0..100 {
                if Path::new(&place).join("bus").exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let own = std::env::current_exe().unwrap();
            let name = "schedule::system::tests::system_a_schedule_comes_and_goes";
            let place = format!("XDG_RUNTIME_DIR={place}");
            let again = start("/usr/bin/env", &[&place, own.to_str().unwrap(), "--exact", name]).unwrap();
            assert!(again.success(), "{}", again.stdout);
        }
        remove().unwrap();
        assert_eq!(current(program), None);
        assert_eq!(crontab().unwrap().unwrap(), without_line(&before));
        remove().unwrap();
    }
}
