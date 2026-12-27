//! Closes a program of its own, under a name nobody else has.

use cleaner_core::close::{close, in_the_way};
use std::process::{Command, Stdio};

#[test]
fn a_program_is_closed_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    // Linux keeps only 15 letters of a name.
    let name = format!("cl{}", std::process::id());
    let (from, args, file) = if cfg!(windows) {
        let system = std::env::var("SystemRoot").unwrap();
        (format!(r"{system}\System32\PING.EXE"), ["-n", "60", "127.0.0.1"].as_slice(), format!("{name}.exe"))
    } else {
        ("/usr/bin/sleep".to_owned(), ["60"].as_slice(), name.clone())
    };
    let program = dir.path().join(file);
    std::fs::copy(from, &program).unwrap();
    let mut finding = cleaner_core::demo::findings().remove(0);
    finding.busy = vec![name.clone(), "surely-not-here".to_owned()];
    assert_eq!(in_the_way(std::slice::from_ref(&finding)), []);

    let mut child = Command::new(program).args(args).stdout(Stdio::null()).spawn().unwrap();
    let way = in_the_way(&[finding]);
    assert_eq!(way.iter().map(|program| &program.name).collect::<Vec<_>>(), [&name]);
    // Somebody has to take note of the end, or Linux keeps the process in its list.
    let waiting = std::thread::spawn(move || child.wait());
    let names = [name];
    if cfg!(windows) {
        assert_eq!(close(&names, false, &|| false), names, "it has no window that could be closed");
        assert!(close(&names, true, &|| false).is_empty());
    } else {
        assert!(close(&names, false, &|| false).is_empty());
    }
    waiting.join().unwrap().unwrap();
}
