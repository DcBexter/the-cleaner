//! The program as people and scripts call it. Everything here works with `--demo`, so nothing real is touched. Tests
//! that begin with `system_` need `CLEANER_SYSTEM_TESTS=1` and run only on the runners of GitHub.

use serde_json::Value;
use std::process::{Command, Output, Stdio};

const CLI: &str = env!("CARGO_BIN_EXE_the-cleaner-cli");

fn call(args: &[&str]) -> Output {
    Command::new(CLI).args(args).env("LC_ALL", "de_DE.UTF-8").stdin(Stdio::null()).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The language is that of the system, and Windows does not ask a variable for it.
fn says(text: &str, german: &str, english: &str) -> bool {
    text.contains(german) || text.contains(english)
}

/// Exit code, output, and what is on the error output.
fn end(args: &[&str]) -> (i32, String, String) {
    let out = call(args);
    (out.status.code().unwrap(), text(&out.stdout), text(&out.stderr))
}

fn json(args: &[&str]) -> Value {
    let (_, out, err) = end(args);
    serde_json::from_str(&out).unwrap_or_else(|why| panic!("{args:?}: {why}\n{out}{err}"))
}

/// Every example in the documentation is the beginning of what comes out: lists may go on, but every field is named and
/// no other one comes. Scripts rely on it.
fn is_beginning(example: &Value, real: &Value, at: &str) {
    match (example, real) {
        (Value::Array(some), Value::Array(all)) => {
            assert!(
                some.len() <= all.len() && (all.is_empty() || !some.is_empty()),
                "{at}: {} of {}",
                some.len(),
                all.len()
            );
            some.iter().zip(all).enumerate().for_each(|(i, (a, b))| is_beginning(a, b, &format!("{at}[{i}]")));
        }
        (Value::Object(some), Value::Object(all)) => {
            assert!(some.keys().eq(all.keys()), "{at}: {:?}\n{:?}", some.keys(), all.keys());
            some.iter().for_each(|(name, value)| is_beginning(value, &all[name], &format!("{at}.{name}")));
        }
        // The sample data has the paths of the system it runs on.
        (Value::String(some), Value::String(all)) if all.contains("/home/alex") => {
            assert_eq!(some, &all.replace("/home/alex", r"C:\Users\Alex").replace('/', r"\"), "{at}");
        }
        _ => assert_eq!(example, real, "{at}"),
    }
}

#[test]
fn the_json_is_as_documented() {
    for file in ["docs/terminal.md", "docs/terminal.en.md"] {
        let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/").to_owned() + file).unwrap();
        let mut checked = 0;
        for part in doc.split("```json\n").collect::<Vec<_>>().windows(2) {
            // The command stands in the line before the example, the ID in it may have quotes.
            let line = part[0].trim_end().lines().last().unwrap();
            let command = line.split('`').nth(1).unwrap().strip_prefix("the-cleaner-cli ").unwrap();
            let args: Vec<&str> = command.split(' ').chain(["--demo"]).collect();
            let example: Value = serde_json::from_str(part[1].split("```").next().unwrap()).unwrap();
            checked += 1;
            // The folder in the example is written as on Windows, and the invented drives are others on Linux.
            if args[0] == "space" && !cfg!(windows) {
                continue;
            }
            is_beginning(&example, &json(&args), &format!("{file}: {command}"));
        }
        assert_eq!(checked, 11, "{file}");
    }
}

#[test]
fn the_exit_code_says_what_happened() {
    assert_eq!(end(&["--help"]).0, 0);
    assert_eq!(
        end(&["--version"]),
        (0, concat!("the-cleaner-cli ", env!("CARGO_PKG_VERSION"), "\n").into(), "".into())
    );
    let (code, out, err) = end(&["--demo", "clean", "--yes"]);
    assert_eq!(code, 3, "some need administrator rights: {out}{err}");
    assert_eq!(end(&["--demo", "clean", "--yes", "--only", "own:npm-cache"]).0, 0);
    assert_eq!(end(&["--demo", "clean", "--dry-run"]).0, 0);
    assert_eq!(end(&["--demo", "history", "undo", "1"]).0, 1);
    for wrong in [&["putzen"][..], &["clean", "--nein"], &["--demo", "clean", "--only"], &[]] {
        let (code, out, err) = end(wrong);
        assert!(code == 2 && out.is_empty() && !err.is_empty(), "{wrong:?}: {code} {out}{err}");
    }
}

/// Nobody is there to say yes, so nothing may happen, and it must not wait either.
#[test]
fn without_a_terminal_nothing_is_done_without_yes() {
    for args in [
        &["clean"][..],
        &["clean", "--json"],
        &["clean", "--only", "own:temp"],
        &["programs", "remove", "program:setup:7-Zip"],
        &["history", "clear"],
    ] {
        let (code, out, err) = end(&[&["--demo"], args].concat());
        assert!(code == 2 && out.is_empty() && err.contains("--yes"), "{args:?}: {code} {out}{err}");
    }
}

/// The same words twice, but the second time the shell has cut them.
#[test]
fn an_id_goes_through_a_shell_as_it_is_printed() {
    let (_, out, _) = end(&["--demo", "scan"]);
    let quote = if cfg!(windows) { '"' } else { '\'' };
    let id = format!("{quote}winapp2:7-Zip *#temp{quote}");
    let line = out.lines().find(|line| line.contains(&id)).unwrap_or_else(|| panic!("{out}"));
    assert!(says(line, "Protokolle von 7-Zip", "Logs of 7-Zip"), "what it is, not only the name: {line}");
    let (code, _, err) = end(&["--demo", "clean", "--only", "winapp2:7-Zip", "*#temp"]);
    assert!(code == 2 && says(&err, "Anführungszeichen", "quotes"), "{err}");
}

/// A script must not take a running program for one that is switched off.
#[test]
fn a_process_cannot_be_switched() {
    let all = json(&["--demo", "background", "--json"]);
    let id = all["background"].as_array().unwrap().iter().find(|one| one["kind"] == "process").unwrap()["id"].as_str();
    let (code, out, err) = end(&["--demo", "background", "off", id.unwrap()]);
    assert!(
        code == 1 && out.is_empty() && says(&err, "startet nicht von selbst", "not start by itself"),
        "{code} {out}{err}"
    );
}

#[test]
fn the_background_can_be_cut_to_what_can_be_off() {
    let all = json(&["--demo", "background", "--advised", "--json"]);
    let all = all["background"].as_array().unwrap();
    assert!(all.len() > 5);
    for one in all {
        assert!(one["on"] == true && one["locked"].is_null() && one["kind"] != "process", "{one}");
        assert!(one["advice"] == "off" || one["advice"] == "optional", "{one}");
    }
    let text = end(&["--demo", "background"]).1;
    let words = [("Besser aus", "Better off"), ("Kann aus", "Can be off"), ("Behalten", "Keep")];
    assert!(words.iter().all(|(de, en)| says(&text, de, en)), "as in the window");
}

#[test]
fn the_sizes_of_programs_stand_in_one_column() {
    let out = end(&["--demo", "programs"]).1;
    let ends: Vec<usize> = out.lines().take(20).map(|line| line.find("B  ").unwrap()).collect();
    assert!(ends.iter().all(|end| *end == ends[0]), "{out}");
}

#[test]
fn whoever_keeps_leftovers_hears_that_this_was_the_only_chance() {
    let (code, out, _) = end(&["--demo", "programs", "remove", "program:setup:7-Zip", "--yes"]);
    assert!(
        code == 0 && out.contains("--leftovers") && says(&out, "nicht mehr gefunden", "not be found again"),
        "{out}"
    );
}

/// A computer of its own for the settings, in a folder that goes away again.
struct Own(tempfile::TempDir);

impl Own {
    fn new() -> Own {
        Own(tempfile::tempdir().unwrap())
    }

    fn folder(&self) -> std::path::PathBuf {
        self.0.path().join(if cfg!(windows) { "The Cleaner" } else { "the-cleaner" })
    }

    fn set(&self, text: &str) -> std::path::PathBuf {
        std::fs::create_dir_all(self.folder()).unwrap();
        let file = self.folder().join("settings.json");
        std::fs::write(&file, text).unwrap();
        file
    }

    fn end(&self, args: &[&str]) -> (i32, String, String) {
        let mut command = Command::new(CLI);
        command
            .args(args)
            .env("LC_ALL", "de_DE.UTF-8")
            .env("APPDATA", self.0.path())
            .env("LOCALAPPDATA", self.0.path());
        for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
            command.env(name, self.0.path());
        }
        let out = command.stdin(Stdio::null()).output().unwrap();
        (out.status.code().unwrap(), text(&out.stdout), text(&out.stderr))
    }
}

/// An update asks only for the version. It must not put the settings aside without a word.
#[test]
fn asking_for_the_version_leaves_damaged_settings_alone() {
    let own = Own::new();
    let file = own.set("{\"log\": false,}");
    for args in [&["--version"][..], &["--help"], &["man"], &["completions", "bash"], &["schedule"]] {
        assert_eq!(own.end(args).0, 0);
        assert!(file.exists(), "{args:?}");
    }
    assert!(says(&own.end(&["schedule"]).2, "beschädigt", "damaged"), "every command that uses them says so");
    // The window has put it aside, and nobody has set anything since.
    std::fs::rename(&file, own.folder().join("settings.damaged.json")).unwrap();
    assert!(own.end(&["schedule"]).2.contains("settings.damaged.json"));
}

/// Another program holds the file, as a virus scanner does.
#[cfg(windows)]
#[test]
fn settings_that_are_held_by_somebody_count_as_lost() {
    use std::os::windows::fs::OpenOptionsExt;
    let own = Own::new();
    let file = own.set("{}");
    let _held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
    let (_, _, err) = own.end(&["schedule"]);
    assert!(says(&err, "Einstellungen", "settings"), "{err}");
}

/// `the-cleaner` in the prompt passes on what the program for the terminal said, also a crash.
#[cfg(windows)]
#[test]
fn the_launcher_passes_on_every_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("bin")).unwrap();
    let launcher = dir.path().join("bin").join("the-cleaner.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_the-cleaner-launcher"), &launcher).unwrap();
    // Any program that ends as it is told
    let cmd = std::path::Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    std::fs::copy(cmd, dir.path().join("the-cleaner-cli.exe")).unwrap();
    for code in [0, 3, 255, 256, 0xC000_0005_u32 as i32] {
        let end = Command::new(&launcher).args(["/c", "exit", &code.to_string()]).status().unwrap();
        assert_eq!(end.code(), Some(code));
    }
}

