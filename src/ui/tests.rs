//! The window with sample data, operated like a person does: by what it says aloud, with keyboard and mouse. Nothing
//! here reads or changes this computer.

use super::*;
use cleaner_core::finding::Risk;
use eframe::egui::accesskit::Role;
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use std::time::Instant;

type Rig = Harness<'static, Option<App>>;

fn rig(tab: Tab, size: [f32; 2]) -> Rig {
    let draw = move |ui: &mut Ui, app: &mut Option<App>| {
        let app = app.get_or_insert_with(|| {
            let icon = egui::IconData { rgba: vec![0; 4], width: 1, height: 1 };
            let mut app = App::new(ui.ctx(), Start { demo: true, ..Start::default() }, &icon);
            app.go(ui.ctx(), tab);
            app
        });
        app.frame(ui);
    };
    let setup = |ctx: &egui::Context| look::set_up(ctx, look::Density::Normal);
    let mut rig = Harness::builder().with_size(size).with_context_setup(setup).build_ui_state(draw, None);
    settle(&mut rig);
    rig
}

/// Until every thread has answered and the picture stands still.
fn settle(rig: &mut Rig) {
    let since = Instant::now();
    // a new dialog takes a picture to find its size, so once is not enough
    let mut still = 0;
    while still < 3 {
        rig.run_steps(2);
        let app = app(rig);
        let loading = app.programs.loading()
            || app.background.loading()
            || app.speed.loading()
            || app.history.loading()
            || app.options.loading();
        let working =
            loading || app.clean.searching() || app.job.is_some() || app.asking.is_some() || app.leftovers.is_some();
        still = if working || rig.ctx.has_requested_repaint() { 0 } else { still + 1 };
        assert!(since.elapsed() < Duration::from_secs(20), "the window never comes to rest");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn app(rig: &mut Rig) -> &mut App {
    rig.state_mut().as_mut().expect("drawn once")
}

fn press(rig: &mut Rig, key: Key) {
    rig.key_press(key);
    settle(rig);
}

fn click(rig: &mut Rig, role: Role, name: &str) {
    rig.get_by_role_and_label(role, name).click();
    settle(rig);
}

const ALL: [Tab; 6] = [Tab::Clean, Tab::Programs, Tab::Background, Tab::Speed, Tab::History, Tab::Settings];

/// Whoever cannot see the window hears a name for everything that can be operated.
#[test]
fn everything_that_can_be_operated_has_a_name() {
    for tab in ALL {
        let rig = rig(tab, [1060.0, 700.0]);
        let mut seen = 0;
        for node in rig.root().children_recursive() {
            let node = node.accesskit_node();
            let operated = [Role::Button, Role::CheckBox, Role::RadioButton, Role::Row, Role::Switch, Role::Tab];
            if operated.contains(&node.role()) || matches!(node.role(), Role::TextInput | Role::Link) {
                let name = node.label().unwrap_or_default();
                // the signs of the font are no words
                let words = name.chars().any(|c| c.is_alphanumeric());
                assert!(words && !name.chars().any(|c| ('\u{E000}'..='\u{F8FF}').contains(&c)), "{tab:?}: {name:?}");
                seen += 1;
            }
        }
        assert!(seen > 8, "{tab:?}: {seen}");
    }
}

/// Also in the smallest window, where German words are the longest.
#[test]
fn nothing_sticks_out_of_the_smallest_window() {
    for tab in ALL {
        let rig = rig(tab, [760.0, 520.0]);
        for shape in &rig.output().shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                let (rect, clip) = (text.visual_bounding_rect(), shape.clip_rect);
                if rect.is_positive() && rect.intersects(clip) {
                    let what = text.galley.text();
                    assert!(rect.left() >= -0.5 && rect.right() <= 760.5, "{tab:?}: {what:?} {rect:?}");
                    assert!(rect.right() <= clip.right() + 1.0, "{tab:?}: {what:?} is cut off, {rect:?} {clip:?}");
                }
            }
        }
    }
}

