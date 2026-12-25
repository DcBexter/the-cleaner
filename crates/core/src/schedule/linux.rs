//! A timer of systemd in the profile of the user, which runs only while he is signed in. Without systemd a line in his
//! crontab. Neither has more rights than he has.

use super::{ARGS, Every};
use crate::context::Context;
use crate::elevate;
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
/// For systemd the date. cron asks every day whether the last run is so many minutes ago, an hour less than 7 or 30 days
/// so that a slow start does not cost a day.
const WEEK: (&str, u32) = ("Mon 12:00", 7 * 24 * 60 - 60);
const MONTH: (&str, u32) = ("*-*-01 12:00", 30 * 24 * 60 - 60);

pub(super) fn program() -> Result<PathBuf, Text> {
    elevate::program(elevate::CLI)
}

pub(super) fn current() -> Option<Every> {
    let cx = Context::new();
    let from_cron = || line_of(&crontab().ok()??).filter(|_| stamp(&cx).is_some_and(|stamp| stamp.is_file()));
    let found = units(&cx).and_then(|units| timer_of(&units)).or_else(from_cron);
    found.filter(|(program, _)| program.is_file()).map(|(_, every)| every)
}

pub(super) fn set(program: &Path, every: Every) -> Result<(), Text> {
    // systemd takes no program with one of these in its path, and in the crontab they would end the quotes.
    let plain = |path: &Path| {
        let text = path.to_str().filter(|text| !text.contains(|c: char| c.is_control() || "\"'\\".contains(c)));
        let why = || t("Dieser Pfad geht nicht im Zeitplan", "This path does not work in a schedule");
        text.map(str::to_owned).ok_or_else(why)
    };
    let text = &plain(program)?;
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
    let stamp = stamp(&cx).ok_or_else(|| t("Kein Ort zum Schreiben", "No place to write"))?;
    let line = line(text, &plain(&stamp)?, every);
    // The first run is due when this time has passed once, as with systemd.
    journal::replace_file(&stamp, b"").map_err(failed)?;
    write_crontab(&cx, &format!("{}{line}", without_line(&old)))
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
fn timer_of(units: &Path) -> Option<(PathBuf, Every)> {
    std::fs::symlink_metadata(units.join("timers.target.wants").join(TIMER)).ok()?;
    let service = std::fs::read_to_string(units.join(SERVICE)).ok()?;
    let program = service.lines().find_map(|line| line.strip_prefix(EXEC)?.strip_suffix(ARGS)?.strip_suffix("\" "))?;
    let program = program.replace("%%", "%").into();
    let timer = std::fs::read_to_string(units.join(TIMER)).ok()?;
    let when = timer.lines().find_map(|line| line.strip_prefix("OnCalendar="))?;
    [(WEEK.0, Every::Week), (MONTH.0, Every::Month)]
        .into_iter()
        .find(|(text, _)| *text == when)
        .map(|(_, every)| (program, every))
}

fn set_timer(units: &Path, program: &str, every: Every) -> Result<(), Text> {
    let when = if every == Every::Week { WEEK.0 } else { MONTH.0 };
    let plugged_in = AC_POWER.into_iter().find(|program| Path::new(program).is_file());
    journal::replace_file(&units.join(SERVICE), service(program, plugged_in).as_bytes()).map_err(failed)?;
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
    // The time of the last run: found again after months, it would start a run at once to catch up.
    let _ = systemctl(&["clean", "--what=state", TIMER]);
    for file in files.iter().chain([&link]) {
        journal::drop_file(file).map_err(failed)?;
    }
    let _ = systemctl(&["daemon-reload"]);
    Ok(())
}

/// The `:` leaves `$` alone, and the `-` makes every end of ours a good one: only the question before it may fail. The
/// quotes have to go around both.
const EXEC: &str = "ExecStart=\"-:";
/// Ends with 0 when the computer is plugged in or has no battery. Older versions of systemd keep it elsewhere.
const AC_POWER: [&str; 2] = ["/usr/bin/systemd-ac-power", "/usr/lib/systemd/systemd-ac-power"];

/// On battery the start fails and is tried again every hour. A condition of systemd would leave the run out until the
/// next date, a month later when it comes to the worst.
fn service(program: &str, plugged_in: Option<&str>) -> String {
    // `%` would be a specifier of systemd.
    let path = program.replace('%', "%%");
    let wait = plugged_in.map(|by| format!("ExecStartPre={by}\nRestart=on-failure\nRestartSec=1h\n"));
    format!(
        "[Unit]\nDescription=The Cleaner\nConditionFileIsExecutable={path}\n\n\
         [Service]\nType=oneshot\n{}{EXEC}{path}\" {ARGS}\nTimeoutStartSec=1h\nNice=19\nIOSchedulingClass=idle\n",
        wait.unwrap_or_default()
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

/// The whole crontab, empty when the user has none. `None` when there is no cron. An old comment may be in another
/// encoding: that is no reason not to look for our line, but [`write_crontab`] will not write it back.
fn crontab() -> Result<Option<String>, Text> {
    if !Path::new(CRONTAB).is_file() {
        return Ok(None);
    }
    let out = start(CRONTAB, &["-l"])?;
    match out.code {
        Some(0) if out.stdout.len() < MAX_CRONTAB => Ok(Some(out.stdout)),
        // What every cron answers when the user has none yet
        // ponytail: other errors have the same number, only the text says which. Then writing fails as well.
        Some(1) if out.stdout.is_empty() => Ok(Some(String::new())),
        _ => Err(unreadable()),
    }
}

fn unreadable() -> Text {
    t("Die crontab ist nicht lesbar, nichts geändert", "The crontab cannot be read, nothing changed")
}

fn write_crontab(cx: &Context, text: &str) -> Result<(), Text> {
    if text.contains(char::REPLACEMENT_CHARACTER) {
        return Err(unreadable());
    }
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
    if let Some(old) = crontab()?
        && old.lines().any(is_ours)
    {
        write_crontab(cx, &without_line(&old))?;
    }
    stamp(cx).map_or(Ok(()), |stamp| journal::drop_file(&stamp).map_err(failed))
}

/// An empty file, as old as the last run that cron started
fn stamp(cx: &Context) -> Option<PathBuf> {
    Some(journal::Journal::default_dir(cx)?.join("last-schedule"))
}

fn is_ours(line: &str) -> bool {
    line.ends_with(MARK) && line.contains(ARGS)
}

/// Everything else as it was, with a line break at the end.
fn without_line(crontab: &str) -> String {
    crontab.lines().filter(|line| !is_ours(line)).map(|line| format!("{line}\n")).collect()
}

const PROGRAM: &str = "-exec '";

/// cron knows neither a missed run nor a battery. So it asks every noon: is the computer plugged in, and is the last run
/// long enough ago? Then `find` starts ours, and when that went well the time counts anew. Otherwise the next day is as
/// good. The power supplies of a mouse or a phone have other names than `A…`.
///
/// In quotes as a shell reads it, cron starts one in any case. `%` would be a new line for it.
fn line(program: &str, stamp: &str, every: Every) -> String {
    let minutes = if every == Every::Week { WEEK.1 } else { MONTH.1 };
    let command = format!(
        "/usr/bin/grep -sqx 0 /sys/class/power_supply/A*/online || \
         /usr/bin/find '{stamp}' -mmin +{minutes} {PROGRAM}{program}' {ARGS} \\; -exec /usr/bin/touch '{{}}' \\; \
         >/dev/null 2>&1{MARK}\n"
    );
    format!("0 12 * * * {}", command.replace('%', r"\%"))
}

fn line_of(crontab: &str) -> Option<(PathBuf, Every)> {
    let line = crontab.lines().find(|line| is_ours(line))?;
    let program = line.split_once(PROGRAM)?.1.split_once('\'')?.0.replace(r"\%", "%").into();
    let has = |minutes: u32| line.contains(&format!(" -mmin +{minutes} "));
    let every = if has(WEEK.1) { Every::Week } else { has(MONTH.1).then_some(Every::Month)? };
    Some((program, every))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "/opt/100% $HOME/the-cleaner-cli";
    const STAMP: &str = "/home/100% me/last";

    #[test]
    fn a_line_comes_and_goes_and_the_rest_stays() {
        let old = "# mine\nMAILTO=me\n5 4 * * * /usr/bin/true # the-cleaner";
        for every in [Every::Week, Every::Month] {
            let new = format!("{old}\n{}", line(OURS, STAMP, every));
            assert_eq!(line_of(&new), Some((OURS.into(), every)));
            assert_eq!(without_line(&new), format!("{old}\n"));
        }
        assert_eq!(line_of(old), None);
        let line = line(OURS, STAMP, Every::Week);
        assert!(
            line.contains(r"find '/home/100\% me/last' -mmin +10020 -exec '/opt/100\% $HOME/the-cleaner-cli' clean")
        );
        assert!(set(Path::new("/opt/it's/the-cleaner-cli"), Every::Week).is_err(), "before anything is changed");
    }

    #[test]
    fn a_timer_is_read_from_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let units = dir.path();
        for ac in [None, Some(AC_POWER[0])] {
            journal::write_fixture(&units.join(SERVICE), &service(OURS, ac));
            journal::write_fixture(&units.join(TIMER), &timer(MONTH.0));
            assert_eq!(timer_of(units), None, "not switched on");
            let link = units.join("timers.target.wants").join(TIMER);
            journal::replace_file(&link, b"").unwrap();
            assert_eq!(timer_of(units), Some((OURS.into(), Every::Month)));
            journal::drop_file(&link).unwrap();
        }
        assert!(service(OURS, None).contains(r#"ExecStart="-:/opt/100%% $HOME/the-cleaner-cli" clean --yes"#));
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
        let stamp = &folder.join("100% stamp");
        journal::write_fixture(stamp, "");
        for every in [Every::Week, Every::Month] {
            let old = crontab().unwrap().unwrap();
            let new = format!("{}{}", without_line(&old), line(text, stamp.to_str().unwrap(), every));
            write_crontab(&Context::new(), &new).unwrap();
            assert_eq!(crontab().unwrap().unwrap(), new);
            assert_eq!(line_of(&new), Some((program.clone(), every)));
        }
        // As cron hands it to the shell, right after a run, a week later, and when ours fails
        let age = || stamp.metadata().unwrap().modified().unwrap().elapsed().unwrap().as_secs() / (24 * 60 * 60);
        for (program, days, after) in [(text, 6, 6), (text, 7, 0), ("/usr/bin/false", 9, 9)] {
            let old = format!("{days} days ago");
            assert!(start("/usr/bin/touch", &["-d", &old, stamp.to_str().unwrap()]).unwrap().success());
            let line = line(program, stamp.to_str().unwrap(), Every::Week).replace(r"\%", "%");
            start("/bin/sh", &["-c", line.strip_prefix("0 12 * * * ").unwrap()]).unwrap();
            assert_eq!(age(), after, "{days} days after the last run");
        }

        // Where systemd works, the line moves over to it.
        // SAFETY: getuid takes nothing and cannot fail.
        let place = format!("/run/user/{}", unsafe { libc::getuid() });
        let with_systemd = std::env::var("XDG_RUNTIME_DIR").is_ok_and(|dir| dir == place);
        for every in [Every::Week, Every::Month] {
            set(program, every).unwrap();
            assert_eq!(current(), Some(every));
            // Only one of the two, never both.
            let timer = units(&Context::new()).and_then(|units| timer_of(&units));
            let line = line_of(&crontab().unwrap().unwrap());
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
        // A comment in an old encoding matters to nobody who does not have to write it back.
        let odd = |text: &str| start("/bin/sh", &["-c", &format!("printf '{text}' | {CRONTAB} -")]).unwrap();
        let ours = crontab().unwrap().unwrap();
        assert!(odd(r"# T\344glich\n").success());
        assert_eq!(set(program, Every::Month).is_ok(), with_systemd);
        remove().unwrap();
        write_crontab(&Context::new(), &ours).unwrap();
        set(program, Every::Month).unwrap();
        if with_systemd {
            // On battery: `false` says so. Then it waits for the next try instead of the next date.
            let place = units(&Context::new()).unwrap().join(SERVICE);
            journal::replace_file(&place, service(text, Some("/usr/bin/false")).as_bytes()).unwrap();
            systemctl(&["daemon-reload"]).unwrap();
            assert!(systemctl(&["start", SERVICE]).is_err());
            let shown = start("/usr/bin/systemctl", &["--user", "show", "--property=SubState,ExecStart", SERVICE]);
            let shown = shown.unwrap().stdout;
            assert!(shown.contains("SubState=auto-restart"), "{shown}");
            systemctl(&["stop", SERVICE]).unwrap();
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
        assert_eq!(current(), None);
        let times = Path::new(&std::env::var("HOME").unwrap()).join(".local/share/systemd/timers");
        assert!(!times.join("stamp-the-cleaner.timer").exists(), "the time of the last run");
        assert!(!super::stamp(&Context::new()).unwrap().exists());
        assert_eq!(crontab().unwrap().unwrap(), without_line(&before));
        remove().unwrap();
    }
}
