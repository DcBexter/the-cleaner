//! The view without a terminal, with the sample data: everything one can do, and pictures of it.

use super::*;
use cleaner_core::finding::Part;
use cleaner_core::schedule::Every;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use rust_bausteine::space::Action;
use std::io::Write;

#[path = "../../tests/pictures/mod.rs"]
mod pictures;

fn sample() -> Tui {
    let mut tui = Tui::new(World::Sample, Settings::default(), None, None);
    tui.look = draw::Look { colors: true, signs: true };
    settle(&mut tui);
    tui
}

/// Until nothing in the background is left.
fn settle(tui: &mut Tui) {
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while tui.is_busy() {
        assert!(std::time::Instant::now() < end, "it never ends");
        std::thread::sleep(Duration::from_millis(1));
        tui.collect();
        if tui.tab == Tab::Space {
            // its view takes in what is new when it is drawn
            screen(tui, 80, 24);
        }
    }
}

fn screen(tui: &mut Tui, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|frame| tui.draw(frame)).unwrap();
    let buffer = term.backend().buffer();
    let mut out = String::new();
    for y in 0..height {
        let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
        out += line.trim_end();
        out.push('\n');
    }
    out
}

fn small(tui: &mut Tui) -> String {
    screen(tui, 80, 24)
}

/// One key after the other, and everybody sees what came of the one before.
fn press(tui: &mut Tui, keys: &str) {
    for key in keys.chars() {
        small(tui);
        tui.key(match key {
            '\n' => KeyCode::Enter.into(),
            '\x1b' => KeyCode::Esc.into(),
            '\t' => KeyCode::Tab.into(),
            '↓' => KeyCode::Down.into(),
            '→' => KeyCode::Right.into(),
            '←' => KeyCode::Left.into(),
            '⌦' => KeyEvent::new(KeyCode::Delete, KeyModifiers::SHIFT),
            other => KeyCode::Char(other).into(),
        });
        settle(tui);
        tui.collect();
    }
}

#[test]
fn pictures_of_every_part() {
    let mut tui = sample();
    pictures::check("clean", &small(&mut tui));
    press(&mut tui, "↓↓");
    pictures::check("clean-finding", &small(&mut tui));
    pictures::check("clean-wide", &screen(&mut tui, 120, 30));
    press(&mut tui, "\n");
    pictures::check("clean-question", &small(&mut tui));
    press(&mut tui, "y");
    pictures::check("clean-result", &small(&mut tui));
    press(&mut tui, "\x1b2\n");
    // the invented drive has the folders of this system, so there is only one picture
    if cfg!(windows) {
        pictures::check("space", &small(&mut tui));
    }
    press(&mut tui, "3");
    pictures::check("programs", &small(&mut tui));
    press(&mut tui, "4");
    pictures::check("background", &small(&mut tui));
    press(&mut tui, "f");
    pictures::check("background-advised", &small(&mut tui));
    press(&mut tui, "5");
    pictures::check("speed", &small(&mut tui));
    press(&mut tui, "6");
    pictures::check("history", &small(&mut tui));
    press(&mut tui, "s");
    pictures::check("settings", &small(&mut tui));
    press(&mut tui, "\x1b?");
    pictures::check("help", &screen(&mut tui, 80, 40).replace(PROGRAM.version, "0.0.0"));
}

#[test]
fn findings_appear_while_the_search_runs_and_the_chosen_one_stays() {
    let mut tui = sample();
    let all = std::mem::take(&mut tui.found);
    tui.ticked.clear();
    let (send, wait) = std::sync::mpsc::channel::<Vec<Found>>();
    tui.search = Some(Stream::start(move |_, found| wait.iter().for_each(|some| some.into_iter().for_each(found))));
    let bring = |tui: &mut Tui, some: &[Found]| {
        let before = tui.found.len();
        send.send(some.to_vec()).unwrap();
        while tui.found.len() < before + some.len() {
            tui.collect();
        }
    };
    let safe: Vec<Found> = all.into_iter().filter(|one| one.finding.risk == Risk::Safe).collect();
    bring(&mut tui, &safe[..1]);
    tui.changed = false;
    let first = small(&mut tui);
    assert!(first.contains("Sucht …") && first.contains("von 1 Fund,"), "{first}");
    tui.collect();
    assert!(!tui.changed, "nothing new, nothing to draw");
    tui.key(KeyCode::Down.into());
    bring(&mut tui, &safe[1..]);
    assert!(tui.changed);
    small(&mut tui);
    assert_eq!(tui.list().key, safe[0].finding.id);
    drop(send);
    settle(&mut tui);
    assert!(!small(&mut tui).contains("Sucht …") && !tui.is_busy());
}

