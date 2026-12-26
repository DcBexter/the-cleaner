//! From IDs back to findings: the helper searches itself and takes nothing else from the caller.

use super::{TICK, system};
use crate::background;
use crate::context::Context;
use crate::finding::{Finding, Open, Plan};
use crate::programs;
use crate::progress::Progress;
use crate::rules;
use crate::scan::{Wanted, scan};
use crate::speed;
use crate::sweep;
use crate::text::{Text, t};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;

#[derive(Debug, Default)]
pub(super) struct Found {
    /// In the order they were asked for, each with the ID it was asked for by
    pub findings: Vec<Finding>,
    /// What was not found again, and what this process never does
    pub open: Vec<Open>,
}

type Answer = Result<Finding, Text>;
/// Tells what it finds, by ID
type Source = Box<dyn FnOnce(&(dyn Fn(&str, Answer) + Sync)) + Send>;

/// `background:service:X=off`, see [`super::switch_to`]
fn split(given: &str) -> (&str, Option<bool>) {
    if given.starts_with("background:") {
        for (ending, to) in [("=on", true), ("=off", false)] {
            if let Some(id) = given.strip_suffix(ending) {
                return (id, Some(to));
            }
        }
    }
    (given, None)
}

/// Never just the other way: what the user saw may have changed since.
fn unclear() -> Text {
    t("Unklar, ob an oder aus. Nichts geändert", "Unclear whether on or off. Nothing changed")
}

fn switched(item: &background::Item, to: Option<bool>) -> Answer {
    let to = to.ok_or_else(unclear)?;
    if to == item.on {
        return Err(t("War schon so", "Was like that already"));
    }
    background::switch(item, to)
        .ok_or_else(|| item.locked.clone().unwrap_or_else(|| t("Lässt sich nicht umschalten", "Cannot be switched")))
}

fn removed(program: &programs::Program) -> Answer {
    programs::remove(program)
        .ok_or_else(|| program.needed.clone().unwrap_or_else(|| t("Lässt sich nicht entfernen", "Cannot be removed")))
}

/// Takes out of the plan what this process never does, and says so. The rest is carried out as a whole, also what the
/// caller could delete himself: he sees one finding, and nobody else would do what is left out here.
fn leave_out(plan: &mut Plan) -> Option<Text> {
    match plan {
        // The registry and the units of the user are his own business, and this process may run as somebody else.
        Plan::Changes(list) => {
            let all = list.len();
            list.retain(|change| !sweep::is_of_a_user(change));
            (list.len() < all).then(|| {
                t(
                    "Einträge des Benutzers ändert The Cleaner nur ohne Adminrechte",
                    "The Cleaner changes entries of the user only without administrator rights",
                )
            })
        }
        // Windows asks for these itself, with the name of the program that wants the rights.
        Plan::Command(list) if list.iter().any(|command| command.interactive) => {
            list.clear();
            Some(t(
                "Deinstallationsprogramme starten ohne Adminrechte",
                "Uninstallers start without administrator rights",
            ))
        }
        // It goes for whoever runs this, and that may be somebody else.
        #[cfg(windows)]
        Plan::App(_) => {
            *plan = Plan::Command(Vec::new());
            Some(t(
                "Apps aus dem Store entfernt The Cleaner nur ohne Adminrechte",
                "The Cleaner removes apps from the Store only without administrator rights",
            ))
        }
        _ => None,
    }
}

fn is_empty(plan: &Plan) -> bool {
    matches!(plan, Plan::Changes(list) if list.is_empty()) || matches!(plan, Plan::Command(list) if list.is_empty())
}

