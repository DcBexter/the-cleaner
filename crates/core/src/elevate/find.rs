//! From IDs back to findings: the helper searches itself and takes nothing else from the caller.

use super::{TICK, system};
use crate::background;
use crate::context::{self, Context, User};
use crate::finding::{Change, FileSet, Finding, Open, Plan};
use crate::programs;
use crate::progress::Progress;
use crate::rules;
use crate::scan::{Wanted, scan};
use crate::speed::{self, Card, Help};
use crate::sweep::files::may_delete_in;
use crate::text::{Text, t};
use std::collections::{BTreeMap, HashMap};
use std::mem;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;

#[derive(Debug, Default)]
pub(super) struct Found {
    /// In the order they were asked for, each with the ID it was asked for by
    pub findings: Vec<Finding>,
    /// What was not found again or needs no administrator rights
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

/// What the speed check can do itself. `scan` does not know it.
fn offered(card: Card) -> Option<Finding> {
    match card.help {
        Some(Help::Finding(finding)) => Some(*finding),
        _ => None,
    }
}

/// What the user can do himself never gets more rights. This process may do everything, so whether a finding has to do
/// with administrators at all is not enough: the system is asked what the caller may do.
fn for_us(mut finding: Finding) -> Answer {
    let easy = || t("Geht ohne Adminrechte", "Works without administrator rights");
    // ponytail: a source asks with the rights of this process whether a task can be changed, so here it never needs
    // them. Taken all the same: the scheduler does it and no path of the user is involved. Once `background` asks about
    // `context::caller`, `admin` alone decides.
    let is_task = |change: &Change| matches!(change, Change::Task { .. } | Change::TaskGone { .. });
    let tasks = matches!(&finding.plan, Plan::Changes(list) if !list.is_empty() && list.iter().all(is_task));
    if !finding.admin && !tasks {
        return Err(easy());
    }
    // An administrator who has the rights already only asks in the tests.
    if let (Plan::Files(sets), Some(caller)) = (&mut finding.plan, context::caller())
        && !system::has_rights(caller)
    {
        *sets = not_his(caller, mem::take(sets))
            .ok_or_else(|| t("Unklar, was Sie selbst löschen dürfen", "Unclear what you may delete yourself"))?;
        if sets.is_empty() {
            return Err(easy());
        }
    }
    Ok(finding)
}

/// Without the folders this user can clean himself. `None` when that cannot be found out.
fn not_his(user: &User, sets: Vec<FileSet>) -> Option<Vec<FileSet>> {
    system::as_caller(user, || sets.into_iter().filter(|set| !may_delete_in(&set.folder)).collect())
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

    let (cx, ways) = (Arc::new(cx), Arc::new(ways));
    let (background, program) = (|id: &str| id.starts_with("background:"), |id: &str| id.starts_with("program:"));
    let fix = |id: &str| id.starts_with("speed:");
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
    if asked.iter().any(|(_, id)| fix(id)) {
        let (cx, ways) = (Arc::clone(&cx), Arc::clone(&ways));
        sources.push(Box::new(move |tell| {
            speed::check(&cx, &|card| {
                if let Some(finding) = offered(card).filter(|finding| ways.contains_key(&finding.id)) {
                    tell(&finding.id.clone(), Ok(finding));
                }
            });
        }));
    }
    if asked.iter().any(|(_, id)| !background(id) && !program(id) && !fix(id)) {
        let (search, wanted) = (Arc::clone(&search), wanted.clone());
        sources.push(Box::new(move |tell| {
            scan(&cx, &wanted, &search, &|finding| {
                if ways.contains_key(&finding.id) {
                    tell(&finding.id.clone(), Ok(finding));
                }
            });
        }));
    }
    let mut answers = gather(sources, asked.len(), progress);
    search.cancel();

    for (given, id) in asked {
        let answer = answers.remove(&id).unwrap_or_else(|| {
            Err(if progress.cancelled() {
                t("Abgebrochen, nichts mehr angefasst", "Cancelled, nothing more touched")
            } else {
                t("Mit Adminrechten nicht wiedergefunden", "Not found again with administrator rights")
            })
        });
        match answer.and_then(for_us) {
            // The caller knows it by what it asked for.
            Ok(finding) => found.findings.push(Finding { id: given, ..finding }),
            Err(why) => found.open.push(Open { id: given, why }),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elevate::switch_to;
    use crate::finding::{Area, Risk, Way};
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

    /// Switching TRIM on is offered by the speed check, no search finds it.
    #[test]
    fn what_the_speed_check_offers_is_found_again() {
        let trim = Finding { id: "speed:trim".into(), admin: true, ..finding(Plan::Command(Vec::new())) };
        let card = |help| Card {
            id: "speed:trim".into(),
            level: speed::Level::Hint,
            title: Text::same("TRIM"),
            what: Text::same(""),
            measured: None,
            help,
        };
        let found = offered(card(Some(Help::Finding(Box::new(trim))))).expect("the finding of the card");
        assert_eq!(for_us(found).map(|finding| finding.id), Ok("speed:trim".into()));
        assert!(offered(card(Some(Help::Tab("clean")))).is_none() && offered(card(None)).is_none());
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

    #[test]
    fn a_cancelled_search_touches_nothing() {
        let progress = Progress::new();
        progress.cancel();
        let found = look_for(&["own:temp-windows"], &progress);
        assert!(found.findings.is_empty() && found.open[0].why.en.contains("Cancelled"));
    }

    /// A source that goes on for a minute after it found something.
    #[test]
    fn nobody_waits_for_the_rest_of_the_search() {
        let slow = || -> Vec<Source> {
            vec![Box::new(|tell| {
                tell("own:x", Ok(finding(Plan::Changes(Vec::new()))));
                thread::sleep(Duration::from_secs(60));
            })]
        };
        let started = Instant::now();
        assert!(gather(slow(), 1, &Progress::new()).contains_key("own:x"));
        let progress = Arc::new(Progress::new());
        let cancel = Arc::clone(&progress);
        thread::spawn(move || {
            thread::sleep(TICK);
            cancel.cancel();
        });
        assert_eq!(gather(slow(), 2, &progress).len(), 1, "cancelled with one still missing");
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

    /// The folder of a user and one of the system. On Linux this needs root.
    #[test]
    fn system_the_caller_keeps_what_he_can_delete_himself() {
        let own = tempfile::tempdir().unwrap();
        let system = std::path::PathBuf::from(if cfg!(windows) { r"C:\Windows\System32" } else { "/usr/bin" });
        let sets = [own.path(), &system].map(|folder| FileSet::all(folder.into(), Way::ForGood)).to_vec();
        let before = may_delete_in(&system);
        let Some(user) = system::tests::ordinary_user(own.path()) else { return };
        let left = not_his(&user, sets).expect("his rights");
        assert!(left.len() == 1 && left[0].folder == system);
        // Only that one thread had less rights.
        assert_eq!(may_delete_in(&system), before);
    }

    #[test]
    fn only_what_needs_these_rights_is_done() {
        let files = Plan::Files(vec![FileSet::all(std::env::temp_dir(), Way::ForGood)]);
        assert!(for_us(finding(files)).is_err());
        let task = Change::Task { path: "\\x".into(), on: false };
        assert!(for_us(finding(Plan::Changes(vec![task.clone()]))).is_ok());
        let unit = Change::Unit { name: "x".into(), user: true, on: false };
        assert!(for_us(finding(Plan::Changes(vec![task, unit]))).is_err());
        assert!(for_us(finding(Plan::Changes(Vec::new()))).is_err());
    }
}
