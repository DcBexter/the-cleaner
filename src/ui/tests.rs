//! The window with sample data, operated like a person does: by what it says aloud, with keyboard and mouse. Nothing
//! here reads or changes this computer.

use super::*;
use cleaner_core::finding::{Area, Done, Open, Risk};
use cleaner_core::text::Text;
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
            || app.options.loading()
            || (app.tab == Tab::Space && app.space.loading());
        let working =
            loading || app.clean.searching() || app.job.is_some() || app.asking.is_some() || app.leftovers.is_some();
        let working = working || app.quitting.is_some();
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

const ALL: [Tab; 7] = [Tab::Clean, Tab::Space, Tab::Programs, Tab::Background, Tab::Speed, Tab::History, Tab::Settings];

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

/// From a finding to its folder. What is chosen there goes after a question, and then the search runs again.
#[test]
fn a_folder_is_shown_deleted_and_leads_back_to_its_finding() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let ctx = rig.ctx.clone();
    let id = "project:rust:wetterstation";
    assert_eq!(app(&mut rig).clean.current().unwrap().finding.id, id);
    click(&mut rig, Role::Button, "Im Speicherplatz zeigen");
    assert_eq!(app(&mut rig).tab, Tab::Space);
    let files = |rig: &mut Rig| app(rig).space.session().unwrap().tree().unwrap().node(0).files;
    let before = files(&mut rig);
    // the signs were made with the findings, and what goes are the files of that folder
    let folder = cleaner_core::demo::path("Projekte/wetterstation/target");
    let session = app(&mut rig).space.session().unwrap();
    let at = session.tree().unwrap().find(&[folder])[0].unwrap();
    let mark = session.mark(at).unwrap().clone();
    let goes = session.tree().unwrap().node(at).files;
    assert_eq!((mark.text.as_str(), mark.bytes), ("Kann gefahrlos weg", 6_800_000 * 1024));
    let sign = app(&mut rig).space.sign(mark.id).unwrap().to_owned();
    assert_eq!(sign, id);
    app(&mut rig).clean.unfold();
    app(&mut rig).act(&ctx, Act::ShowFinding(sign));
    settle(&mut rig);
    assert!(app(&mut rig).tab == Tab::Clean && app(&mut rig).clean.current().unwrap().finding.id == id);

    app(&mut rig).go(&ctx, Tab::Space);
    settle(&mut rig);
    rig.key_press_modifiers(Modifiers::SHIFT, Key::Delete);
    settle(&mut rig);
    // Enter closes the question, it does not say yes
    press(&mut rig, Key::Enter);
    assert_eq!(files(&mut rig), before);
    rig.key_press_modifiers(Modifiers::SHIFT, Key::Delete);
    settle(&mut rig);
    click(&mut rig, Role::Button, "Endgültig löschen");
    assert_eq!(files(&mut rig), before - goes);
    assert!(!app(&mut rig).clean.lines.is_empty(), "searched again");

    // nothing is begun beside other work, and nothing is called gone then
    let paths = vec![cleaner_core::demo::path("Videos/Sommer 2026")];
    let session = app(&mut rig).space.session().unwrap();
    let ids = session.tree().unwrap().find(&paths).into_iter().flatten().collect();
    session.ask(ids, Way::Bin);
    settle(&mut rig);
    let Some(rust_bausteine::space::Action::Delete { paths, way }) =
        app(&mut rig).space.session().unwrap().answer(true)
    else {
        panic!("not asked")
    };
    hang(&mut rig, Doing::Clean, &["own:temp"]);
    app(&mut rig).act(&ctx, Act::DeleteChosen(paths, way));
    // the answer waits as long as a thread still draws the folders from the same tree; `settle` would wait for the work
    until(&mut rig, "the refusal", |app| !app.space.loading());
    rig.get_by_label_contains("Erst muss die laufende Arbeit fertig sein");
    assert_eq!(files(&mut rig), before - goes);
}

/// The news of an update needs room beside seven tabs, also in the smallest window.
#[test]
fn the_news_of_an_update_covers_no_tab() {
    for size in [[760.0, 520.0], [840.0, 600.0], [1060.0, 700.0]] {
        let mut rig = rig(Tab::Clean, size);
        let left = rig.get_by_label("Einstellungen").rect().left();
        assert!(rig.get_by_role_and_label(Role::Tab, "Verlauf").rect().right() <= left, "{size:?}: {left}");
        app(&mut rig).updater = Updater::new(update::Program { version: "1.0.0", ..PROGRAM });
        app(&mut rig).look.update.found = "1.10.12".into();
        settle(&mut rig);
        let tab = rig.get_by_role_and_label(Role::Tab, "Verlauf").rect();
        let news = rig.get_by_role_and_label(Role::Button, "Version 1.10.12 ist da").rect();
        let settings = rig.get_by_label("Einstellungen").rect();
        assert!(tab.right() <= news.left() && news.right() <= settings.left(), "{tab:?} {news:?} {settings:?}");
    }
}

/// The duplicates are one click away, and the way back leads to the folders.
#[test]
fn duplicates_have_a_tab_of_their_own() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    // the page of the disk space has a tab of this name as well, further down
    let top = |rig: &Rig, name: &str| {
        let tabs = rig.get_all_by_role_and_label(Role::Tab, name);
        tabs.min_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().rect().center()
    };
    let go = |rig: &mut Rig, name: &str| {
        let at = top(rig, name);
        rig.hover_at(at);
        rig.drag_at(at);
        rig.drop_at(at);
        settle(rig);
    };
    go(&mut rig, "Duplikate");
    assert!(app(&mut rig).in_front() == Tab::Duplicates);
    rig.get_by_label_contains("Erst ein Laufwerk oder einen Ordner wählen");
    go(&mut rig, "Speicherplatz");
    assert!(app(&mut rig).in_front() == Tab::Space && !app(&mut rig).space.on_duplicates());
}

/// The start gets no slower by a tab nobody has opened yet.
#[test]
fn nothing_of_the_disk_space_is_made_before_somebody_goes_there() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    assert!(app(&mut rig).space.session().is_none());
    press(&mut rig, Key::F5);
    assert!(app(&mut rig).space.session().is_none());
}

fn focused_rect(rig: &Rig) -> Option<egui::Rect> {
    rig.ctx.memory(|memory| memory.focused()).and_then(|id| rig.ctx.read_response(id)).map(|r| r.rect)
}

/// Whatever the Tab key leads to in the settings can be seen.
#[test]
fn a_page_scrolls_with_the_keyboard() {
    let mut rig = rig(Tab::Settings, [760.0, 520.0]);
    let mut low = 0;
    for _ in 0..40 {
        press(&mut rig, Key::Tab);
        let rect = focused_rect(&rig).expect("something has the keyboard");
        assert!(rect.top() >= 0.0 && rect.bottom() <= 520.0, "{rect:?}");
        low += usize::from(rig.query_by_label("Updates").is_some_and(|section| section.rect().top() < 520.0));
    }
    assert!(low > 0, "it came to the last section");
}

/// Everything a question lists can be read and unticked without a mouse.
#[test]
fn a_long_question_can_be_read_with_the_keyboard() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let some = |risk| {
        let one = cleaner_core::demo::findings().into_iter().find(|finding| finding.risk == risk).unwrap();
        (0..12).map(move |at| {
            let mut one = one.clone();
            (one.id, one.title) = (format!("x:{at}"), Text::same(format!("Fund Nummer {at}")));
            one
        })
    };
    app(&mut rig).dialog = Some(Dialog::Ask(Ask::leftovers("X", some(Risk::Costs).collect())));
    settle(&mut rig);
    let mut reached = std::collections::HashSet::new();
    for _ in 0..30 {
        press(&mut rig, Key::Tab);
        let focused = rig.root().children_recursive().find(|node| node.accesskit_node().is_focused());
        reached.extend(focused.and_then(|node| node.accesskit_node().label()).filter(|name| name.contains("Nummer")));
    }
    assert_eq!(reached.len(), 12, "{reached:?}");
    press(&mut rig, Key::Escape);

    app(&mut rig).dialog = Some(Dialog::Ask(Ask::clean(some(Risk::Touchy).collect())));
    settle(&mut rig);
    assert!(rig.query_by_label("Fund Nummer 11").is_none());
    rig.get_by_role_and_label(Role::Group, "Erklärung").focus();
    settle(&mut rig);
    for _ in 0..3 {
        press(&mut rig, Key::PageDown);
    }
    rig.get_by_label("Fund Nummer 11");
    assert!(app(&mut rig).dialog.is_some());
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

