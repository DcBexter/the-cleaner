//! The way on Linux: pkexec with its own window, in a terminal sudo. Both start the helper with input and output of
//! this side, empty the environment and say who asked.

use super::{CLI, Link, no_rights};
use crate::context::{self, User};
use crate::run;
use crate::text::{Text, t};
use std::ffi::{CStr, CString, OsStr};
use std::io::{self, BufReader, IsTerminal};
use std::path::{Path, PathBuf};
use std::thread;

const PKEXEC: &str = "/usr/bin/pkexec";
const SUDO: &str = "/usr/bin/sudo";
/// For the helper and what it starts
const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

/// Who asked: the user ID that pkexec or sudo names
pub(super) struct Caller {
    uid: Result<libc::uid_t, Text>,
}

pub(super) fn own_path() -> io::Result<PathBuf> {
    std::env::current_exe()
}

fn has(program: &str) -> bool {
    Path::new(program).is_file()
}

/// The window may have been started from a terminal too, but nobody would look there.
fn in_terminal() -> bool {
    own_path().is_ok_and(|own| own.file_name() == Some(OsStr::new(CLI))) && io::stdin().is_terminal()
}

/// Without sudo pkexec asks in the terminal, unless there is a desktop.
pub(super) fn asks_in_terminal() -> bool {
    in_terminal() && (has(SUDO) || !desktop())
}