#[test]
fn the_list_can_be_operated_with_the_keyboard() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let first = app(&mut rig).clean.current().unwrap().finding.id.clone();
    rig.get_all_by_role(Role::Row).next().unwrap().focus();
    settle(&mut rig);
    press(&mut rig, Key::ArrowDown);
    let line = app(&mut rig).clean.current().unwrap();
    let (second, ticked) = (line.finding.id.clone(), line.ticked);
    assert_ne!(first, second);
    press(&mut rig, Key::Space);
    assert_eq!(app(&mut rig).clean.current().unwrap().ticked, !ticked);
    assert_eq!(app(&mut rig).set.ticks.get(&second), Some(&!ticked), "remembered for the next time");
    press(&mut rig, Key::Space);
    assert!(app(&mut rig).set.ticks.is_empty(), "back to ours, so nothing to remember");
    press(&mut rig, Key::ArrowUp);
    assert_eq!(app(&mut rig).clean.current().unwrap().finding.id, first);
    // the last row is a folded group; Enter opens it, and the rows below can be reached
    press(&mut rig, Key::End);
    assert!(app(&mut rig).clean.current().is_none());
    press(&mut rig, Key::Enter);
    press(&mut rig, Key::ArrowDown);
    assert_eq!(app(&mut rig).clean.current().unwrap().finding.risk, Risk::Touchy);
}

/// The box of a group never ticks traces by the way, nor rules nobody has reviewed, and touchy things have no such box.
#[test]
fn a_whole_group_is_ticked_without_traces_and_new_rules() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    click(&mut rig, Role::CheckBox, "Sicher: alles auswählen");
    for line in &app(&mut rig).clean.lines {
        let finding = &line.finding;
        let expected = finding.risk == Risk::Safe && finding.area != cleaner_core::Area::Traces && !finding.fresh;
        assert_eq!(line.ticked, expected, "{}", finding.id);
    }
    click(&mut rig, Role::CheckBox, "Sicher: alles auswählen");
    assert!(app(&mut rig).clean.lines.iter().all(|line| !line.ticked));
    assert!(rig.query_by_label("Heikel: alles auswählen").is_none());
}

#[test]
fn safe_things_go_without_a_question_and_the_rest_says_why_it_stayed() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let before = app(&mut rig).clean.lines.len();
    let button = say::clean_up(app(&mut rig).clean.chosen.bytes);
    click(&mut rig, Role::Button, &button);
    let app = app(&mut rig);
    assert!(app.dialog.is_none());
    let open: Vec<_> = app.clean.lines.iter().filter(|line| line.open.is_some()).collect();
    assert_eq!(open.len(), 3, "the sample leaves open what needs administrator rights");
    assert_eq!(before - app.clean.lines.len(), 19);
    rig.get_by_label("3 Funde blieben offen, die Gründe stehen in der Liste.");
}

#[test]
fn touchy_things_ask_first_and_enter_does_not_say_yes() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    app(&mut rig).clean.pick_for_picture(true);
    settle(&mut rig);
    let button = say::clean_up(app(&mut rig).clean.chosen.bytes);
    for key in [Key::Enter, Key::Escape] {
        click(&mut rig, Role::Button, &button);
        rig.get_by_label("Installationsdateien älter als ein Jahr");
        rig.get_by_label_contains("Lässt sich nicht zurückholen. Die Liste ist leer");
        press(&mut rig, key);
        assert!(app(&mut rig).dialog.is_none() && app(&mut rig).clean.lines.len() > 50, "{key:?}");
    }
    click(&mut rig, Role::Button, &button);
    click(&mut rig, Role::Button, "Aufräumen");
    assert!(app(&mut rig).clean.lines.len() < 50);
}

/// One question for all switches that need administrator rights.
#[test]
fn switches_with_administrator_rights_are_collected() {
    let mut rig = rig(Tab::Background, [1060.0, 700.0]);
    click(&mut rig, Role::Switch, "Suchindex");
    assert_eq!(app(&mut rig).background.waiting().len(), 1);
    rig.get_by_label("1 Änderung wartet auf Adminrechte");
    click(&mut rig, Role::Switch, "Suchindex");
    assert!(app(&mut rig).background.waiting().is_empty());
    // without them it happens at once
    click(&mut rig, Role::Switch, "Teams");
    assert!(app(&mut rig).background.waiting().is_empty() && app(&mut rig).dialog.is_none());
    rig.get_by_label("Teams, Autostart, Läuft, startet nicht von selbst, Kann aus");
}

