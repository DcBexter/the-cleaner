//! The large things of the system, only through its own commands, never ticked. Every finding says in one sentence
//! what no longer works afterwards. The size is read before, wherever that goes without administrator rights.
//!
//! Update downloads, memory images and core dumps are plain files, so `rules/own/*-system.toml` has them.

#[cfg(unix)]
#[path = "linux.rs"]
mod os;
#[cfg(windows)]
#[path = "windows.rs"]
mod os;
#[cfg(windows)]
pub(crate) mod reg;
#[cfg(unix)]
pub(crate) use os::{ask_with, compare};
#[cfg(all(windows, test))]
pub(crate) use os::{ask_wmi, in_time};
#[cfg(windows)]
pub(crate) use os::{drive, system32};

use crate::context::Context;
use crate::finding::{Area, Finding, Fixed, Part, Plan, Risk};
use crate::text::Text;
use std::path::PathBuf;

pub fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    os::find(cx, found);
}

/// What a finding is, what is different afterwards, and where that is written.
struct Words {
    title: Text,
    what: Text,
    after: Text,
    source: &'static str,
}

/// A large thing of the system that `commands` remove. The commands are fixed in the code of this module, only names
/// of packages and numbers are filled in, each as an argument of its own.
fn large(id: &str, risk: Risk, words: Words, bytes: u64, parts: Vec<Part>, plan: Plan) -> Finding {
    debug_assert!(risk != Risk::Safe, "never ticked");
    let count = parts.len().max(1) as u64;
    let id = format!("system:{id}");
    let mut finding = Finding::new(&id, Area::System, risk, words.title, words.what, words.after, plan);
    finding.admin = true;
    finding.source = Some(words.source.to_owned());
    finding.measured(bytes, count, parts)
}

pub(crate) fn command(program: impl Into<PathBuf>, args: &[&str]) -> Fixed {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect();
    Fixed { program: program.into(), args, ..Fixed::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Progress;
    use crate::journal::Journal;
    use crate::run::{self, Limits};
    use std::collections::HashSet;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    /// Looks at this computer and starts nothing that changes it.
    #[test]
    fn what_is_found_here_is_sound() {
        let all = Mutex::new(Vec::new());
        find(&Context::new(), &|finding| all.lock().unwrap().push(finding));
        let all = all.into_inner().unwrap();
        let ids: HashSet<&str> = all.iter().map(|finding| finding.id.as_str()).collect();
        assert_eq!(ids.len(), all.len(), "every ID once");
        for finding in &all {
            let id = &finding.id;
            assert!(id.starts_with("system:") && finding.area == Area::System, "{id}");
            assert!(!finding.ticked, "{id} is never ticked");
            assert!(finding.source.is_some() && !finding.after.de.is_empty(), "{id}");
            match &finding.plan {
                Plan::Command(list) => {
                    assert!(!list.is_empty(), "{id}");
                    assert!(list.iter().all(|fixed| fixed.program.is_absolute() && fixed.program.exists()), "{id}");
                }
                Plan::DiskCleanup(parts) => assert!(!parts.is_empty(), "{id}"),
                plan => assert!(matches!(plan, Plan::Files(_)), "{id}"),
            }
        }
    }

    /// The rules have what is only files, so nothing here counts it a second time.
    #[test]
    fn plain_files_belong_to_the_rules() {
        let windows = include_str!("../../../../rules/own/windows-system.toml");
        let linux = include_str!("../../../../rules/own/linux-system.toml");
        for id in ["windows-update-downloads", "memory-dmp", "minidump-system", "livekernel-reports"] {
            assert!(windows.contains(&format!("id = \"{id}\"")), "{id}");
        }
        assert!(linux.contains("id = \"system-coredumps\""));
        assert!(!windows.contains("DeliveryOptimization"), "only a command empties it, see `windows.rs`");
    }

    /// Nobody can see it anywhere else, and the text asks to read the list.
    #[test]
    fn everything_a_command_removes_is_named() {
        let parts = (0..120).map(|nr| Part { name: format!("lib{nr}"), bytes: nr }).collect();
        let words = Words { title: Text::same("x"), what: Text::same("x"), after: Text::same("x"), source: "x" };
        let finding = large("x", Risk::Touchy, words, 1, parts, Plan::Command(Vec::new()));
        assert_eq!((finding.count, finding.parts.len(), finding.parts[0].bytes), (120, 120, 119));
    }

    /// Runs the commands of everything that is found and looks again. Only for computers that are thrown away.
    #[test]
    fn system_every_offer_does_what_it_says() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        #[cfg(windows)]
        os::plant();
        let look = || {
            let all = Mutex::new(Vec::new());
            find(&Context::new(), &|finding| all.lock().unwrap().push(finding));
            all.into_inner().unwrap()
        };
        let mut before = look();
        // Packages go before the package cache: what is no longer installed has no reason to stay in the cache.
        before.sort_by(|a, b| b.id.cmp(&a.id));
        for finding in &before {
            println!("{}: {} bytes, {} x {:?}", finding.id, finding.bytes, finding.count, finding.plan);
            let start = Instant::now();
            match &finding.plan {
                // The tests on Linux run as a user who may use sudo.
                Plan::Command(list) if finding.admin && !crate::context::is_elevated() => {
                    for fixed in list {
                        let args = [fixed.program.to_str().unwrap()].into_iter();
                        let args: Vec<&str> = args.chain(fixed.args.iter().map(String::as_str)).collect();
                        let limits = Limits { timeout: Duration::from_secs(600), max_output: 1 << 20 };
                        let out = run::run(Path::new("/usr/bin/sudo"), &args, limits, &AtomicBool::new(false)).unwrap();
                        assert_eq!(out.code, Some(0), "{}: {}", finding.id, out.stdout);
                    }
                }
                _ => {
                    let folder = tempfile::tempdir().unwrap();
                    let journal = Journal::new(folder.path().to_path_buf(), true);
                    let report = crate::sweep(std::slice::from_ref(finding), &journal, &Progress::new());
                    println!("  {report:?}");
                    assert!(report.open.is_empty(), "{}", finding.id);
                }
            }
            println!("  took {:?}", start.elapsed());
        }
        for left in look() {
            println!("left: {} {:?}", left.id, left.parts);
            let Some(old) = before.iter().find(|finding| finding.id == left.id) else { continue };
            // Without the packages from the first look others may have lost their purpose. The same ones must be gone.
            assert_eq!(left.id, "system:unneeded-packages", "still there");
            assert!(left.parts.iter().all(|part| old.parts.iter().all(|gone| gone.name != part.name)), "still there");
        }
    }

    /// `cargo test -p cleaner-core --release -- --ignored --nocapture show_the_system`
    #[test]
    #[ignore = "prints what is on this computer"]
    fn show_the_system() {
        for _ in 0..2 {
            let start = Instant::now();
            find(&Context::new(), &|finding| {
                let at = start.elapsed();
                println!("{at:?} {} {} bytes, {} x: {}", finding.id, finding.bytes, finding.count, finding.what.de);
                finding.parts.iter().take(5).for_each(|part| println!("    {} {}", part.bytes, part.name));
                println!("    {:?}", finding.plan);
            });
            println!("all after {:?}", start.elapsed());
        }
    }
}
