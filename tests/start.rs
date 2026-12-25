//! On Linux the window itself is called `the-cleaner`. In a terminal that name means the program for the terminal, so
//! `main` has to pass on before anything else.
#![cfg(unix)]

use std::process::{Command, Stdio};

#[test]
fn the_window_goes_on_as_the_program_for_the_terminal() {
    // Neither a terminal nor a desktop, as on a server
    let ask = |program: &str| {
        let mut command = Command::new(program);
        command.arg("--version").stdin(Stdio::null()).env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
        let out = command.output().unwrap();
        (out.status.success(), String::from_utf8(out.stdout).unwrap())
    };
    let terminal = ask(env!("CARGO_BIN_EXE_the-cleaner-cli"));
    assert!(terminal.0 && !terminal.1.is_empty());
    assert_eq!(ask(env!("CARGO_BIN_EXE_the-cleaner")), terminal);
}