/// Space does the same as the box, also for what is touchy: with thousands of findings nobody wants to do that one by
/// one. The question afterwards names them all.
#[test]
fn space_on_a_group_ticks_all_of_it_and_nothing_else() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let touchy = |rig: &mut Rig| {
        let lines = &app(rig).clean.lines;
        assert!(lines.iter().any(|line| line.finding.risk == Risk::Touchy && !line.finding.fresh));
        lines.iter().filter(|line| line.finding.risk == Risk::Touchy && line.ticked).count()
    };
    rig.get_all_by_role(Role::Row).next().unwrap().focus();
    settle(&mut rig);
    press(&mut rig, Key::End);
    press(&mut rig, Key::Space);
    let all = app(&mut rig).clean.lines.iter().filter(|line| line.finding.risk == Risk::Touchy).count();
    assert_eq!(touchy(&mut rig), all);
    assert!(app(&mut rig).clean.chosen.ask);
    press(&mut rig, Key::Space);
    assert_eq!(touchy(&mut rig), 0);
    // one row up is "costs something", and there it works
    press(&mut rig, Key::ArrowUp);
    press(&mut rig, Key::Space);
    assert!(app(&mut rig).clean.lines.iter().any(|line| line.finding.risk == Risk::Costs && line.ticked));
    assert!(touchy(&mut rig) == 0 && !app(&mut rig).set.ticks.is_empty());
}

/// The box of a group never ticks traces by the way, nor rules nobody has reviewed.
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
    rig.get_all_by_role(Role::Row).next().unwrap().focus();
    settle(&mut rig);
    press(&mut rig, Key::End);
    rig.get_by_label("Heikel: alles auswählen");
}

#[test]
fn safe_things_go_without_a_question_and_the_rest_says_why_it_stayed() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let before = app(&mut rig).clean.lines.len();
    let button = say::clean_up(app(&mut rig).clean.chosen.bytes);
    click(&mut rig, Role::Button, &button);
    // nothing is lost for good, but a browser is in the way
    rig.get_by_label("Erst Programme schließen?");
    rig.get_by_role_and_label(Role::CheckBox, "Firefox");
    click(&mut rig, Role::Button, "Schließen und aufräumen");
    // what came of it fills the window until somebody goes on
    rig.get_by_label("3 Funde blieben offen");
    click(&mut rig, Role::Button, "Zur Liste");
    let app = app(&mut rig);
    assert!(app.dialog.is_none());
    let open: Vec<_> = app.clean.lines.iter().filter(|line| line.open.is_some()).collect();
    assert_eq!(open.len(), 3, "the sample leaves open what needs administrator rights");
    assert_eq!(before - app.clean.lines.len(), 20);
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
    // Java has no window, so it is not ticked, and what waits for it stays
    let with_java = |rig: &mut Rig| {
        let java = |line: &&clean::Line| line.finding.busy.contains(&"java".to_owned());
        app(rig).clean.lines.iter().filter(java).count()
    };
    assert_eq!(with_java(&mut rig), 1);
    click(&mut rig, Role::Button, "Schließen und aufräumen");
    assert_eq!(with_java(&mut rig), 1);
    assert!(app(&mut rig).clean.lines.len() < 50);
}

/// Several findings of one program are one row with one box, until somebody opens it.
#[test]
fn findings_of_one_program_share_a_row() {
    let mut rig = rig(Tab::Clean, [1060.0, 2400.0]);
    app(&mut rig).clean.unfold();
    settle(&mut rig);
    assert!(rig.query_by_label_contains("Firefox: Verlauf, ").is_none());
    let firefox = |rig: &mut Rig| {
        let own = |line: &&clean::Line| {
            line.ticked && line.finding.id.starts_with("browser:firefox:") && line.finding.risk == Risk::Costs
        };
        app(rig).clean.lines.iter().filter(own).count()
    };
    assert_eq!(firefox(&mut rig), 0);
    click(&mut rig, Role::CheckBox, "Firefox: alles auswählen");
    assert_eq!(firefox(&mut rig), 2);
    rig.get_all_by_label_contains("Firefox, ").next().unwrap().click();
    settle(&mut rig);
    rig.get_by_label_contains("Firefox: Verlauf, ");
}

/// The menu of a row does what the buttons below the list do.
#[test]
fn a_row_has_a_menu() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    rig.get_all_by_role(Role::Row).next().unwrap().focus();
    settle(&mut rig);
    press(&mut rig, Key::ArrowDown);
    let before = app(&mut rig).clean.lines.len();
    rig.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    settle(&mut rig);
    rig.get_by_role_and_label(Role::Button, "Auswählen");
    rig.get_all_by_role_and_label(Role::Button, "Nicht mehr vorschlagen").last().unwrap().click();
    settle(&mut rig);
    assert!(app(&mut rig).clean.lines.len() < before && !app(&mut rig).set.ignored.is_empty());
}

/// A click on the head of a column sorts by it, a second one turns it round.
#[test]
fn lists_are_sorted_by_their_heads() {
    let mut rig = rig(Tab::Programs, [1060.0, 700.0]);
    let first = |rig: &Rig| {
        let label = rig.get_all_by_role(Role::Row).next().unwrap().accesskit_node().label().unwrap();
        label.to_lowercase()
    };
    click(&mut rig, Role::ColumnHeader, "Sortieren nach Name");
    let from_a = first(&rig);
    click(&mut rig, Role::ColumnHeader, "Sortieren nach Name");
    assert!(from_a < first(&rig), "{from_a} {}", first(&rig));
}

/// Held down, Enter opens the question and does not answer it as well. A main button that is locked does nothing.
#[test]
fn enter_held_down_answers_nothing_by_the_way() {
    let mut rig = rig(Tab::Programs, [1060.0, 700.0]);
    rig.get_by_label_contains("Musikbox, ").click();
    settle(&mut rig);
    let enter = |pressed| egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    rig.get_by_role_and_label(Role::Button, "Entfernen …").focus();
    settle(&mut rig);
    for _ in 0..12 {
        rig.event(enter(true));
        settle(&mut rig);
    }
    rig.get_by_label("Musikbox entfernen?");
    rig.event(enter(false));
    settle(&mut rig);
    press(&mut rig, Key::Enter);
    // here nothing is ticked, so its button is locked
    rig.get_by_label("Reste von Musikbox");
    press(&mut rig, Key::Enter);
    rig.get_by_label("Reste von Musikbox");
    press(&mut rig, Key::Escape);
    assert!(app(&mut rig).dialog.is_none());
}

