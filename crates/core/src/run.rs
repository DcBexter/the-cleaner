//! Der einzige Ort, der Programme startet. Absoluter Pfad, Argumente einzeln, keine Shell, Zeitlimit,
//! begrenzte Ausgabe, kein Fenster unter Windows und Abbruch über ein Flag. Beim Abbruch endet der ganze Prozessbaum:
//! unter Linux die Prozessgruppe, unter Windows ein Job-Objekt mit „beende alles, wenn der Griff schließt“.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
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

/// Der Prozessbaum eines Laufs: Gruppe unter Linux, Job-Objekt unter Windows. Er erfasst auch Enkelprozesse.
#[cfg(unix)]
struct Tree(u32);

#[cfg(unix)]
impl Tree {
    fn adopt(child: &std::process::Child) -> std::io::Result<Self> {
        // process_group(0) hat den Prozess zum Gruppenführer gemacht, seine Kennung ist die Gruppe.
        Ok(Self(child.id()))
    }

    fn kill(&self) {
        // SAFETY: killpg schickt nur ein Signal an die Gruppe mit dieser Kennung. Ist sie leer, kommt ein Fehler zurück, den wir ignorieren.
        // ponytail: Kennung kann nach dem Ende der Gruppe wiederverwendet werden. Das Fenster ist klein, der Zeitpunkt ist kurz vor dem Abbruch.
        unsafe {
            libc::killpg(self.0 as libc::pid_t, libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
struct Tree(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Tree {
    fn adopt(child: &std::process::Child) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        let io = |e: windows::core::Error| std::io::Error::other(e.message());
        // SAFETY: CreateJobObjectW ohne Namen und ohne Sicherheitsattribute. Der Griff gehört danach uns, Drop gibt ihn frei.
        let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }.map_err(io)?;
        let tree = Self(job);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: info lebt bis zum Aufruf und hat die Größe, die wir angeben.
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(io)?;
        // SAFETY: der Griff des Kindes lebt, solange das Kind lebt; der Aufrufer hält das Kind bis hierher.
        unsafe { AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())) }.map_err(io)?;
        Ok(tree)
    }

    fn kill(&self) {
        use windows::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: der Griff gehört uns, solange `self` lebt. Fehler ignorieren: das Kind kann schon beendet sein.
        let _ = unsafe { TerminateJobObject(self.0, 1) };
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        // SAFETY: der Griff wird genau hier einmal geschlossen.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Startet `program` mit `args`. Läuft die Zeit ab oder wird das Flag `stop` gesetzt, endet der ganze Baum.
pub fn run(program: &Path, args: &[&str], limits: Limits, stop: &AtomicBool) -> Result<Output, RunError> {
    if !program.is_absolute() {
        return Err(RunError::NotAbsolute);
    }
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: ein Konsolenfenster würde kurz aufblitzen
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(RunError::Spawn)?;
    let tree = match Tree::adopt(&child) {
        Ok(tree) => tree,
        Err(e) => {
            // Ohne Baum laufen wir nicht weiter, sonst bliebe ein Enkelprozess ohne Aufsicht.
            let _ = child.kill();
            let _ = child.wait();
            return Err(RunError::Spawn(e));
        }
    };
    let pipe = child.stdout.take();
    let max = limits.max_output;
    // Die Ausgabe wird immer weggelesen, sonst bliebe ein volles Rohr hängen. Gelesen wird in einem eigenen Thread.
    let (out_tx, out_rx) = mpsc::channel();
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
        let _ = out_tx.send(kept);
    });
    // Ein Wächter wartet auf das Kind. So fragt niemand im Takt nach, das Ende kommt sofort an.
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let code = child.wait().ok().and_then(|status| status.code());
        let _ = done_tx.send(code);
    });

    let deadline = Instant::now() + limits.timeout;
    let (mut timed_out, mut stopped) = (false, false);
    let code = loop {
        // Das Flag wird alle 20 ms gelesen, das Ende des Kindes weckt sofort.
        match done_rx.recv_timeout(Duration::from_millis(20)) {
            Ok(code) => break code,
            Err(RecvTimeoutError::Disconnected) => break None,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if stop.load(Ordering::Relaxed) {
            stopped = true;
        } else if Instant::now() >= deadline {
            timed_out = true;
        }
        if stopped || timed_out {
            tree.kill();
            let _ = done_rx.recv();
            break None;
        }
    };
    // Die Ausgabe kommt, sobald alle Schreiber des Rohrs weg sind. Ein Enkelprozess, der es offen hält, darf nicht warten lassen.
    let kept = out_rx.recv_timeout(Duration::from_millis(500)).unwrap_or_default();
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

    /// Ein Enkelprozess, der nach dem Abbruch noch eine Datei schreibt. Ist der Baum weg, bleibt sie aus.
    #[cfg(unix)]
    #[test]
    fn a_grandchild_is_stopped_with_its_parent() {
        let stop = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let script = format!("(sleep 1; touch '{}') & sleep 30", mark.display());
        let out = run(Path::new("/bin/sh"), &["-c", &script], limits(300), &stop).unwrap();
        assert!(out.timed_out);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!mark.exists(), "der Enkelprozess lebte nach dem Abbruch weiter");
    }

    /// Wie oben unter Windows: cmd startet PowerShell, PowerShell soll nach dem Abbruch nichts mehr schreiben.
    #[cfg(windows)]
    #[test]
    fn a_grandchild_is_stopped_with_its_parent() {
        let stop = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let cmd = Path::new(&system).join("System32").join("cmd.exe");
        let line = format!(
            "powershell -NoProfile -Command Start-Sleep -Seconds 2; New-Item -ItemType File -Path '{}'",
            mark.display()
        );
        let out = run(&cmd, &["/C", &line], limits(300), &stop).unwrap();
        assert!(out.timed_out);
        std::thread::sleep(Duration::from_millis(5000));
        assert!(!mark.exists(), "der Enkelprozess lebte nach dem Abbruch weiter");
    }
}