fn desktop() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// The program that asks, and its arguments before ours. `terminal`: somebody can type there. Without a terminal and
/// without a desktop nobody can answer; then sudo only works where it needs no password.
fn asker(terminal: bool, desktop: bool, has: impl Fn(&str) -> bool) -> Option<(&'static str, &'static [&'static str])> {
    let sudo: (_, &[&str]) = if terminal { (SUDO, &["--"]) } else { (SUDO, &["-n", "--"]) };
    let pkexec: (_, &[&str]) = (PKEXEC, &[]);
    let order = if !terminal && desktop { [pkexec, sudo] } else { [sudo, pkexec] };
    order.into_iter().find(|(program, _)| has(program))
}

pub(super) fn call(program: &Path) -> Result<Option<Link>, Text> {
    let terminal = in_terminal();
    let Some((by, before)) = asker(terminal, desktop(), has) else {
        return Err(t(
            "Für Adminrechte braucht es pkexec (Paket polkit oder pkexec) oder sudo",
            "Administrator rights need pkexec (package polkit or pkexec) or sudo",
        ));
    };
    let args: Vec<&OsStr> = before.iter().map(OsStr::new).chain([program.as_os_str(), OsStr::new("helper")]).collect();
    let mut child = run::helper(Path::new(by), &args, terminal).map_err(|e| Text::same(e.to_string()))?;
    let (Some(writer), Some(reader)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(super::lost());
    };
    let end = move || why(child.wait().ok().and_then(|status| status.code()));
    Ok(Some(Link { reader: Box::new(BufReader::new(reader)), writer: Box::new(writer), end: Box::new(end) }))
}

/// Why pkexec or sudo ended without starting the helper. pkexec answers 126 when somebody closed its window, and 127
/// when the password was wrong or when nothing on this desktop can ask for it.
fn why(code: Option<i32>) -> Text {
    if code != Some(127) {
        return no_rights();
    }
    t(
        "Keine Adminrechte bekommen. Kam gar keine Frage nach dem Passwort? Dann The Cleaner im Terminal starten",
        "Did not get administrator rights. Was there no question for the password at all? Then start The Cleaner in a \
        terminal",
    )
}

/// Ctrl+C in the terminal, and its end, reach the helper too. It must not die in the middle: a package manager would go
/// on alone and fail at its next word. When the other side is gone the input ends, and that cancels in order.
fn go_on_to_the_end() {
    extern "C" fn nothing(_: libc::c_int) {}
    for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTERM] {
        // SAFETY: a sigaction of zeros is valid. The handler does nothing, so it may run at any time. Not SIG_IGN,
        // because that would also hold for every program we start.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = nothing as extern "C" fn(libc::c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

pub(super) fn accept(_args: &[String]) -> Result<(Link, Caller), Text> {
    go_on_to_the_end();
    let var = |name: &str| std::env::var(name).ok();
    let uid = match context::is_elevated() {
        true => uid_of(var("PKEXEC_UID").as_deref(), var("SUDO_UID").as_deref(), input_owner()),
        false => Err(t("Der Helfer braucht Adminrechte", "The helper needs administrator rights")),
    };
    Ok((link(), Caller { uid }))
}

fn link() -> Link {
    Link { reader: Box::new(BufReader::new(io::stdin())), writer: Box::new(io::stdout()), end: Box::new(no_rights) }
}

/// Exactly one of the two may be there: both programs empty the environment and set their own. And the pipe we read
/// from was made by that user, or by sudo in between; the kernel knows its owner, no variable can change that.
fn uid_of(pkexec: Option<&str>, sudo: Option<&str>, owner: Option<libc::uid_t>) -> Result<libc::uid_t, Text> {
    let uid = match (pkexec, sudo) {
        (Some(uid), None) | (None, Some(uid)) => uid.parse().ok(),
        _ => None,
    };
    uid.filter(|uid| owner == Some(*uid) || owner == Some(0)).ok_or_else(|| {
        t(
            "Unklar, wer den Helfer gestartet hat. Er läuft nur über The Cleaner.",
            "Unclear who started the helper. It only runs through The Cleaner.",
        )
    })
}

/// Who made the pipe that is our input. `None` when it is no pipe.
fn input_owner() -> Option<libc::uid_t> {
    // SAFETY: a stat of zeros is valid, the call fills it.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: 0 is our input, `stat` is valid memory for the result.
    let done = unsafe { libc::fstat(0, &mut stat) } == 0;
    (done && stat.st_mode & libc::S_IFMT == libc::S_IFIFO).then_some(stat.st_uid)
}

/// Searches with the folders of the caller. The process itself keeps nothing of its environment: what we start gets the
/// folder of root, so it leaves no files of root in the profile.
pub(super) fn act_for(caller: Caller) -> Result<(), Text> {
    let uid = caller.uid?;
    let Some((name, home, _)) = account(uid) else {
        return Err(t(&format!("Den Benutzer {uid} gibt es nicht"), &format!("There is no user {uid}")));
    };
    let (root, root_home, _) = account(0).unwrap_or_else(|| ("root".into(), "/root".into(), 0));
    let environment = |name: String, home: String| {
        [("HOME", home), ("USER", name.clone()), ("LOGNAME", name), ("PATH", PATH.into()), ("LANG", "C.UTF-8".into())]
    };
    let own: Vec<_> = std::env::vars_os().map(|(name, _)| name).collect();
    // SAFETY: the helper calls this at its start and has no other thread yet that could read the environment.
    unsafe {
        own.iter().for_each(|name| std::env::remove_var(name));
        environment(root, root_home).iter().for_each(|(name, value)| std::env::set_var(name, value));
    }
    context::act_for(uid, environment(name, home).map(|(name, value)| (name.to_owned(), value)).into());
    // Nothing that is made here may be open for others, and we stand in nobody's folder.
    // SAFETY: umask only sets a number of this process and cannot fail.
    unsafe { libc::umask(0o022) };
    std::env::set_current_dir("/").map_err(|e| Text::same(e.to_string()))
}

/// Everything the helper asks the system for has a fixed place here, or comes from the list of users.
pub(super) fn know_the_system() {}

/// Has the caller administrator rights himself?
pub(super) fn has_rights(user: &User) -> bool {
    *user == 0
}

/// Runs `f` with the rights of this user, on a thread of its own that ends with it. `None` when that does not work.
pub(super) fn as_caller<T: Send>(user: &User, f: impl FnOnce() -> T + Send) -> Option<T> {
    let (name, _, group) = account(*user)?;
    let name = CString::new(name).ok()?;
    let mut groups = vec![0; 1024];
    let mut count = groups.len() as libc::c_int;
    // SAFETY: the name ends with zero, `groups` is passed with its length.
    if unsafe { libc::getgrouplist(name.as_ptr(), group, groups.as_mut_ptr(), &mut count) } < 0 {
        return None;
    }
    groups.truncate(usize::try_from(count).ok()?);
    let less = move || {
        // As root stays behind the change, nobody else may stop or look into this thread meanwhile.
        const SAME: libc::c_long = -1;
        let (user, group) = (libc::c_long::from(*user), libc::c_long::from(group));
        // SAFETY: the plain calls of Linux change only this thread, those of libc would change all of them. The list is
        // passed with its length. The user comes last, after him the rest would be refused.
        unsafe {
            libc::syscall(libc::SYS_setgroups, groups.len(), groups.as_ptr()) == 0
                && libc::syscall(libc::SYS_setresgid, SAME, group, SAME) == 0
                && libc::syscall(libc::SYS_setresuid, SAME, user, SAME) == 0
        }
    };
    thread::scope(|scope| scope.spawn(|| less().then(f)).join().ok().flatten())
}

/// Name, folder and group of an account, as the system has them.
fn account(uid: libc::uid_t) -> Option<(String, String, libc::gid_t)> {
    // SAFETY: a passwd of zeros is valid, the call fills it.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    // No account needs more, and larger ones are answered with an error.
    let mut texts = vec![0; 64 * 1024];
    // SAFETY: all pointers are valid memory, `texts` is passed with its length.
    let rc = unsafe { libc::getpwuid_r(uid, &mut entry, texts.as_mut_ptr(), texts.len(), &mut found) };
    // SAFETY: null when there is no such account, otherwise it points to `entry`.
    let entry = unsafe { found.as_ref() }.filter(|_| rc == 0)?;
    let text = |start: *const libc::c_char| {
        // SAFETY: the system points into `texts`, which still lives, and every text there ends with zero.
        (!start.is_null()).then(|| unsafe { CStr::from_ptr(start) }.to_str().ok().map(str::to_owned)).flatten()
    };
    let (name, home) = (text(entry.pw_name)?, text(entry.pw_dir)?);
    Path::new(&home).is_absolute().then_some((name, home, entry.pw_gid))
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{Job, Word, say, serve};
    use super::*;
    use crate::finding::Report;
    use crate::run::{Limits, run};
    use std::io::BufRead;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    /// Starts one test of this program again, as `/usr/bin/env` or sudo with these words before it.
    fn again<'a>(before: &[&'a str], own: &'a str, test: &'a str) -> Vec<&'a str> {
        before.iter().copied().chain([own, "--exact", test, "--nocapture"]).collect()
    }

    /// Somebody without administrator rights who owns this folder. Only root can take on his rights, so as somebody else
    /// this starts the test again through sudo, which needs no password on the runners of GitHub.
    pub(in super::super) fn ordinary_user(folder: &Path) -> Option<User> {
        const NOBODY: User = 65_534;
        std::env::var_os("CLEANER_SYSTEM_TESTS")?;
        if context::is_elevated() {
            std::os::unix::fs::chown(folder, Some(NOBODY), None).unwrap();
            return Some(NOBODY);
        }
        let own = own_path().unwrap();
        let test = "elevate::find::tests::system_the_caller_keeps_what_he_can_delete_himself";
        let args = again(&["-n", "/usr/bin/env", "CLEANER_SYSTEM_TESTS=1"], own.to_str().unwrap(), test);
        let limits = Limits { timeout: Duration::from_secs(60), max_output: 64 * 1024 };
        let out = run(Path::new(SUDO), &args, limits, &AtomicBool::new(false)).unwrap();
        assert!(out.success() && out.stdout.contains("1 passed"), "{}", out.stdout);
        None
    }

    /// Ctrl+C while a command runs: it comes to its end, and so does the report.
    #[test]
    fn signals_do_not_end_the_helper() {
        const HELPER: &str = "CLEANER_TEST_HELPER";
        if std::env::var_os(HELPER).is_some() {
            let work = |_: Job, _: &crate::progress::Progress| {
                let limits = Limits { timeout: Duration::from_secs(60), max_output: 100 };
                let out = run(Path::new("/bin/sleep"), &["2"], limits, &AtomicBool::new(false)).unwrap();
                Report { run: if out.success() { 7 } else { 0 }, ..Report::default() }
            };
            go_on_to_the_end();
            let _ = serve(link(), || Ok(()), work);
            return;
        }
        let own = own_path().unwrap();
        let set = format!("{HELPER}=1");
        let args = again(&[&set], own.to_str().unwrap(), "elevate::system::tests::signals_do_not_end_the_helper");
        let args: Vec<&OsStr> = args.into_iter().map(OsStr::new).collect();
        let mut child = run::helper(Path::new("/usr/bin/env"), &args, true).unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
        // The test program itself writes something in front.
        assert!(lines.any(|line| line.ends_with("\"Ready\"")));
        say(&mut input, &Job::Undo { run: 1 }).unwrap();
        thread::sleep(Duration::from_millis(500));
        for signal in [libc::SIGINT, libc::SIGHUP, libc::SIGTERM, libc::SIGQUIT] {
            // SAFETY: only numbers are passed, and the process is our child, so its number is not used again.
            assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, signal) }, 0);
        }
        let done =
            lines.find_map(|line| serde_json::from_str::<Word>(&line).ok().filter(|w| matches!(w, Word::Done(_))));
        assert_eq!(done, Some(Word::Done(Report { run: 7, ..Report::default() })));
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn no_question_at_all_is_said_as_such() {
        assert_eq!(why(Some(126)), no_rights());
        assert_eq!(why(Some(1)), no_rights());
        assert!(why(Some(127)).en.contains("terminal"));
    }

    #[test]
    fn the_right_program_asks() {
        let both = |_: &str| true;
        assert_eq!(asker(true, true, both), Some((SUDO, &["--"][..])), "in the terminal");
        assert_eq!(asker(false, true, both), Some((PKEXEC, &[][..])), "with a window");
        assert_eq!(asker(false, false, both), Some((SUDO, &["-n", "--"][..])), "nobody can answer");
        assert_eq!(asker(true, false, |p| p == PKEXEC), Some((PKEXEC, &[][..])));
        assert_eq!(asker(true, true, |_| false), None);
    }

    #[test]
    fn only_a_clear_caller_is_accepted() {
        assert_eq!(uid_of(Some("1000"), None, Some(1000)), Ok(1000));
        assert_eq!(uid_of(None, Some("1000"), Some(0)), Ok(1000), "sudo may put its own pipe in between");
        for (pkexec, sudo, owner) in [
            (None, None, Some(1000)),
            (Some("1000"), Some("1000"), Some(1000)),
            (Some("-1"), None, Some(1000)),
            (Some("1000 "), None, Some(1000)),
            (Some("1000"), None, Some(1001)),
            (Some("1000"), None, None),
        ] {
            assert!(uid_of(pkexec, sudo, owner).is_err());
        }
    }

    #[test]
    fn accounts_come_from_the_system() {
        assert_eq!(account(0).map(|(name, ..)| name).as_deref(), Some("root"));
        assert!(account(4_000_000_000).is_none());
    }
}