#[test]
fn nothing_happens_without_an_answer() {
    let mut tui = sample();
    let all = tui.found.len();
    press(&mut tui, "\n\x1b");
    assert!(tui.ask.is_none() && tui.found.len() == all);
    // keys that are neither yes nor no, also those that mean something elsewhere
    press(&mut tui, "\nzj\n ");
    assert!(tui.ask.is_some() && tui.found.len() == all);
    press(&mut tui, "\x1b");

    press(&mut tui, "/gradle\n↓ \n");
    let ask = small(&mut tui);
    assert!(ask.contains("Kostet etwas") && ask.contains("Gradle") && ask.contains("java"), "{ask}");
    press(&mut tui, "y");
    let done = small(&mut tui);
    assert!(done.contains("Erledigt:") && done.contains("Braucht Adminrechte"), "{done}");
    // What needs rights stays, and says why.
    assert!(tui.found.len() < all && tui.found.iter().any(|one| one.finding.id == "own:system-temp"));
    press(&mut tui, "\x1b\x1b/dateien des systems\n↓");
    assert!(small(&mut tui).contains("Blieb offen: Braucht Adminrechte"));
}

#[test]
fn traces_are_never_ticked_and_say_that_there_is_no_backup() {
    let mut tui = sample();
    let trace = |tui: &Tui| tui.chosen().iter().any(|one| one.finding.area == Area::Traces);
    assert!(!trace(&tui));
    press(&mut tui, "ffff");
    assert_eq!(tui.area, Some(Area::Traces));
    // all that is on the screen: takes no trace, because we recommend none
    press(&mut tui, "a");
    assert!(!trace(&tui));
    press(&mut tui, "/chrome: verlauf\n↓ \n");
    assert!(trace(&tui));
    let ask = small(&mut tui);
    assert!(ask.contains("keine Sicherung") && ask.contains("Chrome: Verlauf"), "{ask}");
}

#[test]
fn ticks_and_hidden_findings_are_kept_in_the_settings() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    let mut tui = sample();
    tui.file = Some(file.clone());
    press(&mut tui, "↓ ");
    let id = Settings::load(&file).unwrap().ticks.into_keys().next().unwrap();
    assert!(!tui.ticked.contains(&id));
    press(&mut tui, "←↓n");
    let set = Settings::load(&file).unwrap();
    assert!(set.ignored.contains(&id) && set.extra::<Extra>().hidden.contains_key(&id));
    assert!(!tui.found.iter().any(|one| one.finding.id == id) && small(&mut tui).contains("nicht mehr vorgeschlagen"));
    press(&mut tui, "r");
    assert!(!tui.found.iter().any(|one| one.finding.id == id), "hidden in the next search too");

    // and back again: the last row of the settings
    press(&mut tui, "s");
    tui.key(KeyCode::End.into());
    press(&mut tui, " \x1br");
    assert!(Settings::load(&file).unwrap().ignored.is_empty());
    assert!(tui.found.iter().any(|one| one.finding.id == id));
}

/// Whatever is kept as somebody's own choice counts for good, also when we would no longer recommend it.
#[test]
fn a_tick_we_recommend_anyway_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    let mut tui = sample();
    tui.file = Some(file.clone());
    let ours = tui.ticked.clone();
    press(&mut tui, "a");
    assert!(tui.ticked.len() < ours.len() && !Settings::load(&file).unwrap().ticks.is_empty());
    press(&mut tui, "a");
    assert_eq!((&tui.ticked, Settings::load(&file).unwrap().ticks), (&ours, Default::default()));
    // one alone, away and back again
    press(&mut tui, "↓ ");
    assert_eq!(Settings::load(&file).unwrap().ticks.len(), 1);
    tui.key(KeyCode::Up.into());
    press(&mut tui, " ");
    assert_eq!((&tui.ticked, Settings::load(&file).unwrap().ticks), (&ours, Default::default()));
}