#[test]
fn a_program_is_removed_after_a_question_and_its_leftovers_after_another() {
    let mut rig = rig(Tab::Programs, [1060.0, 700.0]);
    let row = rig.get_by_label_contains("Musikbox, ");
    row.click();
    settle(&mut rig);
    click(&mut rig, Role::Button, "Entfernen …");
    rig.get_by_label("Musikbox entfernen?");
    press(&mut rig, Key::Enter);
    rig.get_by_label("Reste von Musikbox");
    assert!(rig.query_by_label_contains("Musikbox, Musikbox").is_none(), "gone from the list");
    // nothing touchy is ticked, so there is nothing to say yes to
    press(&mut rig, Key::Enter);
    rig.get_by_label("Reste von Musikbox");
    click(&mut rig, Role::CheckBox, "Musikbox");
    click(&mut rig, Role::Button, "Reste entfernen");
    rig.get_by_label("Reste entfernt");
}

#[test]
fn hidden_suggestions_can_be_brought_back() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let id = app(&mut rig).clean.current().unwrap().finding.id.clone();
    let count = app(&mut rig).clean.lines.len();
    click(&mut rig, Role::Button, "Nicht mehr vorschlagen");
    assert_eq!(app(&mut rig).clean.lines.len(), count - 1);
    assert!(app(&mut rig).set.wanted().ignored.contains(&id) && app(&mut rig).clean.current().is_some());
    click(&mut rig, Role::Tab, "Einstellungen");
    click(&mut rig, Role::Button, "Wieder vorschlagen: wetterstation (Rust)");
    assert!(app(&mut rig).set.ignored.is_empty() && app(&mut rig).look.hidden.is_empty());
}

/// What was found before knows nothing of the new site and would delete its cookies.
#[test]
fn a_new_site_starts_the_search_again() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    app(&mut rig).clean.pick_for_picture(true);
    let ctx = rig.ctx.clone();
    app(&mut rig).act(&ctx, Act::Sites(Box::new(|settings| settings.keep_sites.push("example.com".into()))));
    assert!(app(&mut rig).clean.lines.is_empty() && app(&mut rig).clean.searching());
}

#[test]
fn settings_that_cannot_be_read_or_saved_are_explained() {
    let kept = problem_text(&Problem::Damaged { kept: "settings.damaged.json".into() }, Path::new(""));
    assert!(kept.starts_with("Die Einstellungen waren beschädigt") && kept.contains("settings.damaged.json"));
    // a folder can be read as a file on no system
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(matches!(Settings::load(folder), Err(Problem::Unreadable(_))));
    let refused = Settings::default().save(folder).unwrap_err();
    let text = save_text(&refused, folder);
    assert!(text.contains(UNREAD_HELP.0) && !text.contains(&refused.to_string()), "{text}");
    let full = std::io::Error::new(std::io::ErrorKind::StorageFull, "voll");
    let text = save_text(&full, Path::new("settings.json"));
    assert!(text.contains("settings.json") && text.ends_with("voll"), "{text}");
}

/// 5,000 findings, all of them unfolded: a picture, and one after something has changed. The goal is 4 ms with
/// optimisations; tests run without them and on busy computers, so the limit is wider there.
#[test]
fn five_thousand_findings_are_drawn_in_time() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let samples = cleaner_core::demo::findings();
    let clean = &mut app(&mut rig).clean;
    clean.lines = (0..5000)
        .map(|n| {
            let mut finding = samples[n % samples.len()].clone();
            finding.id = format!("{}:{n}", finding.id);
            finding.bytes += n as u64;
            clean::Line { ticked: finding.ticked, finding, running: None, open: None }
        })
        .collect();
    clean.unfold();
    rig.run_steps(3);
    let mut times: Vec<[f64; 2]> = (0..41)
        .map(|_| {
            let mut time = || {
                let since = Instant::now();
                rig.run_steps(1);
                since.elapsed().as_secs_f64() * 1000.0
            };
            let still = time();
            app(&mut rig).clean.touch();
            let since = Instant::now();
            rig.run_steps(1);
            [still, since.elapsed().as_secs_f64() * 1000.0]
        })
        .collect();
    let mut median = |which: usize| {
        times.sort_by(|a, b| a[which].total_cmp(&b[which]));
        times[times.len() / 2][which]
    };
    let (still, changed) = (median(0), median(1));
    println!("5,000 findings: {still:.2} ms a picture, {changed:.2} ms after a change");
    let limit = if cfg!(debug_assertions) { 40.0 } else { 4.0 };
    assert!(still < limit && changed < limit, "{still:.2} ms, {changed:.2} ms");
}
