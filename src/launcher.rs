//! `the-cleaner` in a terminal means the program for the terminal. This is the only file outside of the core that starts
//! a program, and only the one beside it.
//!
//! Windows: the setup puts this program into the folder `bin`, the only one in the PATH. Beside `The Cleaner.exe` the
//! name would open the window. It only passes everything on, so an update need not replace it.
//! Linux: there the window itself is `the-cleaner` and calls [`go_on_in_terminal`] first.

use std::process::Command;

#[cfg_attr(not(windows), allow(dead_code, reason = "only the setup for Windows needs it"))]
fn main() {
    // Ctrl+C reaches both. The program for the terminal decides what it means, and the prompt must not come back before.
    let _listening = cleaner_core::stop::listen();
    let own = std::env::current_exe().unwrap_or_default();
    let cli = own.parent().and_then(|bin| bin.parent()).unwrap_or(&own).join("the-cleaner-cli.exe");
    let code = match Command::new(&cli).args(std::env::args_os().skip(1)).status() {
        Ok(end) => end.code().unwrap_or(1),
        Err(error) => {
            eprintln!("{}: {error}", cli.display());
            1
        }
    };
    // As it is: Windows says a crash with a number that does not fit into an `ExitCode`.
    std::process::exit(code);
}

/// Does `the-cleaner` with these arguments mean the terminal? `terminal`: it was started from one, `desktop`: there is
/// one to open a window on.
#[cfg(any(unix, test))]
fn is_for_terminal(args: &[String], terminal: bool, desktop: bool) -> bool {
    let for_window = args.iter().any(|arg| arg == "--window" || arg == "--screenshot");
    !for_window && (terminal || !desktop || !args.is_empty())
}

/// The window calls this first on Linux. When the terminal is meant, this process goes on as the program beside it that
/// is for the terminal. Comes back when the window is meant, or when there is no such program.
#[cfg(unix)]
#[allow(dead_code, reason = "the window calls it, not the launcher")]
pub fn go_on_in_terminal() {
    use std::io::{IsTerminal, stderr, stdin, stdout};
    use std::os::unix::process::CommandExt;
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into()).collect();
    let terminal = stdin().is_terminal() || stdout().is_terminal() || stderr().is_terminal();
    let desktop = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
    if is_for_terminal(&args, terminal, desktop)
        && let Ok(own) = std::env::current_exe()
    {
        let _ = Command::new(own.with_file_name("the-cleaner-cli")).args(std::env::args_os().skip(1)).exec();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_the_name_means_the_terminal() {
        let ask = |line: &str, terminal, desktop| {
            is_for_terminal(&line.split_whitespace().map(String::from).collect::<Vec<_>>(), terminal, desktop)
        };
        assert!(ask("", true, true) && ask("", false, false) && ask("scan --json", false, true));
        assert!(!ask("", false, true), "from the menu of the desktop");
        assert!(!ask("--window", true, true) && !ask("--screenshot a.png", true, false));
    }
}