/// What an undone run brings back was looked up before, so it has to be looked up again.
#[test]
fn after_undoing_nothing_shows_how_it_was_before() {
    let mut tui = sample();
    let (id, all) = (tui.found[0].finding.id.clone(), tui.found.len());
    press(&mut tui, "4/schnellstart\n y");
    let is_off = |tui: &Tui| tui.items.iter().any(|item| get(&item.title).contains("Schnellstart") && !item.on);
    assert!(is_off(&tui));
    // both as after a cleaning
    tui.found.retain(|one| one.finding.id != id);
    press(&mut tui, "\x1b6\ny");
    assert!(small(&mut tui).contains("Zurückgeholt: 7 Änderungen"));
    assert_eq!(tui.found.len(), all);
    press(&mut tui, "4");
    assert!(!is_off(&tui));
}

#[test]
fn settings_can_be_changed() {
    let mut tui = sample();
    press(&mut tui, "s ");
    assert!(!tui.set.log);
    press(&mut tui, "↓↓ ");
    assert!(tui.extra.update.off && tui.set.extra::<Extra>().update.off);
    press(&mut tui, "↓ ");
    let every = |tui: &Tui| tui.setup.as_ref().and_then(|setup| setup.facts.as_ref()?.every);
    assert_eq!(every(&tui), None, "after the month comes none");
    press(&mut tui, " ");
    assert_eq!(every(&tui), Some(Every::Week));
    press(&mut tui, "↓↓ https://www.Example.com/login?x=1\n");
    press(&mut tui, " not a site\n");
    assert!(tui.bad);
    assert_eq!(tui.set.keep_sites, ["example.com"]);
    // the letters above were typed and not taken for keys
    assert!(!tui.quit && tui.setup.is_some());
    press(&mut tui, "↓ ");
    assert!(tui.set.keep_sites.is_empty());

    // a folder of ones own, its age, and out again
    let dir = tempfile::tempdir().unwrap();
    press(&mut tui, &format!(" {}/nowhere\n", dir.path().display()));
    assert!(tui.bad && tui.set.folders.is_empty());
    press(&mut tui, &format!(" \"{}\"\n", dir.path().display()));
    assert_eq!(tui.set.folders.iter().map(|one| (&*one.path, one.days)).collect::<Vec<_>>(), [(dir.path(), 0)]);
    press(&mut tui, "↓  ");
    assert_eq!(tui.set.folders[0].days, 7);
    press(&mut tui, "x");
    assert!(tui.set.folders.is_empty() && tui.setup.is_some());
}

#[test]
fn a_program_goes_and_its_leftovers_after_another_question() {
    let mut tui = sample();
    press(&mut tui, "3/sternenflotte\n\n");
    let ask = small(&mut tui);
    assert!(ask.contains("Sternenflotte") && ask.contains("Deinstallationsprogramm"), "{ask}");
    // First the result, the next question waits behind it.
    press(&mut tui, "y");
    let page = small(&mut tui);
    assert!(tui.ask.is_none() && page.contains("Erledigt:") && page.contains("noch eine Frage"), "{page}");
    press(&mut tui, "\x1b");
    let ask = small(&mut tui);
    assert!(ask.contains("Reste gefunden"), "{ask}");
    press(&mut tui, "y");
    assert!(small(&mut tui).contains("Erledigt:"));
    // One that is needed says why.
    press(&mut tui, "\x1b\x1b/grafiktreiber\n\n");
    assert!(tui.ask.is_none() && small(&mut tui).contains("Andere Programme oder das System brauchen es."));
}

#[test]
fn background_speed_and_history_do_what_they_say() {
    let mut tui = sample();
    press(&mut tui, "4/schnellstart\n ");
    assert!(small(&mut tui).contains("abschalten?"));
    press(&mut tui, "y");
    assert!(small(&mut tui).contains("Federleicht PDF Schnellstart ist aus."));
    press(&mut tui, "\x1b/anmeldung\n ");
    assert!(tui.ask.is_none() && tui.bad, "locked");
    // a card leads to the part that helps
    press(&mut tui, "5↓\n");
    assert_eq!(tui.tab, Tab::Background);
    press(&mut tui, "6");
    let at = tui.runs.iter().position(|run| run.undoable > 0).unwrap();
    press(&mut tui, &"↓".repeat(at));
    press(&mut tui, "\n");
    assert!(small(&mut tui).contains("Diesen Lauf zurückholen?"));
    press(&mut tui, "y");
    assert!(small(&mut tui).contains("Zurückgeholt:"));
}