/// One question for all switches that need administrator rights.
#[test]
fn switches_with_administrator_rights_are_collected() {
    let mut rig = rig(Tab::Background, [1060.0, 700.0]);
    click(&mut rig, Role::Switch, "Suchindex");
    assert_eq!(app(&mut rig).background.waiting().len(), 1);
    rig.get_by_label("1 Änderung ist noch nicht übernommen");
    rig.get_by_role_and_label(Role::Button, "1 Änderung übernehmen");
    // whoever goes away is asked, and "back" leaves everything as it is
    click(&mut rig, Role::Tab, "Tempo");
    click(&mut rig, Role::Button, "Zurück");
    assert!(app(&mut rig).tab == Tab::Background && app(&mut rig).background.waiting().len() == 1);
    click(&mut rig, Role::Tab, "Tempo");
    rig.get_all_by_role_and_label(Role::Button, "Verwerfen").last().unwrap().click();
    settle(&mut rig);
    assert!(app(&mut rig).tab == Tab::Speed && app(&mut rig).background.waiting().is_empty());
    click(&mut rig, Role::Tab, "Hintergrund");
    click(&mut rig, Role::Switch, "Suchindex");
    // the explanation is about the same entry
    rig.get_by_role_and_label(Role::Button, "Doch nicht");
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
    let mut rig = rig(Tab::Clean, [1060.0, 1000.0]);
    let id = app(&mut rig).clean.current().unwrap().finding.id.clone();
    let count = app(&mut rig).clean.lines.len();
    click(&mut rig, Role::Button, "Nicht mehr vorschlagen");
    assert_eq!(app(&mut rig).clean.lines.len(), count - 1);
    assert!(app(&mut rig).set.wanted().ignored.contains(&id) && app(&mut rig).clean.current().is_some());
    click(&mut rig, Role::Tab, "Einstellungen");
    click(&mut rig, Role::Button, "Wieder vorschlagen: wetterstation (Rust)");
    assert!(app(&mut rig).set.ignored.is_empty() && app(&mut rig).look.hidden.is_empty());
}

/// Docker may count for minutes. Until then everything else is sorted and can be cleaned, and its findings still come.
#[test]
fn nobody_waits_for_docker() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let ctx = rig.ctx.clone();
    let mut all = cleaner_core::demo::findings();
    let (last, first) = (all.pop().unwrap(), all);
    let (count, (go_on, wait)) = (first.len(), std::sync::mpsc::channel::<()>());
    let scan = Stream::start(&ctx, move |progress, found| {
        first.into_iter().for_each(|finding| found(crate::world::Found { finding, running: None }));
        progress.set_late();
        let _ = wait.recv();
        found(crate::world::Found { finding: last, running: None });
    });
    app(&mut rig).clean.begin(scan, false);
    settle(&mut rig);
    rig.get_by_label("Docker zählt noch …");
    rig.get_by_role_and_label(Role::Button, "Neu suchen (F5)");
    assert!(app(&mut rig).clean.lines.len() == count && !app(&mut rig).clean.searching());
    go_on.send(()).unwrap();
    let since = Instant::now();
    // the last finding may be here a moment before the end of the thread that brought it
    while rig.query_by_label("Docker zählt noch …").is_some() {
        assert!(since.elapsed() < Duration::from_secs(10), "it still says that Docker is counting");
        settle(&mut rig);
    }
    assert_eq!(app(&mut rig).clean.lines.len(), count + 1);
}

/// Hands over findings one lot after the other, whenever the test says so.
fn in_lots(rig: &mut Rig, lots: Vec<Vec<Finding>>) -> std::sync::mpsc::Sender<()> {
    let (go_on, wait) = std::sync::mpsc::channel::<()>();
    let stream = Stream::start(&rig.ctx, move |_, found| {
        for lot in lots {
            lot.into_iter().for_each(|finding| found(crate::world::Found { finding, running: None }));
            let _ = wait.recv();
        }
    });
    app(rig).clean.begin(stream, false);
    go_on
}

fn wait_for_lines(rig: &mut Rig, count: usize) {
    let since = Instant::now();
    while app(rig).clean.lines.len() < count {
        assert!(since.elapsed() < Duration::from_secs(10), "the findings never come");
        rig.run_steps(1);
        std::thread::sleep(Duration::from_millis(1));
    }
    rig.run_steps(3);
}

/// Safe ones, each of a program of its own, and one that costs something.
fn many_safe(count: usize) -> (Vec<Finding>, Finding) {
    let all = cleaner_core::demo::findings();
    let costs = all.iter().find(|finding| finding.risk == Risk::Costs).unwrap().clone();
    let one = all.into_iter().find(|finding| finding.risk == Risk::Safe && !finding.fresh).unwrap();
    let safe = |n: usize| {
        let mut finding = one.clone();
        (finding.id, finding.title) = (format!("own:test-{n}"), Text::same(format!("Probe {n}")));
        finding.bytes = 1000 + n as u64;
        finding
    };
    ((0..count).map(safe).collect(), costs)
}

/// More findings come in above the row under the pointer. It stays there until the pointer is gone, also in a list that
/// is shorter than its place, and also at the end of the search.
#[test]
fn the_row_under_the_pointer_stays_where_it_is() {
    for start in [2, 30] {
        let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
        let (mut safe, costs) = many_safe(start + 9);
        let (name, last) = (get(&costs.title).to_owned(), safe.split_off(start + 4));
        let next = safe.split_off(start);
        safe.push(costs);
        let go_on = in_lots(&mut rig, vec![safe, next, last]);
        app(&mut rig).clean.unfold();
        wait_for_lines(&mut rig, start + 1);
        if start == 30 {
            rig.hover_at(egui::pos2(500.0, 400.0));
            rig.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                source: egui::MouseWheelSource::Wheel,
                delta: egui::vec2(0.0, -5000.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            });
            rig.run_steps(10);
        }
        let place = |rig: &Rig| rig.get_by_role_and_label(Role::Row, &row_label(rig, &name)).rect();
        let before = place(&rig);
        rig.hover_at(before.center());
        rig.run_steps(3);
        for count in [start + 5, start + 10] {
            go_on.send(()).unwrap();
            wait_for_lines(&mut rig, count);
            assert_eq!(place(&rig), before, "{start} and then {count}");
        }
        drop(go_on);
        settle(&mut rig);
        assert_eq!(place(&rig), before, "the search is over, the pointer still there");
        rig.get_by_label("Suche fertig");
        rig.get_by_label_contains("Sortiert wird, sobald die Maus die Liste verlässt.");
        rig.hover_at(egui::pos2(5.0, 5.0));
        settle(&mut rig);
        assert!(rig.query_by_label("Suche fertig").is_none(), "said for long enough");
        let label = |at: usize| rig.get_all_by_role(Role::Row).nth(at).unwrap().accesskit_node().label().unwrap();
        let number = |at| label(at).split([' ', ',']).nth(1).unwrap().parse::<usize>().unwrap();
        assert_eq!(number(0), number(1) + 1, "sorted, the largest first");
        assert!(start == 30 || number(0) == start + 8, "and scrolled back to where it was: {}", label(0));
    }
}

/// Between the press and the release of a button no row takes the place of the one that is meant.
#[test]
fn a_click_is_about_the_row_it_began_on() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let (mut safe, costs) = many_safe(6);
    let (name, id, next) = (get(&costs.title).to_owned(), costs.id.clone(), safe.split_off(2));
    safe.push(costs);
    let go_on = in_lots(&mut rig, vec![safe, next]);
    app(&mut rig).clean.unfold();
    wait_for_lines(&mut rig, 3);
    let at = rig.get_by_role_and_label(Role::Row, &row_label(&rig, &name)).rect().center();
    rig.hover_at(at);
    rig.drag_at(at);
    // not many pictures, otherwise it is held down for too long to be a click
    rig.run_steps(1);
    go_on.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    rig.run_steps(1);
    assert_eq!(app(&mut rig).clean.lines.len(), 3, "they wait");
    rig.drop_at(at);
    rig.run_steps(1);
    assert_eq!(app(&mut rig).clean.current().unwrap().finding.id, id);
    wait_for_lines(&mut rig, 7);
    drop(go_on);
    settle(&mut rig);
}

