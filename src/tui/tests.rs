//! The view without a terminal, with the sample data: everything one can do, and pictures of it.

use super::*;
use cleaner_core::schedule::Every;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

#[path = "../../tests/pictures/mod.rs"]
mod pictures;

fn sample() -> Tui {
    let mut tui = Tui::new(World::Sample, Settings::default(), None);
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

fn press(tui: &mut Tui, keys: &str) {
    for key in keys.chars() {
        tui.key(match key {
            '\n' => KeyCode::Enter.into(),
            '\x1b' => KeyCode::Esc.into(),
            '\t' => KeyCode::Tab.into(),
            '↓' => KeyCode::Down.into(),
            '→' => KeyCode::Right.into(),
            '←' => KeyCode::Left.into(),
            other => KeyCode::Char(other).into(),
        });
        settle(tui);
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
    press(&mut tui, "\n");
    pictures::check("clean-result", &small(&mut tui));
    press(&mut tui, "\x1b2");
    pictures::check("programs", &small(&mut tui));
    press(&mut tui, "3");
    pictures::check("background", &small(&mut tui));
    press(&mut tui, "4");
    pictures::check("speed", &small(&mut tui));
    press(&mut tui, "5");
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
    assert!(first.contains("Sucht …") && first.contains("1 Fund,"), "{first}");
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
    // a key that is neither yes nor no
    press(&mut tui, "\nz");
    assert!(tui.ask.is_some() && tui.found.len() == all);
    press(&mut tui, "\x1b");

    // What costs something wants more than Enter.
    press(&mut tui, "/gradle\n↓ \n");
    let ask = small(&mut tui);
    assert!(ask.contains("Kostet etwas") && ask.contains("Gradle") && ask.contains("java"), "{ask}");
    press(&mut tui, "\n");
    assert!(tui.ask.is_some() && tui.found.len() == all);
    press(&mut tui, "j");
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
    assert!(ask.contains("keine Sicherung") && tui.ask.as_ref().is_some_and(|ask| ask.careful), "{ask}");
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
}

#[test]
fn a_program_goes_and_its_leftovers_after_another_question() {
    let mut tui = sample();
    press(&mut tui, "2/sternenflotte\n\n");
    let ask = small(&mut tui);
    assert!(ask.contains("Sternenflotte") && ask.contains("Deinstallationsprogramm"), "{ask}");
    press(&mut tui, "j");
    let ask = small(&mut tui);
    assert!(ask.contains("Reste gefunden"), "{ask}");
    press(&mut tui, "j");
    assert!(small(&mut tui).contains("Erledigt:"));
    // One that is needed says why.
    press(&mut tui, "\x1b\x1b/grafiktreiber\n\n");
    assert!(tui.ask.is_none() && small(&mut tui).contains("Andere Programme oder das System brauchen es."));
}

#[test]
fn background_speed_and_history_do_what_they_say() {
    let mut tui = sample();
    press(&mut tui, "3/schnellstart\n ");
    assert!(small(&mut tui).contains("abschalten?"));
    press(&mut tui, "\n");
    assert!(small(&mut tui).contains("Federleicht PDF Schnellstart ist aus."));
    press(&mut tui, "\x1b/anmeldung\n ");
    assert!(tui.ask.is_none() && tui.bad, "locked");
    // a card leads to the part that helps
    press(&mut tui, "4↓\n");
    assert_eq!(tui.tab, Tab::Background);
    press(&mut tui, "5");
    let at = tui.runs.iter().position(|run| run.undoable > 0).unwrap();
    press(&mut tui, &"↓".repeat(at));
    press(&mut tui, "\n");
    assert!(small(&mut tui).contains("Diesen Lauf zurückholen?"));
    press(&mut tui, "\n");
    assert!(small(&mut tui).contains("Zurückgeholt:"));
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
    // a second job cannot start meanwhile
    tui.key(KeyCode::Enter.into());
    assert!(tui.ask.is_none());
    tui.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(tui.quit && tui.job.is_some(), "it goes on until the step is done");
    settle(&mut tui);
    assert!(tui.job.is_none());
}

/// From one character to a large screen, nothing may crash, and what is chosen is always on it.
#[test]
fn every_size_works() {
    for tab in "12345s?".chars() {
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
    press(&mut tui, "3");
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
}

#[test]
fn keys_give_way_in_a_narrow_terminal() {
    let mut tui = sample();
    let wide = screen(&mut tui, 200, 24);
    assert!(["nie zeigen", "Einstellungen", "neu"].iter().all(|key| wide.contains(key)));
    let narrow = small(&mut tui);
    assert!(["aufräumen", "Hilfe", "Ende"].iter().all(|key| narrow.contains(key)), "{narrow}");
}