/// From a finding to its folder, and what is chosen there goes after a question. The sign leads back to the finding.
#[test]
fn a_folder_is_shown_deleted_and_leads_back_to_its_finding() {
    let mut tui = sample();
    press(&mut tui, "/wetterstation\n↓o");
    assert_eq!(tui.tab, Tab::Space);
    let picture = small(&mut tui);
    assert!(
        picture.contains("target") && picture.contains("[6,5 GB]") && picture.contains("wetterstation"),
        "{picture}"
    );
    press(&mut tui, "m");
    assert!(tui.tab == Tab::Clean && tui.list().query.is_empty());
    assert!(small(&mut tui).contains("► [x] wetterstation (Rust)"));

    press(&mut tui, "2⌦");
    let ask = small(&mut tui);
    assert!(ask.contains("Endgültig löschen?") && ask.contains("target"), "{ask}");
    let tree = tui.space.view.session.tree().unwrap().clone();
    let target = tree.find(&[cleaner_core::demo::path("Projekte/wetterstation/target")])[0].unwrap();
    let (all, goes) = (tree.node(0).files, tree.node(target).files);
    drop(tree);
    press(&mut tui, "\n");
    assert!(tui.job.is_none() && !small(&mut tui).contains("Endgültig löschen?"), "Enter is no yes here");
    press(&mut tui, "⌦j");
    assert!(small(&mut tui).contains("gelöscht."));
    assert_eq!(tui.space.view.session.tree().unwrap().node(0).files, all - goes);
    // what everything else stands on stays, and the reason is there
    press(&mut tui, "\x1b\x1b\x1b\x1b\x1b");
    press(&mut tui, "\n⌦");
    let why = small(&mut tui);
    assert!(why.contains("Bleibt besser stehen") && why.contains("Das System oder viele Programme"), "{why}");
}

#[test]
fn a_folder_can_be_typed_and_a_crash_never_says_that_something_is_gone() {
    let mut tui = sample();
    press(&mut tui, "2gD:q\x1b");
    assert!(!tui.quit && tui.space.folder.is_none());
    press(&mut tui, "gx\n");
    assert!(tui.space.view.session.tree().is_some());
    press(&mut tui, "/ubuntu\n⌦");
    let files = tui.space.view.session.tree().unwrap().node(0).files;
    let paths = match tui.space.view.session.answer(true) {
        Some(Action::Delete { paths, .. }) => paths,
        other => panic!("{other:?}"),
    };
    let findings = tui.world.chosen(&paths, rust_bausteine::files::Way::ForGood);
    let crash = Stream::<Report>::once(|_| panic!("on purpose"));
    tui.job = Some(Job { then: Then::Chosen(paths, findings), stream: crash, total: 1 });
    settle(&mut tui);
    let picture = small(&mut tui);
    assert!(picture.contains("mittendrin abgebrochen"), "{picture}");
    assert_eq!(tui.space.view.session.tree().unwrap().node(0).files, files);
}

#[test]
fn cancelling_waits_for_the_end_of_the_step() {
    let mut tui = sample();
    let slow = Stream::once(|progress: &Progress| {
        while !progress.cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        Report::default()
    });
    tui.job = Some(Job { then: Then::Clean(Vec::new()), stream: slow, total: 3 });
    let picture = small(&mut tui);
    assert!(picture.contains("Räumt auf …") && picture.contains("0/3") && picture.contains("abbrechen"), "{picture}");
    // A question that comes by itself waits until the work is done, and a second job cannot start meanwhile.
    tui.ask_later(Ask::new("?", Vec::new(), Then::Clear));
    assert!(tui.ask.is_none());
    tui.key(KeyCode::Enter.into());
    assert!(tui.ask.is_none());
    tui.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(tui.quit && tui.job.is_some(), "it goes on until the step is done");
    settle(&mut tui);
    assert!(tui.job.is_none());
}