/// Asks all sources at once and comes back as soon as `count` IDs have an answer or somebody cancels. Nobody waits for
/// the threads: a source is busy with one large folder for seconds, and the end of the helper ends them too.
fn gather(sources: Vec<Source>, count: usize, progress: &Progress) -> HashMap<String, Answer> {
    let (tell, news) = mpsc::channel();
    for source in sources {
        let tell = tell.clone();
        thread::spawn(move || source(&|id, answer| _ = tell.send((id.to_owned(), answer))));
    }
    drop(tell);
    let mut answers = HashMap::with_capacity(count);
    while answers.len() < count && !progress.cancelled() {
        match news.recv_timeout(TICK) {
            Ok((id, answer)) => _ = answers.entry(id).or_insert(answer),
            Err(RecvTimeoutError::Timeout) => {}
            // All sources are done.
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    answers
}

/// `stamps`: how the caller knows the winapp2 entries, see [`rules::stamps`].
pub(super) fn find(
    cx: Context,
    ids: Vec<String>,
    stamps: &BTreeMap<String, String>,
    wanted: &Wanted,
    progress: &Progress,
) -> Found {
    let mut found = Found::default();
    let ours = rules::stamps(&cx, &ids);
    let mut asked = Vec::with_capacity(ids.len());
    let mut ways: HashMap<String, Option<bool>> = HashMap::with_capacity(ids.len());
    for given in ids {
        let (id, to) = split(&given);
        let id = id.to_owned();
        let known = ways.get(&id);
        let why = if known == Some(&to) {
            continue;
        } else if known.is_some() || (to.is_none() && id.starts_with("background:")) {
            unclear()
        } else if stamps.get(&id) != ours.get(&id) {
            t(
                "Diese Regel ist neuer als das Programm. Mit Adminrechten geht sie erst nach dem nächsten Update",
                "This rule is newer than the program. With administrator rights it only works after the next update",
            )
        } else {
            ways.insert(id.clone(), to);
            asked.push((given, id));
            continue;
        };
        found.open.push(Open { id: given, why });
    }

    cx.only(asked.iter().map(|(_, id)| id.clone()).collect());
    let (cx, ways) = (Arc::new(cx), Arc::new(ways));
    let (background, program) = (|id: &str| id.starts_with("background:"), |id: &str| id.starts_with("program:"));
    // What a card of the speed check offers. The search does not know it.
    let card = |id: &str| id.starts_with("speed:");
    let search = Arc::new(Progress::new());
    let mut sources: Vec<Source> = Vec::new();
    if asked.iter().any(|(_, id)| background(id)) {
        let (cx, ways) = (Arc::clone(&cx), Arc::clone(&ways));
        sources.push(Box::new(move |tell| {
            background::list(&cx, &|item| {
                if let Some(to) = ways.get(&item.id) {
                    tell(&item.id, switched(&item, *to));
                }
            });
        }));
    }
    if asked.iter().any(|(_, id)| program(id)) {
        let (cx, ways) = (Arc::clone(&cx), Arc::clone(&ways));
        sources.push(Box::new(move |tell| {
            programs::list(&cx, &|program| {
                if ways.contains_key(&program.id) {
                    tell(&program.id, removed(&program));
                }
            });
        }));
    }
    for (_, id) in asked.iter().filter(|(_, id)| card(id)) {
        let (cx, id) = (Arc::clone(&cx), id.clone());
        sources.push(Box::new(move |tell| {
            if let Some(offer) = speed::finding(&cx, &id) {
                tell(&id, Ok(offer));
            }
        }));
    }
    if asked.iter().any(|(_, id)| !background(id) && !program(id) && !card(id)) {
        let (search, wanted) = (Arc::clone(&search), wanted.clone());
        sources.push(Box::new(move |tell| {
            scan(&cx, &wanted, &search, &|finding| {
                if ways.contains_key(&finding.id) {
                    tell(&finding.id.clone(), Ok(finding));
                }
            });
        }));
    }
    let mut answers = system::as_the_caller_sees_it(|| gather(sources, asked.len(), progress));
    search.cancel();

    for (given, id) in asked {
        let answer = answers.remove(&id).unwrap_or_else(|| {
            Err(if progress.cancelled() {
                t("Abgebrochen, nichts mehr angefasst", "Cancelled, nothing more touched")
            } else {
                t("Mit Adminrechten nicht wiedergefunden", "Not found again with administrator rights")
            })
        });
        match answer {
            Ok(mut finding) => {
                if let Some(why) = leave_out(&mut finding.plan) {
                    found.open.push(Open { id: given.clone(), why });
                }
                if !is_empty(&finding.plan) {
                    // The caller knows it by what it asked for.
                    found.findings.push(Finding { id: given, ..finding });
                }
            }
            Err(why) => found.open.push(Open { id: given, why }),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elevate::switch_to;
    use crate::finding::{Area, Change, FileSet, Fixed, Risk, Way};
    use std::time::{Duration, Instant};

    fn look_for(ids: &[&str], progress: &Progress) -> Found {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        let cx = Context::new();
        let stamps = rules::stamps(&cx, &ids);
        find(cx, ids, &stamps, &Wanted::all(), progress)
    }

    fn finding(plan: Plan) -> Finding {
        Finding::new("own:x", Area::System, Risk::Safe, Text::same("x"), t("", ""), t("", ""), plan)
    }

    #[test]
    fn a_switch_says_where_to() {
        assert_eq!(split(&switch_to("background:service:SysMain", false)), ("background:service:SysMain", Some(false)));
        assert_eq!(split(&switch_to("background:task:\\a=on", true)), ("background:task:\\a=on", Some(true)));
        assert_eq!(split("background:service:SysMain"), ("background:service:SysMain", None));
        assert_eq!(split("winapp2:x=on"), ("winapp2:x=on", None), "only entries that can be switched");
    }

    #[test]
    fn a_switch_that_does_not_say_where_to_changes_nothing() {
        let found = look_for(&["background:task:a", "background:task:b=on", "background:task:b=off"], &Progress::new());
        assert!(found.findings.is_empty());
        let open: Vec<_> = found.open.iter().map(|open| (open.id.as_str(), open.why.en.contains("Unclear"))).collect();
        let expected = [("background:task:a", true), ("background:task:b=off", true), ("background:task:b=on", false)];
        assert_eq!(open, expected);
    }

    #[test]
    fn what_is_not_there_stays_open_as_it_was_asked_for() {
        let ids = ["background:service:surely not here=off", "program:package:surely-not-here"];
        let found = look_for(&[ids, ids].concat(), &Progress::new());
        assert!(found.findings.is_empty());
        assert_eq!(found.open.iter().map(|open| open.id.clone()).collect::<Vec<_>>(), ids);
    }

    /// Switches TRIM off on a computer that is thrown away. The card appears, and the helper finds its way out by ID.
    #[cfg(windows)]
    #[test]
    fn system_what_a_card_offers_is_found_again() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let _turn = speed::TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let set = |value: &str| {
            let args = ["behavior", "set", "disabledeletenotify", value];
            let limits = crate::run::Limits { timeout: Duration::from_secs(60), max_output: 1 << 16 };
            let never = std::sync::atomic::AtomicBool::new(false);
            let out = crate::run::run(std::path::Path::new(r"C:\Windows\System32\fsutil.exe"), &args, limits, &never);
            assert!(out.unwrap().success());
        };
        set("1");
        let found = look_for(&["speed:trim"], &Progress::new());
        set("0");
        assert!(found.open.is_empty() && found.findings.len() == 1 && found.findings[0].id == "speed:trim");
    }

    #[test]
    fn a_cancelled_search_touches_nothing() {
        let progress = Progress::new();
        progress.cancel();
        let found = look_for(&["own:temp-windows"], &progress);
        assert!(found.findings.is_empty() && found.open[0].why.en.contains("Cancelled"));
    }

    /// A source that goes on for a minute after it found something. It cancels too, so its thread may start late.
    #[test]
    fn nobody_waits_for_the_rest_of_the_search() {
        let found = |count| {
            let progress = Arc::new(Progress::new());
            let cancel = Arc::clone(&progress);
            let slow: Source = Box::new(move |tell| {
                tell("own:x", Ok(finding(Plan::Changes(Vec::new()))));
                thread::sleep(TICK);
                cancel.cancel();
                thread::sleep(Duration::from_secs(60));
            });
            gather(vec![slow], count, &progress).len()
        };
        let started = Instant::now();
        assert_eq!(found(1), 1);
        assert_eq!(found(2), 1, "cancelled with one still missing");
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_rule_with_another_wording_is_left_alone() {
        let known = "winapp2:7-Zip *#1".to_owned();
        let ours = rules::stamps(&Context::new(), &[known.clone(), "winapp2:Surely Not Here *".into()]);
        assert_eq!(ours.keys().collect::<Vec<_>>(), [&known], "the class is no part of the name");
        for theirs in [BTreeMap::from([(known.clone(), "0123456789abcdef".to_owned())]), BTreeMap::new()] {
            let found = find(Context::new(), vec![known.clone()], &theirs, &Wanted::all(), &Progress::new());
            assert!(found.findings.is_empty() && found.open[0].why.en.contains("newer than the program"));
        }
    }

    /// Whatever the caller could do himself: he handed over the whole finding, so nobody else does the rest.
    #[test]
    fn a_finding_is_done_as_a_whole_except_for_entries_of_the_user() {
        let files = Plan::Files(vec![FileSet::all(std::env::temp_dir(), Way::ForGood)]);
        let mut same = files.clone();
        assert!(leave_out(&mut same).is_none() && same == files);

        let value = |hive: &str| Change::RegValue { key: format!(r"{hive}\Software\X"), name: "x".into() };
        let unit = |user| Change::Unit { name: "x".into(), user, on: false };
        let task = Change::Task { path: "\\x".into(), on: false };
        let mut mixed = Plan::Changes(vec![value("HKLM"), value("HKCU"), unit(true), unit(false), task.clone()]);
        assert!(leave_out(&mut mixed).is_some_and(|why| why.en.contains("only without")));
        assert_eq!(mixed, Plan::Changes(vec![value("HKLM"), unit(false), task]));
        assert!(leave_out(&mut mixed).is_none() && !is_empty(&mixed));
        let mut his = Plan::Changes(vec![value("HKCU")]);
        assert!(leave_out(&mut his).is_some() && is_empty(&his));

        let command = |interactive| Plan::Command(vec![Fixed { interactive, ..Fixed::default() }]);
        assert!(leave_out(&mut command(false)).is_none());
        let mut uninstaller = command(true);
        assert!(leave_out(&mut uninstaller).is_some() && is_empty(&uninstaller));
    }

    /// Only reads: one finding of every kind that needs these rights, one that is gone, and all of them together.
    /// `cargo test --release -p cleaner-core --lib measure_finding_again -- --ignored --nocapture`
    #[test]
    #[ignore = "measures this computer"]
    fn measure_finding_again() {
        let all = std::sync::Mutex::new(Vec::new());
        scan(&Context::new(), &Wanted::all(), &Progress::new(), &|finding| {
            if finding.admin {
                all.lock().unwrap().push(finding.id);
            }
        });
        let all = all.into_inner().unwrap();
        let kinds = ["own:", "generic:", "winapp2:", "orphan:"];
        let of = |kind: &str| all.iter().find(|id| id.starts_with(kind)).map(String::as_str);
        let look = |ids: &[&str]| {
            let started = Instant::now();
            let found = look_for(ids, &Progress::new());
            (started.elapsed(), found.findings.len())
        };
        for kind in kinds {
            let there = of(kind).map(|id| [(); 5].map(|()| look(&[id])));
            println!("{kind} {there:?}\n  gone {:?}", [(); 5].map(|()| look(&[&format!("{kind}gone")])));
        }
        println!("all {}: {:?}", all.len(), look(&all.iter().map(String::as_str).collect::<Vec<_>>()));
    }
}
