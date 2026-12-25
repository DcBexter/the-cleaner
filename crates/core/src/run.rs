//! Der einzige Ort, der Programme startet. Absoluter Pfad, Argumente einzeln, keine Shell, Zeitlimit,
//! begrenzte Ausgabe, kein Fenster unter Windows und Abbruch über ein Flag.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout: Duration,
    /// so viele Bytes Ausgabe bleiben, der Rest wird weggelesen und verworfen
    pub max_output: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// Exit-Code, `None` bei Abbruch durch Zeitlimit oder Flag
    pub code: Option<i32>,
    pub stdout: String,
    pub timed_out: bool,
    pub stopped: bool,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

#[derive(Debug)]
pub enum RunError {
    /// Nur absolute Pfade, damit niemand über den Suchpfad ein fremdes Programm startet
    NotAbsolute,
    Spawn(std::io::Error),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAbsolute => write!(f, "Nur ein absoluter Pfad darf starten"),
            Self::Spawn(e) => write!(f, "Das Programm ließ sich nicht starten: {e}"),
        }
    }
}

/// Startet `program` mit `args`. Wird das Flag `stop` gesetzt oder läuft die Zeit ab, endet das Programm.
pub fn run(program: &Path, args: &[&str], limits: Limits, stop: &AtomicBool) -> Result<Output, RunError> {
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: ein Konsolenfenster würde kurz aufblitzen
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(RunError::Spawn)?;
    let pipe = child.stdout.take();
    let max = limits.max_output;
    // Die Ausgabe wird immer weggelesen, sonst bliebe ein volles Rohr hängen. Gelesen wird in einem eigenen Thread.
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut pipe) = pipe {
            let mut buf = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let room = max.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
            }
        }
        let _ = tx.send(kept);
    });

    let deadline = Instant::now() + limits.timeout;
    let (mut timed_out, mut stopped) = (false, false);
    let code = loop {
        if let Some(status) = child.try_wait().map_err(RunError::Spawn)? {
            break status.code();
        }
        if stop.load(Ordering::Relaxed) {
            stopped = true;
        } else if Instant::now() >= deadline {
            timed_out = true;
        }
        if stopped || timed_out {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    // Enkelprozesse können das Rohr offen halten. Dann bleibt die Ausgabe leer, der Aufruf blockiert nicht.
    let kept = rx.recv_timeout(Duration::from_millis(500)).unwrap_or_default();
    Ok(Output { code, stdout: String::from_utf8_lossy(&kept).into_owned(), timed_out, stopped })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(ms: u64) -> Limits {
        Limits { timeout: Duration::from_millis(ms), max_output: 16 }
    }

    #[test]
    fn a_relative_program_is_refused() {
        let stop = AtomicBool::new(false);
        assert!(matches!(run(Path::new("sleep"), &[], limits(1000), &stop), Err(RunError::NotAbsolute)));
    }

    #[cfg(unix)]
    #[test]
    fn output_is_cut_and_the_exit_code_is_kept() {
        let stop = AtomicBool::new(false);
        let out =
            run(Path::new("/bin/echo"), &["0123456789012345678901234567890123456789"], limits(5000), &stop).unwrap();
        assert!(out.success());
        assert_eq!(out.stdout.len(), 16);
    }

    #[cfg(unix)]
    #[test]
    fn a_slow_program_is_stopped_at_the_time_limit() {
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let out = run(Path::new("/bin/sleep"), &["30"], limits(200), &stop).unwrap();
        assert!(out.timed_out && out.code.is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn a_flag_stops_a_running_program() {
        let stop = AtomicBool::new(true);
        let out = run(Path::new("/bin/sleep"), &["30"], limits(60_000), &stop).unwrap();
        assert!(out.stopped && !out.timed_out);
    }
}