/// Whoever types on while a question comes up has not read it.
#[test]
fn keys_from_before_a_question_do_not_answer_it() {
    let mut tui = sample();
    let all = tui.found.len();
    small(&mut tui);
    // both arrive before anything is drawn again, as over a slow connection
    for key in ['\n', 'y'] {
        tui.key(if key == '\n' { KeyCode::Enter.into() } else { KeyCode::Char(key).into() });
    }
    assert!(tui.ask.is_some() && tui.job.is_none());
    press(&mut tui, "\x1b");

    // The package manager needs a moment, and somebody has begun to search.
    press(&mut tui, "3/");
    let (program, finding) = (tui.programs[0].clone(), tui.found[0].finding.clone());
    tui.ask_removal(program, Some(finding));
    press(&mut tui, "yy");
    assert!(tui.ask.is_none() && tui.list().query == "yy" && tui.job.is_none());
    press(&mut tui, "\n");
    assert!(tui.ask.is_some());
    // It does not take the place of another one either.
    tui.ask_leftovers(vec![tui.found[1].finding.clone()]);
    assert!(small(&mut tui).contains("entfernen?") && tui.later.len() == 1);
    press(&mut tui, "\x1b");
    assert!(small(&mut tui).contains("Reste gefunden"));
    assert_eq!(tui.found.len(), all);
}

#[test]
fn a_long_question_is_read_to_its_end_before_the_yes() {
    let mut tui = sample();
    let mut finding = tui.found[0].finding.clone();
    let part = finding.parts[0].clone();
    finding.parts = (0..130).map(|n| Part { name: format!("package-{n}"), ..part.clone() }).collect();
    let program = tui.programs.first().cloned().unwrap_or_else(|| cleaner_core::demo::programs().remove(0));
    tui.ask_removal(program, Some(finding));
    let first = small(&mut tui);
    assert!(first.contains("package-3") && first.contains("erst zu Ende lesen") && !first.contains("y ja"), "{first}");
    press(&mut tui, "y");
    assert!(tui.ask.is_some() && tui.job.is_none(), "nobody has seen the rest");
    let mut names = HashSet::new();
    for _ in 0..20 {
        names.extend(small(&mut tui).split_whitespace().filter(|word| word.starts_with("package-")).map(String::from));
        tui.key(KeyCode::PageDown.into());
    }
    assert_eq!(names.len(), 130, "every one was on the screen");
    assert!(small(&mut tui).contains("y ja"));
    press(&mut tui, "y");
    assert!(tui.ask.is_none());
}

#[test]
fn what_must_be_named_is_ticked_only_for_now_and_named_in_the_question() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    let named: Vec<Finding> = cleaner_core::demo::findings().into_iter().filter(must_be_named).collect();
    // ticked weeks ago, by an earlier version or in the window
    let mut set = Settings::default();
    set.ticks = named.iter().map(|one| (one.id.clone(), true)).collect();
    let mut tui = Tui::new(World::Sample, set, None, Some(file.clone()));
    settle(&mut tui);
    assert!(!tui.chosen().iter().any(|one| must_be_named(&one.finding)));

    let all: Vec<_> = named.iter().map(|one| (one.id.clone(), true)).collect();
    tui.tick(all);
    assert_eq!(tui.chosen().iter().filter(|one| must_be_named(&one.finding)).count(), named.len());
    assert!(!file.exists(), "not in the settings");
    press(&mut tui, "\n");
    let ask = screen(&mut tui, 100, 80);
    for one in &named {
        assert!(ask.contains(get(&one.title)), "{} is missing in\n{ask}", get(&one.title));
    }
}

#[test]
fn lost_settings_are_noticed_and_never_touched() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    assert_eq!(work::settings(&file), Ok(Settings::default()), "never set anything");
    pictures::write(&file, "{");
    for _ in 0..2 {
        assert!(work::settings(&file).unwrap_err().contains("settings.json"));
    }
    assert!(file.exists(), "looking does not rename it");
    // the window does
    assert!(Settings::load(&file).is_err() && !file.exists());
    assert!(work::settings(&file).unwrap_err().contains("settings.damaged.json"));
    // Whoever sets something again starts anew.
    work::save(&Some(file.clone()), |set| set.log = false).unwrap();
    assert!(!work::settings(&file).unwrap().log);
}