/// While the search goes on it says so above the list, and the heads of the columns promise no order.
#[test]
fn a_running_search_is_seen_at_the_list() {
    for size in [[760.0, 520.0], [1060.0, 700.0]] {
        let mut rig = rig(Tab::Clean, size);
        let head = |rig: &Rig| rig.get_by_role_and_label(Role::ColumnHeader, "Sortieren nach Größe").rect();
        assert!(!rig.get_by_role_and_label(Role::ColumnHeader, "Sortieren nach Größe").accesskit_node().is_disabled());
        let (safe, _) = many_safe(3);
        search_for(&mut rig, safe, false);
        let line = rig.get_by_label("Suche läuft noch").rect();
        assert!(line.bottom() < head(&rig).top());
        rig.get_by_label("3 Funde bisher. Es kommen noch Einträge dazu, sortiert wird am Ende.");
        assert!(rig.get_by_role_and_label(Role::ColumnHeader, "Sortieren nach Größe").accesskit_node().is_disabled());
        click(&mut rig, Role::Button, "Suche anhalten");
        assert!(rig.query_by_label("Suche läuft noch").is_none());
    }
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

/// Where CCleaner has "Include": what somebody named himself is emptied too.
#[test]
fn a_folder_of_ones_own_can_be_entered_and_taken_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(Tab::Settings, [1060.0, 1400.0]);
    rig.get_by_role_and_label(Role::Button, "Ordner hinzufügen …");
    let ctx = rig.ctx.clone();
    let path = dir.path().to_path_buf();
    app(&mut rig).act(&ctx, Act::Sites(Box::new(move |settings| settings.add_folder(path.clone()))));
    settle(&mut rig);
    click(&mut rig, Role::Button, "alles darin");
    click(&mut rig, Role::MenuItemRadio, "was älter als 30 Tage ist");
    let folders = &app(&mut rig).set.wanted().folders;
    assert!(folders.len() == 1 && folders[0].path == dir.path() && folders[0].days == 30);
    click(&mut rig, Role::Button, &format!("Entfernen: {}", dir.path().display()));
    assert!(app(&mut rig).set.folders.is_empty());
}

#[test]
fn settings_that_cannot_be_read_or_saved_are_explained() {
    let kept = problem_text(&Problem::Damaged { kept: "settings.damaged.json".into() }, Path::new(""));
    assert!(kept.starts_with("Die Einstellungen waren beschädigt") && kept.contains("settings.damaged.json"));
    // the new file keeps them off for good, so the text must not promise that they come back by themselves
    assert!(kept.contains("bis Sie es in den Einstellungen wieder einschalten") && !kept.contains("bis dahin"));
    // a folder can be read as a file on no system
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(matches!(Settings::load(folder), Err(Problem::Unreadable(_))));
    let full = std::io::Error::new(std::io::ErrorKind::StorageFull, "voll");
    let text = save_text(&full, Path::new("settings.json"));
    assert!(text.contains("settings.json") && text.ends_with("voll"), "{text}");
}

/// The old file may have switched off what loads from the internet, and nobody can know that any more.
#[test]
fn damaged_settings_load_nothing_and_cookies_wait_for_the_list_of_sites() {
    let dir = tempfile::tempdir().unwrap();
    let made = tempfile::Builder::new().prefix("settings").suffix(".json").tempfile_in(dir.path()).unwrap();
    let (mut damaged, file) = made.keep().unwrap();
    std::io::Write::write_all(&mut damaged, br#"{"update_rules":false,"off":true,"keep_sites":["example.com""#)
        .unwrap();
    drop(damaged);
    let (set, look, problem) = opened(Settings::load(&file));
    assert!(matches!(problem, Some(Problem::Damaged { .. })) && set.keep_sites_lost);
    assert!(!set.update_rules && look.update.off);
    assert_eq!(fetch::rules_if_due(&PROGRAM, set.update_rules), None);

    let mut rig = rig(Tab::Clean, [760.0, 520.0]);
    let ctx = rig.ctx.clone();
    let app_now = app(&mut rig);
    (app_now.set, app_now.look, app_now.new_file) = (set, look, true);
    app_now.saver = Some(Saver::new(&ctx, file.clone()));
    settle(&mut rig);
    click(&mut rig, Role::Link, "Seiten eintragen");
    // another change first: the new file does not start with the defaults
    app(&mut rig).act(&ctx, Act::Set(Box::new(|settings| settings.log = false)));
    app(&mut rig).saver = Some(Saver::new(&ctx, file.clone()));
    let saved = Settings::load(&file).unwrap();
    assert!(!saved.log && !saved.update_rules && saved.extra::<Look>().update.off && saved.keep_sites_lost);

    click(&mut rig, Role::Button, "Es gibt keine solchen Seiten");
    assert!(!app(&mut rig).set.wanted().keep.lost);
    app(&mut rig).go(&ctx, Tab::Clean);
    settle(&mut rig);
    assert!(rig.query_by_role_and_label(Role::Link, "Seiten eintragen").is_none());
    app(&mut rig).saver = Some(Saver::new(&ctx, file.clone()));
    let saved = Settings::load(&file).unwrap();
    assert!(!saved.keep_sites_lost && !saved.update_rules && saved.extra::<Look>().update.off);
    // as the text says: both come back in the settings
    app(&mut rig).go(&ctx, Tab::Settings);
    settle(&mut rig);
    click(&mut rig, Role::CheckBox, "Neue Regeln selbst von GitHub laden, höchstens einmal am Tag");
    let updates = "Beim Start nach Updates suchen (höchstens alle 6 Stunden)";
    rig.get_by_role_and_label(Role::CheckBox, updates).scroll_to_me();
    settle(&mut rig);
    click(&mut rig, Role::CheckBox, updates);
    app(&mut rig).saver = None;
    let saved = Settings::load(&file).unwrap();
    assert!(saved.update_rules && !saved.extra::<Look>().update.off);

    // a file that is only locked is still there with all it says
    let (set, look, problem) = opened(Settings::load(dir.path()));
    assert!(matches!(problem, Some(Problem::Unreadable(_))));
    assert!(set.keep_sites_lost && !set.update_rules && look.update.off);
}

/// Locked at the start and free again a moment later: what we went on with must not take the place of what it says.
#[test]
fn a_file_that_was_locked_at_the_start_stays_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    Settings::change(&file, |settings| {
        let hidden = BTreeMap::from([("own:a".to_owned(), "Name A".to_owned())]);
        settings.ignored.insert("own:a".into());
        settings.set_extra(&Look { language: "en".into(), theme: "dark".into(), hidden, ..Look::default() });
    })
    .unwrap();
    let before = std::fs::read(&file).unwrap();
    let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let (set, look, problem) = opened(Err(Problem::Unreadable(error)));

    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let ctx = rig.ctx.clone();
    let app_now = app(&mut rig);
    (app_now.set, app_now.look) = (set, look);
    app_now.saver = saver(&ctx, &file, problem.as_ref());
    settle(&mut rig);
    click(&mut rig, Role::Button, "Nicht mehr vorschlagen");
    app(&mut rig).act(&ctx, Act::Look);
    assert!(!app(&mut rig).set.ignored.is_empty(), "it counts until the end of the program");
    // what is still to be written is written now
    app(&mut rig).saver = None;
    assert_eq!(std::fs::read(&file).unwrap(), before);
    // a file that can be read is written all the same
    assert!(saver(&ctx, &file, None).is_some() && saver(&ctx, Path::new(""), None).is_none());
}

