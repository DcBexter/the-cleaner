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
            is_beginning(&example, &json(&args), &format!("{file}: {command}"));
            checked += 1;
        }
        assert_eq!(checked, 9, "{file}");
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

/// The view in a real terminal: `script` makes one. It opens, answers a key, and gives the screen back.
#[cfg(target_os = "linux")]
#[test]
fn the_view_leaves_the_terminal_as_it_was() {
    use std::io::Write;
    let line = format!("stty rows 24 cols 80; '{CLI}' --demo; echo \"end $?\"; stty -a");
    let mut child = Command::new("script")
        .args(["-qec", &line, "/dev/null"])
        .env("TERM", "xterm")
        .env("LC_ALL", "C.UTF-8")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut keys = child.stdin.take().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    keys.write_all(b"3").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    keys.write_all(b"q").unwrap();
    let out = String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned();
    let (enter, leave) = (out.find("\x1b[?1049h"), out.rfind("\x1b[?1049l"));
    assert!(enter.is_some() && leave > enter, "{out:?}");
    assert!(out.contains("end 0") && out.contains(" echo ") && out.contains(" icanon "), "{out:?}");
    assert!(
        out.contains("Background")
            && !["\x1b[3", "\x1b[4"].iter().any(|code| {
                out.match_indices(code).any(|(at, _)| out[at + 3..].starts_with(|c: char| ('0'..='7').contains(&c)))
            }),
        "no colours: {out:?}"
    );
    drop(keys);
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
    let home = tempfile::tempdir().unwrap();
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