#[test]
fn without_the_settings_nothing_is_ticked_and_nothing_is_saved_by_the_way() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    pictures::write(&file, "{");
    let why = work::settings(&file).unwrap_err();
    let mut tui = Tui::new(World::Sample, Settings::unread(), Some(why), Some(file.clone()));
    let first = small(&mut tui);
    assert!(first.contains("Nichts ist angehakt") && first.contains("beschädigt"), "{first}");
    settle(&mut tui);
    assert!(tui.chosen().is_empty());
    press(&mut tui, "↓ ");
    assert!(tui.chosen().len() == 1 && std::fs::read_to_string(&file).unwrap() == "{", "a tick changes no file");
    // On the page of the settings somebody means it.
    press(&mut tui, "s ");
    let set = Settings::load(&file).unwrap();
    assert!(!set.log && !tui.lost && set.keep_sites_lost, "which cookies stay is still not known");
    // Until somebody says that there is no such list.
    press(&mut tui, "↓↓↓↓↓");
    assert!(small(&mut tui).contains("Die Liste ging verloren"));
    press(&mut tui, "↓ ");
    assert!(!Settings::load(&file).unwrap().keep_sites_lost && !small(&mut tui).contains("Die Liste ging verloren"));
}

/// From one character to a large screen, nothing may crash, and what is chosen is always on it.
#[test]
fn every_size_works() {
    for tab in "123456s?".chars() {
        let mut tui = sample();
        press(&mut tui, &tab.to_string());
        for (width, height) in [(1, 1), (2, 2), (10, 3), (20, 8), (40, 12), (79, 23), (80, 24), (250, 80)] {
            screen(&mut tui, width, height);
        }
        press(&mut tui, "\x1b\n");
        for size in [(1, 1), (12, 5), (30, 9)] {
            screen(&mut tui, size.0, size.1);
        }
    }
    let mut tui = sample();
    press(&mut tui, "4");
    for _ in 0..tui.items.len() {
        press(&mut tui, "↓");
        assert!(small(&mut tui).contains('►'));
    }
}

#[test]
fn without_colours_and_signs_nothing_is_lost() {
    let mut tui = sample();
    tui.look = draw::Look { colors: false, signs: false };
    press(&mut tui, "↓");
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|frame| tui.draw(frame)).unwrap();
    for cell in &term.backend().buffer().content {
        assert!(cell.symbol().is_ascii(), "{}", cell.symbol());
        assert!(cell.fg == ratatui::style::Color::Reset && cell.bg == ratatui::style::Color::Reset);
    }
    let picture = small(&mut tui);
    assert!(picture.contains("> [x]") && picture.contains("[1 Aufraumen]"), "{picture}");
    press(&mut tui, "?");
    assert!(small(&mut tui).contains("^ v PgUp") && small(&mut tui).contains("1 - 6"));
}

#[test]
fn keys_give_way_in_a_narrow_terminal() {
    let mut tui = sample();
    let wide = screen(&mut tui, 200, 24);
    assert!(["nie zeigen", "Einstellungen", "neu"].iter().all(|key| wide.contains(key)));
    let narrow = small(&mut tui);
    assert!(["aufräumen", "Hilfe", "Ende"].iter().all(|key| narrow.contains(key)), "{narrow}");
}

/// The view looks at the copies in the background after the yes, and says only when it is drawn that they may go.
#[test]
fn duplicates_go_without_another_key() {
    let dir = tempfile::tempdir().unwrap();
    let twins = [(), ()].map(|()| {
        let mut twin = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        twin.write_all(&vec![7; 3_000_000]).unwrap();
        // Windows tells the size only after it was closed
        twin.into_temp_path()
    });
    let mut tui = sample();
    (tui.world, tui.space) = (World::Real, space::Space::new(World::Real));
    tui.found.clear();
    tui.show_space(dir.path());
    settle(&mut tui);
    press(&mut tui, "ua");
    tui.key(KeyEvent::new(KeyCode::Delete, KeyModifiers::SHIFT));
    settle(&mut tui);
    assert!(small(&mut tui).contains("Endgültig löschen?"), "{}", small(&mut tui));
    // other work goes on, so nothing is deleted here: it is enough that the program was told to
    let busy = Stream::once(|progress: &Progress| {
        while !progress.cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        Report::default()
    });
    tui.job = Some(Job { then: Then::Clear, stream: busy, total: 1 });
    tui.key(KeyCode::Char('j').into());
    assert!(tui.space.view.session.is_checking() && tui.note.is_empty());

    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while tui.note.is_empty() {
        assert!(std::time::Instant::now() < end, "nobody asked the view");
        tui.show_now(&mut term).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(tui.note.starts_with("Bitte warten"), "{}", tui.note);
    assert!(twins.iter().all(|twin| twin.exists()));
    tui.end();
    settle(&mut tui);
}