/// Whoever loads the rules by hand during the search gets the answer to that.
#[test]
fn the_end_of_the_search_leaves_a_running_load_of_the_rules_alone() {
    let mut rig = rig(Tab::Settings, [1060.0, 700.0]);
    let ctx = rig.ctx.clone();
    let (go_on, wait) = std::sync::mpsc::channel::<()>();
    let app_now = app(&mut rig);
    app_now.options.fetching = Some(Stream::once(&ctx, move |_| {
        let _ = wait.recv();
        Some(fetch::Outcome::Unchanged)
    }));
    // with sample data nothing would be loaded by itself; and it is off, so nothing here asks the internet
    app_now.set.update_rules = false;
    app_now.clean.begin(Stream::start(&ctx, |_, _| {}), false);
    app_now.start.demo = false;
    while app_now.clean.searching() {
        app_now.collect(&ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    app_now.start.demo = true;
    drop(go_on);
    while app_now.options.fetching.is_some() {
        app_now.collect(&ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(app_now.options.fetched, Some(fetch::Outcome::Unchanged));
    settle(&mut rig);
    rig.get_by_label("Die Regeln sind auf dem neuesten Stand.");
}

/// What the row with the keyboard says aloud.
fn focused_row(rig: &Rig) -> Option<String> {
    let row = rig.get_all_by_role(Role::Row).find(|row| row.accesskit_node().is_focused());
    row.and_then(|row| row.accesskit_node().label())
}

/// New rows come in above the one with the keyboard, and at the end all of them are sorted.
#[test]
fn the_keyboard_stays_with_its_row_when_others_move() {
    let mut rig = rig(Tab::Clean, [760.0, 520.0]);
    let ctx = rig.ctx.clone();
    let all = cleaner_core::demo::findings();
    let (safe, others): (Vec<_>, Vec<_>) = all.into_iter().partition(|finding| finding.risk == Risk::Safe);
    // the smallest one comes first and ends up last
    let mut safe = safe;
    safe.sort_by_key(|finding| finding.bytes);
    let costs = others.into_iter().find(|finding| finding.risk == Risk::Costs).unwrap();
    let all = 1 + safe.len();
    let rest = safe.split_off(10);
    let parts = [vec![costs.clone()], safe, rest];
    let (go_on, wait) = std::sync::mpsc::channel::<()>();
    let (tell, there) = std::sync::mpsc::channel::<()>();
    let stream = Stream::start(&ctx, move |_, found| {
        for part in parts {
            part.into_iter().for_each(|finding| found(crate::world::Found { finding, running: None }));
            let _ = tell.send(());
            let _ = wait.recv();
        }
    });
    app(&mut rig).clean.begin(stream, false);
    app(&mut rig).clean.unfold();
    let lines = |rig: &mut Rig, count: usize| {
        while app(rig).clean.lines.len() < count {
            rig.run_steps(1);
            std::thread::sleep(Duration::from_millis(1));
        }
        rig.run_steps(3);
    };
    lines(&mut rig, 1);
    let name = get(&costs.title).to_owned();
    rig.get_by_role_and_label(Role::Row, &row_label(&rig, &name)).click();
    rig.run_steps(3);
    assert!(focused_row(&rig).is_some_and(|row| row.starts_with(&name)));

    // A whole group comes in above it, more than the window can show, and then again as many at once. After that nothing
    // comes any more that would scroll to the row once again.
    there.recv().unwrap();
    for count in [11, all] {
        go_on.send(()).unwrap();
        there.recv().unwrap();
        lines(&mut rig, count);
    }
    rig.run_steps(20);
    assert!(focused_row(&rig).is_some_and(|row| row.starts_with(&name)), "{:?}", focused_row(&rig));
    // up to the group above: these rows change places at the end
    for _ in 0..2 {
        rig.key_press(Key::ArrowUp);
        rig.run_steps(3);
    }
    let row = focused_row(&rig).expect("the keyboard is in the list");
    let id = app(&mut rig).clean.current().unwrap().finding.id.clone();
    rig.hover_at(egui::pos2(5.0, 5.0));
    drop(go_on);
    settle(&mut rig);
    assert_eq!(focused_row(&rig), Some(row));
    assert_eq!(app(&mut rig).clean.current().unwrap().finding.id, id);
    press(&mut rig, Key::ArrowDown);
    assert!(focused_row(&rig).is_some() && app(&mut rig).clean.current().unwrap().finding.id != id);
}

fn row_label(rig: &Rig, name: &str) -> String {
    let labels = rig.get_all_by_role(Role::Row).filter_map(|row| row.accesskit_node().label());
    labels.into_iter().find(|label| label.starts_with(name)).expect("the row is in sight")
}

/// The mouse wheel takes the current row out of sight. The Tab key still finds the list, at the first row in sight.
#[test]
fn a_list_is_a_stop_for_the_tab_key_wherever_it_is_scrolled_to() {
    for tab in [Tab::Clean, Tab::Programs, Tab::Background] {
        let mut rig = rig(tab, [760.0, 520.0]);
        if tab == Tab::Clean {
            app(&mut rig).clean.unfold();
            settle(&mut rig);
        }
        let list = rig.get_all_by_role(Role::Row).next().unwrap().rect().center();
        rig.hover_at(list);
        rig.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -600.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        settle(&mut rig);
        let current = |rig: &mut Rig| app(rig).clean.current().map(|line| line.finding.id.clone());
        let before = current(&mut rig);
        rig.get_by_role_and_label(Role::TextInput, "Suchen").focus();
        settle(&mut rig);
        let mut row = None;
        for _ in 0..8 {
            press(&mut rig, Key::Tab);
            row = focused_row(&rig);
            if row.is_some() {
                break;
            }
        }
        let row = row.unwrap_or_else(|| panic!("{tab:?}: Tab skips the list"));
        assert_eq!(current(&mut rig), before, "only going there chooses nothing");
        // the arrows go on from there
        press(&mut rig, Key::ArrowDown);
        assert!(focused_row(&rig).is_some_and(|next| next != row), "{tab:?}");
        assert!(tab != Tab::Clean || current(&mut rig) != before);
    }
}

/// Work that only ends when somebody calls it off.
fn hang(rig: &mut Rig, doing: Doing, names: &[&str]) {
    let stream = Stream::once(&rig.ctx, |progress| {
        while !progress.cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        Report::default()
    });
    let about = |id: &&str| ((*id).to_owned(), About { name: (*id).to_owned() });
    app(rig).job = Some(Job { stream, doing, about: names.iter().map(about).collect() });
}

/// Long enough for the line that says what goes on.
fn wait_for_busy(rig: &mut Rig) {
    rig.run_steps(2);
    std::thread::sleep(SOON);
    rig.run_steps(2);
}

#[test]
fn whatever_goes_on_is_named_on_every_tab() {
    let mut rig = rig(Tab::Programs, [760.0, 520.0]);
    let program = cleaner_core::demo::programs().into_iter().find(|p| p.title == "Musikbox").unwrap();
    hang(&mut rig, Doing::Remove(program), &["Musikbox"]);
    rig.run_steps(2);
    assert!(rig.query_by_label("Musikbox wird entfernt …").is_none(), "a line that flashes up only distracts");
    wait_for_busy(&mut rig);
    let ctx = rig.ctx.clone();
    for tab in ALL {
        app(&mut rig).go(&ctx, tab);
        rig.run_steps(2);
        rig.get_by_label("Musikbox wird entfernt …");
        assert!(rig.query_by_role_and_label(Role::Button, "Abbrechen").is_none(), "half removed is worst");
    }
    let since = Instant::now().checked_sub(LONG + SOON).expect("this computer runs for longer");
    app(&mut rig).busy.as_mut().unwrap().1 = since;
    rig.run_steps(2);
    rig.get_by_label("Es dauert noch.");

    hang(&mut rig, Doing::Clean, &["own:temp"]);
    app(&mut rig).go(&ctx, Tab::Speed);
    wait_for_busy(&mut rig);
    rig.get_by_label("Räumt auf …");
    // there it stands at the top, with the same words when it takes long
    app(&mut rig).go(&ctx, Tab::Clean);
    rig.run_steps(2);
    rig.get_by_label("Räumt auf …");
    assert!(rig.query_by_label("Es dauert noch.").is_none());
    for tab in [Tab::Clean, Tab::Speed] {
        app(&mut rig).go(&ctx, tab);
        app(&mut rig).busy.as_mut().unwrap().1 = since;
        rig.run_steps(2);
        rig.get_by_label("Es dauert noch.");
        assert!(rig.query_all_by_role_and_label(Role::Button, "Abbrechen").count() == 1);
    }
    let hint = Text::same("Der Befehl dauert noch");
    assert_eq!(still(Some(&hint), SOON), "Der Befehl dauert noch");
    assert_eq!((still(None, SOON), still(Some(&hint), LONG + SOON)), (String::new(), "Es dauert noch.".into()));
    app(&mut rig).closing = true;
    wait_for_busy(&mut rig);
    rig.get_by_label("Schließt, sobald der letzte Schritt fertig ist …");
    app(&mut rig).closing = false;
    rig.run_steps(1);
    wait_for_busy(&mut rig);
    click(&mut rig, Role::Button, "Abbrechen");
    assert!(app(&mut rig).job.is_none() && rig.query_by_label("Räumt auf …").is_none());
}

/// A search that brings these findings and then goes on for ever, or crashes.
fn search_for(rig: &mut Rig, findings: Vec<Finding>, crash: bool) {
    let stream = Stream::start(&rig.ctx, move |progress, found| {
        findings.into_iter().for_each(|finding| found(crate::world::Found { finding, running: None }));
        assert!(!crash, "on purpose");
        while !progress.cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    app(rig).clean.begin(stream, false);
    // until the last finding is here
    for _ in 0..100 {
        rig.run_steps(1);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_search_that_did_not_get_to_its_end_never_says_everything_is_tidy() {
    let mut rig = rig(Tab::Clean, [760.0, 520.0]);
    let some: Vec<_> = cleaner_core::demo::findings().into_iter().take(3).collect();
    for (findings, crash) in [(Vec::new(), false), (some.clone(), false), (Vec::new(), true), (some, true)] {
        let empty = findings.is_empty();
        search_for(&mut rig, findings, crash);
        if !crash {
            click(&mut rig, Role::Button, "Suche anhalten");
        }
        settle(&mut rig);
        assert!(rig.query_by_label("Hier ist alles aufgeräumt").is_none());
        if !empty {
            rig.get_by_label("Bisher können 4,3 GB gefahrlos weg");
            rig.get_by_label_contains("es kann noch mehr geben.");
        }
        click(&mut rig, Role::Link, "Weiter suchen");
        assert!(app(&mut rig).clean.lines.len() > 50 && rig.query_by_label_contains("Bisher").is_none());
    }
    // only a whole search may say so
    app(&mut rig).clean.lines.clear();
    app(&mut rig).clean.touch();
    settle(&mut rig);
    rig.get_by_label("Hier ist alles aufgeräumt");
}

/// Whoever cleans before the search is over gets the rest found afterwards, and still sees what came of the cleaning.
#[test]
fn the_search_starts_again_after_a_cleaning_in_the_middle_of_it() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let all = cleaner_core::demo::findings();
    let few = all.into_iter().filter(|f| ["own:temp", "own:setup-logs"].contains(&&*f.id)).collect();
    search_for(&mut rig, few, false);
    let ctx = rig.ctx.clone();
    app(&mut rig).act(&ctx, Act::Clean);
    settle(&mut rig);
    let clean = &app(&mut rig).clean;
    assert!(clean.lines.len() > 50, "the sample data is found again");
    let open: Vec<_> = clean.lines.iter().filter(|line| line.open.is_some()).map(|line| &*line.finding.id).collect();
    assert_eq!(open, ["own:setup-logs"], "it still says why it stayed");
    rig.get_by_label("3,2 GB sind frei geworden");
}

/// A button for an area without findings would only lead to an empty list.
#[test]
fn only_areas_with_findings_have_a_button() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let areas = |rig: &Rig| {
        let names = ["Alles", "Programme", "System", "Entwickler", "Spuren", "Verwaistes"];
        let there = |name: &&str| {
            rig.query_all_by_role(Role::RadioButton)
                .any(|chip| chip.accesskit_node().label().is_some_and(|label| label.starts_with(*name)))
        };
        names.into_iter().filter(there).collect::<Vec<_>>()
    };
    assert_eq!(areas(&rig).len(), 6, "the sample data has something of everything");
    let few = |f: &Finding| [Area::System, Area::Traces].contains(&f.area);
    search_for(&mut rig, cleaner_core::demo::findings().into_iter().filter(few).collect(), true);
    assert_eq!(areas(&rig), ["Alles", "System", "Spuren"]);

    // the last one of the chosen area goes, and with it the button
    let trace = |line: &clean::Line| line.finding.area == Area::Traces;
    app(&mut rig).clean.lines.retain(|line| !trace(line));
    app(&mut rig).clean.touch();
    settle(&mut rig);
    assert_eq!(areas(&rig), ["Alles", "System"]);
}

#[test]
fn no_search_starts_while_something_is_being_changed() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let ctx = rig.ctx.clone();
    let wishes: [fn() -> Act; 3] =
        [|| Act::Search, || Act::Suggest("own:temp".into()), || Act::Sites(Box::new(|set| set.keep_sites.clear()))];
    for wish in wishes {
        hang(&mut rig, Doing::Leftovers, &["x"]);
        app(&mut rig).act(&ctx, wish());
        assert!(!app(&mut rig).clean.searching(), "a folder cannot be measured and deleted at the same time");
        app(&mut rig).act(&ctx, Act::CancelJob);
        settle(&mut rig);
        assert!(!app(&mut rig).search_later, "it was made up for");
    }
}

#[test]
fn what_lies_in_the_recycle_bin_is_not_called_free() {
    let mut rig = rig(Tab::Clean, [760.0, 520.0]);
    for line in &mut app(&mut rig).clean.lines {
        line.ticked = ["own:temp", "winapp2:Kastanie Foto *#cache"].contains(&&*line.finding.id);
    }
    app(&mut rig).clean.touch();
    settle(&mut rig);
    click(&mut rig, Role::Button, "3,9 GB aufräumen");
    rig.get_by_label("3,2 GB sind frei geworden");
    rig.get_by_label("625,0 MB liegen noch im Papierkorb.");
    rig.get_by_role_and_label(Role::Link, "Papierkorb öffnen");
    let only_bin = Freed { free: 0, bin: 5 << 20 };
    assert_eq!(only_bin.head().as_deref(), Some("5,0 MB im Papierkorb"));
    assert_eq!(only_bin.bin_note().as_deref(), Some("Der Platz wird frei, sobald er leer ist."));
    assert_eq!((Freed::default().head(), Freed { free: 5, bin: 0 }.bin_note()), (None, None));
}

/// A rule nobody has reviewed promises nothing, and what the button leaves out is said.
#[test]
fn the_large_number_only_counts_what_is_reviewed() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let safe = |fresh: bool| {
        let all = cleaner_core::demo::findings();
        all.iter().filter(|f| f.risk == Risk::Safe && f.fresh == fresh).map(|f| f.bytes).sum::<u64>()
    };
    assert!(safe(true) > 0);
    rig.get_by_label(&format!("{} können gefahrlos weg", say::bytes(safe(false))));
    let chosen = app(&mut rig).clean.chosen.bytes;
    rig.get_by_label(&format!("{} Sicheres ist nicht dabei", say::bytes(safe(false) - chosen)));
}

#[test]
fn a_search_without_a_match_says_so() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    rig.get_by_role_and_label(Role::TextInput, "Suchen").focus();
    rig.run_steps(1);
    rig.get_by_role_and_label(Role::TextInput, "Suchen").type_text("xyzxyz");
    settle(&mut rig);
    rig.get_by_label("Nichts gefunden");
    assert!(rig.query_by_label_contains("Eine Zeile anklicken").is_none());
    click(&mut rig, Role::Link, "Alles zeigen");
    assert!(rig.query_by_label("Nichts gefunden").is_none() && app(&mut rig).clean.current().is_some());
}

/// One entry of a finding can be hidden for good, the rest stays.
#[test]
fn a_single_part_can_be_left_out() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let mut only = cleaner_core::demo::findings();
    only.retain(|finding| finding.id == "orphan:links");
    let part = only[0].parts[0].clone();
    search_for(&mut rig, only, false);
    app(&mut rig).clean.stop();
    settle(&mut rig);
    click(&mut rig, Role::Button, &format!("Nicht mehr vorschlagen: {}", part.name));
    let line = &app(&mut rig).clean.lines[0];
    assert_eq!((line.finding.parts.len(), line.finding.count), (2, 6));
    assert!(app(&mut rig).set.wanted().ignored.contains(&part.id));
    let hidden = app(&mut rig).look.hidden[&part.id].clone();
    assert_eq!(hidden, format!("Verknüpfungen ins Leere: {}", part.name));
}

#[test]
fn the_entries_of_a_run_can_be_read_with_the_keyboard() {
    let mut rig = rig(Tab::History, [760.0, 520.0]);
    let entries: Vec<_> = rig
        .get_all_by_role(Role::Row)
        .filter(|row| row.accesskit_node().label().is_some_and(|label| !label.contains("Heute, ")))
        .map(|row| row.accesskit_node().label().unwrap())
        .filter(|label| label.contains("Verknüpfungen ins Leere"))
        .collect();
    assert_eq!(entries.len(), 1, "what can come back stands first: {entries:?}");
    assert!(entries[0].contains("lässt sich zurückholen"));
    rig.get_by_label(&entries[0]).focus();
    settle(&mut rig);
    for _ in 0..3 {
        press(&mut rig, Key::ArrowDown);
    }
    let fourth = rig.get_all_by_role(Role::Row).find(|row| row.accesskit_node().is_focused());
    let label = fourth.expect("the keyboard is still in the list").accesskit_node().label().unwrap();
    assert!(label.starts_with("npm, ") && label.contains("endgültig weg"), "{label}");
}

/// After an undoing that only worked for some, and with entries that have lost their name.
#[test]
fn every_entry_says_what_became_of_it_and_never_an_id() {
    let mut rig = rig(Tab::History, [1060.0, 820.0]);
    let mut run = cleaner_core::demo::runs().remove(0);
    let sample = run.entries.iter().find(|entry| entry.undoable > 0).unwrap().clone();
    let entry = |finding: &str, title: &str, undoable| Entry {
        finding: finding.into(),
        title: Text::same(title),
        path: String::new(),
        bytes: 0,
        count: 3,
        undoable,
        ..sample.clone()
    };
    run.entries = vec![
        entry("orphan:a", "Ganz zurück", 0),
        entry("orphan:b", "Noch alles", 3),
        entry("orphan:c", "Nur zum Teil", 2),
        Entry { backup: None, ..entry("orphan:d", "War schon so", 0) },
        entry("orphan:links", "", 0),
        entry("orphan:nobody-knows", "", 0),
    ];
    run.undoable = 5;
    let ctx = rig.ctx.clone();
    app(&mut rig).history.begin(Stream::once(&ctx, move |_| vec![run]));
    settle(&mut rig);
    for says in [
        "Ganz zurück, 3 Einträge, zurückgeholt, ",
        "Noch alles, 3 Einträge, lässt sich zurückholen, ",
        "Nur zum Teil, 3 Einträge, 2 von 3 zurückholbar, ",
        "War schon so, 3 Einträge, , ",
        "Verknüpfungen ins Leere, 3 Einträge, zurückgeholt, ",
        "Eine Änderung, 3 Einträge, zurückgeholt, ",
    ] {
        rig.get_by_role_and_label(Role::Row, says);
    }
    assert!(rig.query_by_label_contains("orphan:").is_none());

    // why it is gone, for the entry that is chosen
    rig.get_by_label("Warum");

    // the same for what is hidden: the finding may still be in the list
    let ids = ["orphan:links", "own:nobody-knows"];
    app(&mut rig).set.ignored.extend(ids.map(String::from));
    app(&mut rig).go(&ctx, Tab::Settings);
    settle(&mut rig);
    rig.get_by_label("Wieder vorschlagen: Verknüpfungen ins Leere");
    rig.get_by_label("Wieder vorschlagen: Ein Vorschlag ohne Namen");
    assert!(ids.iter().all(|id| rig.query_by_label_contains(id).is_none()));
}

/// Such as a worktree: a small file of the user is in the recycle bin, the large build folders are not.
#[test]
fn what_is_only_partly_in_the_recycle_bin_is_counted_apart() {
    let mut rig = rig(Tab::History, [1060.0, 700.0]);
    let mut run = cleaner_core::demo::runs().remove(0);
    let mut entry = run.entries.remove(0);
    (entry.title, entry.path, entry.open) = (Text::same("Worktree"), String::new(), None);
    (entry.back, entry.backup, entry.undoable) = (WayBack::Bin, None, 0);
    (entry.bytes, entry.in_bin, entry.count) = (9 << 20, 1 << 20, 3);
    (run.entries, run.undoable, run.undone) = (vec![entry], 0, false);
    let ctx = rig.ctx.clone();
    app(&mut rig).history.begin(Stream::once(&ctx, move |_| vec![run]));
    settle(&mut rig);
    rig.get_by_label("In 90 Tagen 8,0 MB frei geworden");
    rig.get_by_label("1,0 MB in den Papierkorb");
    rig.get_by_label("Teils im Papierkorb");
    rig.get_by_role_and_label(Role::Row, "Worktree, 9,0 MB, teils im Papierkorb, ");
}

#[test]
fn undoing_names_what_comes_back_and_never_an_id() {
    let mut rig = rig(Tab::History, [1060.0, 700.0]);
    click(&mut rig, Role::Button, "7 Änderungen zurückholen");
    rig.get_by_label("7 Änderungen zurückgeholt");
    rig.get_by_label_contains("Gelöschte Dateien aus diesem Lauf kommen damit nicht zurück.");
    press(&mut rig, Key::Enter);

    let ctx = rig.ctx.clone();
    let run = cleaner_core::demo::runs().remove(0);
    let app = app(&mut rig);
    app.act(&ctx, Act::Undo(run.run));
    let job = app.job.take().unwrap();
    let why = || Text::same("Zugriff verweigert");
    let open = ["orphan:links", "orphan:unknown", &*run.run.to_string()].map(|id| Open { id: id.into(), why: why() });
    let done = vec![Done { id: "orphan:links".into(), bytes: 0, in_bin: 0, count: 1 }];
    app.finished(&ctx, job, Some(Report { run: run.run, done, open: open.into() }));
    settle(&mut rig);
    for name in ["Verknüpfungen ins Leere", "Eine Änderung", "Heute, 10:00"] {
        assert!(rig.query_all_by_label(name).next().is_some(), "{name}");
    }
    assert!(rig.query_by_label_contains("orphan:").is_none());
}

/// With administrator rights there is a shield, and the history of both goes in one step that does not hold up the
/// window.
#[test]
fn runs_with_administrator_rights_are_undone_and_cleared_with_them() {
    let mut rig = rig(Tab::History, [1060.0, 700.0]);
    let mut runs = cleaner_core::demo::runs();
    runs[0].admin = true;
    let ctx = rig.ctx.clone();
    app(&mut rig).history.begin(Stream::once(&ctx, move |_| runs));
    settle(&mut rig);
    assert!(app(&mut rig).history.has_admin());
    app(&mut rig).act(&ctx, Act::AskClear);
    settle(&mut rig);
    assert!(matches!(app(&mut rig).dialog, Some(Dialog::Clear { admin: true })));
    app(&mut rig).dialog = None;
    // what stays is named
    let about = |name: &str| About { name: name.into() };
    let about = HashMap::from([(work::ADMIN_RUNS.to_owned(), about("Läufe mit Adminrechten"))]);
    let stream = Stream::once(&ctx, |_| Report::default());
    let open = vec![Open { id: work::ADMIN_RUNS.into(), why: Text::same("Keine Adminrechte bekommen") }];
    let job = Job { stream, doing: Doing::Clear, about };
    app(&mut rig).finished(&ctx, job, Some(Report { open, ..Report::default() }));
    settle(&mut rig);
    rig.get_by_label("Der Verlauf ist nicht ganz leer");
    rig.get_by_label("Läufe mit Adminrechten");
}

/// Everywhere the keyboard can be there is a frame that can be seen.
#[test]
fn a_tab_with_the_keyboard_has_a_frame() {
    let mut rig = rig(Tab::Clean, [1060.0, 700.0]);
    let frames = |rig: &Rig| {
        let accent = pal_of_test(rig);
        let framed = |shape: &egui::Shape| matches!(shape, egui::Shape::Rect(r) if r.stroke.width >= 1.5 && r.stroke.color == accent);
        rig.output().shapes.iter().filter(|shape| framed(&shape.shape)).count()
    };
    let before = frames(&rig);
    rig.get_by_role_and_label(Role::Tab, "Tempo").focus();
    settle(&mut rig);
    assert_eq!(frames(&rig), before + 1);
}

fn pal_of_test(rig: &Rig) -> egui::Color32 {
    look::pal_of(rig.ctx.theme()).accent
}

/// In the smallest window an explanation is longer than its place. It is a stop for the Tab key then.
#[test]
fn a_long_explanation_can_be_read_with_the_keyboard() {
    let mut rig = rig(Tab::Background, [760.0, 520.0]);
    let place = |rig: &Rig| rig.get_by_label("Woher").rect().top();
    let before = place(&rig);
    rig.get_by_role_and_label(Role::Group, "Erklärung").focus();
    settle(&mut rig);
    press(&mut rig, Key::ArrowDown);
    assert!(place(&rig) < before, "{before}");
    press(&mut rig, Key::ArrowUp);
    assert_eq!(place(&rig), before);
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

/// Until this is so, however long the threads or the real things behind the window take.
fn until(rig: &mut Rig, what: &str, done: impl Fn(&App) -> bool) {
    let since = Instant::now();
    while !done(app(rig)) {
        assert!(since.elapsed() < Duration::from_mins(5), "waited too long for: {what}");
        std::thread::sleep(Duration::from_millis(5));
        rig.run_steps(1);
    }
    rig.run_steps(3);
}

/// From the click to the file that is gone, to the entry that comes back and to the empty history, with nothing of the
/// sample data. Only on the throwaway machines of GitHub.
#[test]
fn system_the_window_searches_cleans_undoes_and_forgets() {
    use std::io::Write;
    if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
        return;
    }
    // the file belongs to the first, the entry in the registry to the second
    const OURS: &[&str] =
        if cfg!(windows) { &["own:directx-shader-cache", "orphan:app-paths:all"] } else { &["own:linux-thumbnails"] };
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let place = if cfg!(windows) {
        folder("LOCALAPPDATA").unwrap().join("D3DSCache")
    } else {
        let cache = folder("XDG_CACHE_HOME").or_else(|| Some(folder("HOME")?.join(".cache")));
        cache.unwrap().join("thumbnails")
    };
    std::fs::create_dir_all(&place).unwrap();
    let name = tempfile::Builder::new().prefix("Cleaner Test").suffix(".dmp").tempfile_in(&place);
    let (mut file, path) = name.unwrap().keep().unwrap();
    file.write_all(&[7; 5 << 20]).unwrap();
    drop(file);
    if cfg!(windows) {
        let key = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\cleaner-test.exe";
        let add = ["add", key, "/ve", "/d", r"C:\CleanerTestGone\app.exe", "/f"];
        let limits = run::Limits { timeout: Duration::from_secs(20), max_output: 1000 };
        let reg = Path::new(r"C:\Windows\System32\reg.exe");
        assert!(run::run(reg, &add, limits, &false.into()).unwrap().success());
    }
    // nothing from the internet in between
    Settings::change(&Settings::file().unwrap(), |settings| {
        settings.update_rules = false;
        settings
            .set_extra(&Look { update: update::Settings { off: true, ..Default::default() }, ..Default::default() });
    })
    .unwrap();

    let draw = |ui: &mut Ui, app: &mut Option<App>| {
        let icon = egui::IconData { rgba: vec![0; 4], width: 1, height: 1 };
        app.get_or_insert_with(|| App::new(ui.ctx(), Start::default(), &icon)).frame(ui);
    };
    let setup = |ctx: &egui::Context| look::set_up(ctx, look::Density::Normal);
    let mut rig: Rig =
        Harness::builder().with_size([1060.0, 700.0]).with_context_setup(setup).build_ui_state(draw, None);
    let planted = |app: &App| {
        let ids = app.clean.lines.iter().map(|line| line.finding.id.clone());
        let mut ids: Vec<_> = ids.filter(|id| OURS.contains(&&**id)).collect();
        ids.sort_by_key(|id| OURS.iter().position(|ours| ours == id));
        ids
    };
    until(&mut rig, "the search", |app| !app.clean.searching());
    let ours = planted(app(&mut rig));
    assert_eq!(ours, OURS);
    for line in &mut app(&mut rig).clean.lines {
        line.ticked = ours.contains(&line.finding.id);
    }
    app(&mut rig).clean.touch();
    rig.run_steps(3);

    let button = say::clean_up(app(&mut rig).clean.chosen.bytes);
    rig.get_by_role_and_label(Role::Button, &button).click();
    rig.run_steps(3);
    if cfg!(windows) {
        // an entry without its program is touchy, so there is a question
        rig.get_by_role_and_label(Role::Button, "Aufräumen").click();
        rig.run_steps(3);
    }
    until(&mut rig, "the cleaning", |app| app.job.is_none());
    let stayed: Vec<_> = app(&mut rig).clean.lines.iter().filter_map(|line| line.open.clone()).collect();
    assert!(!path.exists() && planted(app(&mut rig)).is_empty(), "{stayed:?}");
    rig.get_by_label_contains("sind frei geworden");

    let ctx = rig.ctx.clone();
    app(&mut rig).go(&ctx, Tab::History);
    until(&mut rig, "the history", |app| !app.history.loading());
    if cfg!(windows) {
        rig.get_by_role_and_label(Role::Button, "1 Änderung zurückholen").click();
        rig.run_steps(3);
        until(&mut rig, "undoing and the search after it", |app| app.job.is_none() && !app.clean.searching());
        rig.get_by_label("1 Änderung zurückgeholt");
        assert_eq!(planted(app(&mut rig)), OURS[1..], "it is there again, and the file is not");
        app(&mut rig).dialog = None;
        rig.run_steps(3);
    }
    until(&mut rig, "the history", |app| !app.history.loading());
    rig.get_by_role_and_label(Role::Button, "Verlauf leeren …").click();
    rig.run_steps(3);
    rig.get_by_role_and_label(Role::Button, "Leeren").click();
    rig.run_steps(3);
    until(&mut rig, "the empty history", |app| app.job.is_none() && !app.history.loading());
    // Other tests may have left runs of the administrators. Without their rights those stay, and the window says so.
    let left = crate::world::journal(true).unwrap().runs();
    assert!(left.iter().all(|run| run.admin && !cleaner_core::context::is_elevated()));
    rig.get_by_label(if left.is_empty() { "Noch nichts aufgeräumt" } else { "Der Verlauf ist nicht ganz leer" });
}