#[test]
fn a_schedule_is_silent() {
    assert_eq!(end(&["--demo", "clean", "--yes", "--scheduled"]), (0, String::new(), String::new()));
}

#[test]
fn a_pipe_gets_plain_text() {
    for command in ["scan", "background", "programs", "speed", "history", "orphans", "rules", "schedule"] {
        let (code, out, err) = end(&["--demo", command]);
        assert!(code == 0 && !out.is_empty() && err.is_empty(), "{command}: {code} {err}");
        assert!(!out.contains('\x1b'), "{command}");
    }
}

/// `scan | head -1` closes the pipe early.
#[test]
fn a_closed_pipe_is_no_crash() {
    let mut child = Command::new(CLI)
        .args(["--demo", "scan", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{}", text(&out.stderr));
}

/// On servers there is no desktop, so nothing of one may be needed.
#[cfg(target_os = "linux")]
#[test]
fn the_program_needs_no_libraries_of_a_desktop() {
    let out = Command::new("ldd").arg(CLI).output().unwrap();
    let libraries = text(&out.stdout);
    assert!(out.status.success() && libraries.contains("libc.so.6"), "{libraries}");
    for line in libraries.lines() {
        let name = line.trim().rsplit('/').next().unwrap().split([' ', '.']).next().unwrap();
        let known = ["linux-vdso", "libc", "libm", "libgcc_s", "libdl", "libpthread", "librt", "ld-linux-x86-64"];
        assert!(known.contains(&name) || line.contains("ld-linux"), "{line}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn bash_understands_the_completion() {
    let script = format!(
        "{}\nCOMP_WORDS=(the-cleaner clean --o); COMP_CWORD=2; _the_cleaner; echo \"${{COMPREPLY[@]}}\"
         COMP_WORDS=(the-cleaner sch); COMP_CWORD=1; _the_cleaner; echo \"${{COMPREPLY[@]}}\"
         COMP_WORDS=(the-cleaner schedule w); COMP_CWORD=2; _the_cleaner; echo \"${{COMPREPLY[@]}}\"",
        end(&["completions", "bash"]).1
    );
    let out = Command::new("bash").args(["-c", &script]).output().unwrap();
    assert_eq!(text(&out.stdout), "--only\nschedule\nweekly\n", "{}", text(&out.stderr));
}

/// A program in a terminal of its own: `script` or ssh makes one.
#[cfg(target_os = "linux")]
struct Screen {
    child: std::process::Child,
    keys: std::process::ChildStdin,
    shown: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
}

#[cfg(target_os = "linux")]
impl Screen {
    fn new(command: &mut Command) -> Screen {
        use std::io::Read;
        command.env("TERM", "xterm").env("LC_ALL", "C.UTF-8").env("NO_COLOR", "1");
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (keys, mut out) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let shown = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let to = std::sync::Arc::clone(&shown);
        std::thread::spawn(move || {
            let mut some = [0; 4096];
            while let Ok(count @ 1..) = out.read(&mut some) {
                to.lock().unwrap().extend_from_slice(&some[..count]);
            }
        });
        Screen { child, keys, shown }
    }

    /// In a shell of 80 × 24, which says at the end how the program ended and how it left the terminal.
    fn shell(line: &str) -> Screen {
        let line = format!("stty rows 24 cols 80; {line}; echo \"end $?\"; stty -a");
        Screen::new(Command::new("script").args(["-qec", &line, "/dev/null"]))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.shown.lock().unwrap()).into_owned()
    }

    /// What somebody sees. The program only sends what has changed, here and there on the screen.
    fn picture(&self) -> String {
        let text = self.text();
        let (mut rows, mut y, mut x) = (vec![vec![' '; 80]; 24], 0, 0);
        let mut rest = text.chars();
        while let Some(c) = rest.next() {
            match c {
                '\x1b' if rest.next() == Some('[') => {
                    let mut code = String::new();
                    let end = rest.by_ref().find(|c| {
                        code.push(*c);
                        c.is_ascii_alphabetic()
                    });
                    if end == Some('H') {
                        let mut place = code.trim_end_matches('H').split(';').map(|n| n.parse().unwrap_or(1));
                        (y, x) = (place.next().unwrap_or(1) - 1, place.next().unwrap_or(1) - 1);
                    }
                }
                '\r' => x = 0,
                '\n' => y += 1,
                _ => {
                    if let Some(cell) = rows.get_mut(y).and_then(|row| row.get_mut(x)) {
                        *cell = c;
                    }
                    x += 1;
                }
            }
        }
        rows.iter().map(|row| row.iter().collect::<String>() + "\n").collect()
    }

    fn wait_for(&self, text: &str) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !self.text().contains(text) && !self.picture().contains(text) {
            assert!(std::time::Instant::now() < end, "{text:?} never came:\n{}\n{:?}", self.picture(), self.text());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn press(&mut self, keys: &str) {
        use std::io::Write;
        self.keys.write_all(keys.as_bytes()).unwrap();
        // so that it is drawn before the next one
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    /// Everything that was shown, once the shell is through: the screen from before is back and takes lines again.
    fn left(self) -> String {
        self.wait_for("speed ");
        let out = self.text();
        let (enter, leave) = (out.find("\x1b[?1049h"), out.rfind("\x1b[?1049l"));
        assert!(enter.is_some() && leave > enter, "{out:?}");
        assert!(out.contains(" echo ") && out.contains(" icanon "), "{out:?}");
        out
    }
}

#[cfg(target_os = "linux")]
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// It opens, answers a key, and gives the screen back.
#[cfg(target_os = "linux")]
#[test]
fn the_view_leaves_the_terminal_as_it_was() {
    let mut view = Screen::shell(&format!("'{CLI}' --demo"));
    view.wait_for("Clean up");
    view.press("4");
    view.wait_for("start by themselves");
    view.press("q");
    let out = view.left();
    assert!(out.contains("end 0"), "{out:?}");
    let colour = |code: &str| {
        out.match_indices(code).any(|(at, _)| out[at + 3..].starts_with(|c: char| ('0'..='7').contains(&c)))
    };
    assert!(!colour("\x1b[3") && !colour("\x1b[4"), "no colours: {out:?}");
}

/// `kill`, the end of a session, a lost connection: nobody presses q then.
#[cfg(target_os = "linux")]
#[test]
fn the_view_leaves_the_terminal_as_it_was_when_it_is_told_to_end() {
    for signal in ["TERM", "INT"] {
        // In the brackets `$$` is the shell around them, and that becomes the program.
        let view = Screen::shell(&format!("sh -c '(sleep 2; kill -{signal} $$) & exec \"{CLI}\" --demo'"));
        assert!(view.left().contains("end 0"), "{signal}");
    }
}

fn on_a_runner() -> bool {
    std::env::var_os("CLEANER_SYSTEM_TESTS").is_some()
}

/// Everything that only looks, on a real computer.
#[test]
fn system_every_command_that_reads_works() {
    if !on_a_runner() {
        return;
    }
    let found = json(&["scan", "--json"]);
    assert!(!found["findings"].as_array().unwrap().is_empty());
    for args in [
        &["clean", "--dry-run", "--json"][..],
        &["orphans", "--json"],
        &["background", "--json"],
        &["programs", "--json"],
        &["speed", "--json"],
        &["history", "--json"],
        &["schedule", "--json"],
        &["rules", "--json"],
    ] {
        let out = call(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
        assert_eq!(json(args)["format"], 1);
    }
}

/// One finding from the search to the history, with a home of its own.
#[cfg(target_os = "linux")]
#[test]
fn system_a_named_finding_goes_and_the_rest_stays() {
    if !on_a_runner() {
        return;
    }
    // Not in a temp folder: what is new there stays, a program may still use it.
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (cache, other) = (home.path().join(".cache/thumbnails/large"), home.path().join(".cache/fontconfig"));
    for folder in [&cache, &other] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("a.png"), vec![1; 9_000]).unwrap();
    }
    let run = |args: &[&str]| {
        let mut command = Command::new(CLI);
        for name in ["XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
            command.env_remove(name);
        }
        let out = command.args(args).arg("--json").env("HOME", home.path()).stdin(Stdio::null()).output().unwrap();
        serde_json::from_slice::<Value>(&out.stdout).unwrap_or_else(|why| panic!("{why}: {}", text(&out.stderr)))
    };
    let found = run(&["scan"]);
    let all = found["findings"].as_array().unwrap();
    let below = |one: &&Value| {
        let parts = one["examples"].as_array().unwrap();
        parts.iter().any(|part| part["name"].as_str().unwrap().contains("thumbnails"))
    };
    let id = all.iter().find(below).unwrap_or_else(|| panic!("{found:#}"))["id"].as_str().unwrap();
    let report = run(&["clean", "--yes", "--only", id]);
    assert_eq!(report["done"][0]["id"], id, "{report:#}");
    assert!(!cache.join("a.png").exists() && other.join("a.png").exists());
    assert_eq!(run(&["history"])["runs"][0]["entries"][0]["id"], id);
}

/// Somebody presses Ctrl+C, or the connection ends, in the middle of a large folder.
#[cfg(target_os = "linux")]
#[test]
fn system_what_is_gone_is_in_the_history_even_when_it_is_told_to_end() {
    // This version of the block `files` waits forever when it is stopped in the middle. The next one does not.
    if !on_a_runner() || include_str!("../Cargo.lock").contains("branch=dateikern#70f59a9b") {
        return;
    }
    const FILES: usize = 200_000;
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let folder = home.path().join(".cache/thumbnails/large");
    std::fs::create_dir_all(&folder).unwrap();
    let file = |n: usize| folder.join(format!("{n}.png"));
    (0..FILES).for_each(|n| std::fs::write(file(n), "x").unwrap());
    let command = |args: &[&str]| {
        let mut command = Command::new(CLI);
        for name in ["XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
            command.env_remove(name);
        }
        command.args(args).arg("--json").env("HOME", home.path()).stdin(Stdio::null()).stdout(Stdio::piped());
        command
    };
    let found: Value = serde_json::from_slice(&command(&["scan"]).output().unwrap().stdout).unwrap();
    let all = found["findings"].as_array().unwrap();
    let of_us = |one: &&Value| one["examples"].to_string().contains("thumbnails");
    let id = all.iter().find(of_us).unwrap()["id"].as_str().unwrap();

    let mut child = command(&["clean", "--yes", "--only", id]).spawn().unwrap();
    let some: Vec<_> = (0..FILES).step_by(997).map(file).collect();
    while some.iter().all(|file| file.exists()) {
        assert!(child.try_wait().unwrap().is_none(), "it has not touched anything");
    }
    assert!(Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
    let out = child.wait_with_output().unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3), "{report:#}");
    let gone = FILES - std::fs::read_dir(&folder).unwrap().count();
    assert!(gone > 0 && gone < FILES, "{gone}");
    assert_eq!(report["done"][0]["count"], gone, "{report:#}");
    let history: Value = serde_json::from_slice(&command(&["history"]).output().unwrap().stdout).unwrap();
    assert_eq!(history["runs"][0]["count"], gone, "{history:#}");
}

#[cfg(target_os = "linux")]
fn output(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).env("LC_ALL", "C.UTF-8").output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{program}: {}{}", text(&out.stdout), text(&out.stderr));
    text(&out.stdout)
}

/// The real shells, with the words that the Tab key would offer.
#[cfg(target_os = "linux")]
#[test]
fn system_zsh_and_fish_understand_the_completion_and_groff_the_manual() {
    if !on_a_runner() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let asks = "compadd() { shift; print -- $@ }
        for line in 'the-cleaner clean --o' 'the-cleaner sch' 'the-cleaner schedule w'; do
            words=(${=line}); CURRENT=$#words; _the_cleaner
        done";
    std::fs::write(dir.path().join("_the_cleaner"), end(&["completions", "zsh"]).1).unwrap();
    let folder = dir.path().display();
    for load in [
        format!("source <('{CLI}' completions zsh); print $_comps[the-cleaner] $_comps[the-cleaner-cli]"),
        format!("fpath=({folder} $fpath); autoload -Uz _the_cleaner; print _the_cleaner _the_cleaner"),
    ] {
        let out = output("zsh", &["-fc", &format!("autoload -Uz compinit; compinit -u -D; {load}\n{asks}")]);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "_the_cleaner _the_cleaner");
        assert!(lines[1].contains("--only") && lines[2].contains("schedule") && lines[3].contains("weekly"), "{out}");
    }

    let load = format!("'{CLI}' completions fish | source");
    for (line, word) in [("clean --o", "--only"), ("sch", "schedule"), ("schedule w", "weekly")] {
        let out = output("fish", &["--no-config", "-c", &format!("{load}; complete -C 'the-cleaner {line}'")]);
        assert!(out.lines().any(|one| one.split('\t').next() == Some(word)), "{line}: {out}");
    }

    let page = dir.path().join("the-cleaner-cli.1");
    for language in ["de_DE.UTF-8", "C.UTF-8"] {
        let out = Command::new(CLI).arg("man").env("LC_ALL", language).output().unwrap();
        std::fs::write(&page, &out.stdout).unwrap();
        // every warning goes to the error output, and `output` wants none
        let shown = output("groff", &["-ww", "-man", "-Kutf8", "-Tutf8", "-P-cbou", page.to_str().unwrap()]);
        assert!(shown.contains("--only") && shown.contains("the-cleaner-cli"), "{shown}");
    }
}

/// The view in tmux, where many work on servers, also when its window changes.
#[cfg(target_os = "linux")]
#[test]
fn system_the_view_works_in_tmux() {
    if !on_a_runner() {
        return;
    }
    let tmux = |args: &[&str]| output("tmux", &[&["-u", "-L", "the-cleaner-test"], args].concat());
    let wait_for = |what: &str| {
        for _ in 0..200 {
            let shown = tmux(&["capture-pane", "-p"]);
            if shown.contains(what) {
                return shown;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("{what:?} never came:\n{}", tmux(&["capture-pane", "-p"]));
    };
    let line = format!("'{CLI}' --demo; echo \"end $?\"; sleep 60");
    tmux(&["new-session", "-d", "-x", "80", "-y", "24", &line]);
    let shown = wait_for("Chrome: Cache");
    assert!(shown.starts_with('┌') && shown.lines().count() == 24 && shown.contains("► [-] Safe"), "{shown}");
    tmux(&["send-keys", "4"]);
    wait_for("start by themselves");
    tmux(&["resize-window", "-x", "100", "-y", "30"]);
    for _ in 0..100 {
        if tmux(&["capture-pane", "-p"]).lines().next().is_some_and(|line| line.chars().count() == 100) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let shown = tmux(&["capture-pane", "-p"]);
    assert!(shown.lines().next().unwrap().ends_with('┐') && shown.lines().count() == 30, "{shown}");
    tmux(&["send-keys", "q"]);
    let shown = wait_for("end 0");
    assert!(!shown.contains("The Cleaner"), "the screen from before is back: {shown}");
    tmux(&["kill-server"]);
}

/// Over a real SSH connection, to a server that this test starts for itself.
#[cfg(target_os = "linux")]
#[test]
fn system_the_view_works_over_ssh() {
    if !on_a_runner() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).display().to_string();
    for name in ["host", "key"] {
        output("ssh-keygen", &["-q", "-t", "ed25519", "-N", "", "-f", &path(name)]);
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
    let config = format!(
        "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\nPidFile none\nUsePAM no\nStrictModes no\nAcceptEnv *\n",
        path("host"),
        path("key.pub")
    );
    std::fs::write(path("config"), config).unwrap();
    let mut server = Command::new("/usr/sbin/sshd").args(["-D", "-e", "-f", &path("config")]).spawn().unwrap();
    while std::net::TcpStream::connect(format!("127.0.0.1:{port}")).is_err() {
        assert!(server.try_wait().unwrap().is_none(), "sshd has ended");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let options = ["-tt", "-p", &port, "-i", &path("key"), "-o", "StrictHostKeyChecking=no"];
    let hosts = format!("UserKnownHostsFile={}", path("hosts"));
    let line = |more: &str| format!("export LC_ALL=C.UTF-8; stty rows 24 cols 80; '{CLI}' --demo; {more}");
    let connect = |more: &str| {
        let mut command = Command::new("ssh");
        command.args(options).args(["-o", &hosts, "127.0.0.1", &line(more)]);
        Screen::new(&mut command)
    };
    let mut view = connect("echo \"end $?\"; stty -a");
    view.wait_for("Clean up");
    view.press("4");
    view.wait_for("start by themselves");
    view.press("q");
    assert!(view.left().contains("end 0"));

    // The connection is lost. Nothing may go on running there, least of all with a whole processor.
    let view = connect("true");
    view.wait_for("Clean up");
    drop(view);
    let own = || output("sh", &["-c", &format!("pgrep -f -- '^{CLI} --demo$' || true")]);
    for _ in 0..100 {
        if own().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(own().is_empty(), "it goes on without a terminal");
    server.kill().unwrap();
    let _ = server.wait();
}

/// The history of the administrators is there only once, so these tests come one after the other.
#[cfg(target_os = "linux")]
struct AdminFolder(#[allow(dead_code, reason = "held until the end")] std::sync::MutexGuard<'static, ()>);

#[cfg(target_os = "linux")]
impl AdminFolder {
    fn new() -> AdminFolder {
        static ADMIN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        AdminFolder(ADMIN.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// Other tests want to make it themselves.
#[cfg(target_os = "linux")]
impl Drop for AdminFolder {
    fn drop(&mut self) {
        let _ = Command::new("sudo").args(["rm", "-rf", "/var/lib/the-cleaner"]).status();
    }
}

/// The way over sudo, which needs no password on the runners: from a command and from the view.
#[cfg(target_os = "linux")]
#[test]
fn system_sudo_cleans_what_belongs_to_the_system() {
    // As the administrator nobody has to be asked.
    if !on_a_runner() || output("id", &["-u"]).trim() == "0" {
        return;
    }
    let _alone = AdminFolder::new();
    let log = "/var/log/the-cleaner-test/x.log.1.gz";
    let line = format!("mkdir -p /var/log/the-cleaner-test && echo x > {log} && touch -d '90 days ago' {log}");
    let make = || output("sudo", &["sh", "-c", &line]);
    make();
    let id = "own:system-rotated-logs";
    let mut screen = Screen::shell(&format!("'{CLI}' clean --only '{id}'"));
    screen.wait_for("[y/N]");
    screen.press("y\n");
    screen.wait_for("speed ");
    let out = screen.text();
    assert!(out.contains("Done:") && out.contains("end 0"), "{out:?}");
    assert!(!std::path::Path::new(log).exists());

    // With an empty home nothing else of this computer is ticked. Were there more, the question would not say "1".
    make();
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut command = Command::new("script");
    for name in ["XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "CARGO_HOME", "RUSTUP_HOME"] {
        command.env_remove(name);
    }
    let line = format!("stty rows 24 cols 80; '{CLI}'; echo \"end $?\"; stty -a");
    let mut view = Screen::new(command.env("HOME", home.path()).args(["-qec", &line, "/dev/null"]));
    view.wait_for("Clean up");
    view.press("/");
    view.press(id);
    view.press("\r");
    view.wait_for("Costs something");
    // from the head of the group to the finding
    view.press("\x1b[B");
    view.press(" ");
    view.press("\r");
    view.wait_for("│ 1 finding, ");
    view.wait_for("The system asks for them next.");
    view.press("y");
    view.wait_for("Done:");
    view.press("\x1b");
    view.press("q");
    assert!(view.left().contains("end 0") && !std::path::Path::new(log).exists());
}

/// Switching off, undoing and emptying the history, all with administrator rights and without the view. And the
/// schedule, which needs none.
#[cfg(target_os = "linux")]
#[test]
fn system_sudo_switches_undoes_and_empties_the_history() {
    if !on_a_runner() || output("id", &["-u"]).trim() == "0" {
        return;
    }
    let _alone = AdminFolder::new();
    const UNIT: &str = "the-cleaner-test.service";
    let text = "[Unit]\nDescription=Test\n[Service]\nExecStart=/bin/true\n[Install]\nWantedBy=multi-user.target\n";
    let line = format!("printf '{text}' > /etc/systemd/system/{UNIT} && systemctl enable --quiet {UNIT}");
    output("sudo", &["sh", "-c", &line.replace('\n', "\\n")]);
    let state = || {
        let out = Command::new("systemctl").args(["is-enabled", UNIT]).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    assert_eq!(state(), "enabled");
    let all = json(&["background", "--json"]);
    let ours = |one: &&Value| one["id"].as_str().unwrap().contains("the-cleaner-test");
    let Some(item) = all["background"].as_array().unwrap().iter().find(ours) else {
        assert!(all["background"].as_array().unwrap().is_empty(), "the unit is missing");
        return; // until the area is there
    };
    let id = item["id"].as_str().unwrap();
    let shell = |args: &str| {
        let screen = Screen::shell(&format!("'{CLI}' {args}"));
        screen.wait_for("speed ");
        screen.text()
    };
    let out = shell(&format!("background off '{id}'"));
    assert!(out.contains("end 0") && state() == "disabled", "{out:?}");

    let history = json(&["history", "--json"]);
    let run = history["runs"].as_array().unwrap().iter().find(|run| run["admin"] == true && run["undoable"] == 1);
    let run = run.unwrap_or_else(|| panic!("{history:#}"));
    let out = shell(&format!("history undo {}", run["run"]));
    assert!(out.contains("Undone: 1 change") && out.contains("end 0") && state() == "enabled", "{out:?}");

    let out = shell("history clear --yes");
    assert!(out.contains("The history is empty.") && out.contains("end 0"), "{out:?}");
    assert!(json(&["history", "--json"])["runs"].as_array().unwrap().is_empty());
    output("sudo", &["sh", "-c", &format!("systemctl disable --quiet {UNIT}; rm /etc/systemd/system/{UNIT}")]);

    assert_eq!(end(&["schedule", "weekly"]).0, 0);
    assert_eq!(json(&["schedule", "--json"])["every"], "weekly");
    assert_eq!(end(&["schedule", "off"]).0, 0);
    assert!(json(&["schedule", "--json"])["every"].is_null());
}
