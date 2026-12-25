#![windows_subsystem = "windows"]
//! The Cleaner. `--screenshot bild.png` speichert ein Bild des Fensters und beendet das Programm, das braucht release.yml.
//! Aussehen, Einstellungen und Updates kommen aus https://github.com/DcBexter/rust-bausteine.
#[cfg(unix)]
mod launcher;

use eframe::egui;
use rust_bausteine::update::{Event, Program, TEXTS, Updater};
use rust_bausteine::{look, settings, update};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ABOUT: &str = "Cleans up your computer and explains first what can go and why";

/// Die Dateinamen nie ändern: Veröffentlichte Versionen suchen genau danach.
const PROGRAM: Program = Program {
    name: "The Cleaner",
    about: ABOUT,
    repo: env!("CARGO_PKG_REPOSITORY"),
    version: env!("CARGO_PKG_VERSION"),
    licence: include_str!("../LICENSE"),
    exe: "The-Cleaner.exe",
    tar_gz: "The-Cleaner-Linux-x86_64.tar.gz",
    deb: "The-Cleaner-Linux-amd64.deb",
    rpm: "The-Cleaner-Linux-x86_64.rpm",
    licences: "LIZENZEN.txt",
    in_archive: "bin/the-cleaner",
    packaged: "/usr/bin/the-cleaner",
    companions: &[],
    start_args: &[],
    terminal: false,
    special: || None,
    translate: german,
};

/// Die deutsche Fassung der Texte aus dem Update-Fenster.
fn german(english: &'static str) -> &'static str {
    if english == ABOUT {
        return "Räumt den Computer auf und erklärt vorher, was weg kann und warum";
    }
    TEXTS.iter().find(|text| text.0 == english).map_or(english, |text| text.1)
}

/// Was das Programm behält. Eigene Felder kommen dazu, ältere Dateien lassen sich trotzdem laden.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Conf {
    #[serde(flatten)]
    update: update::Settings,
}

struct App {
    file: PathBuf,
    conf: Conf,
    updater: Updater,
    logo: egui::TextureHandle,
    /// eine Meldung, bis sie jemand schließt
    note: Option<String>,
    shot: Option<PathBuf>,
    frames: u32,
    started: Instant,
}

const UNREAD_HELP: &str = "Meist hilft es, andere Programme zu schließen oder die Rechte der Datei zu prüfen \
    und das Programm dann neu zu starten.";

/// Die Meldung, wenn die Einstellungen nicht zu laden sind.
fn problem_text(problem: &settings::Problem, file: &Path) -> String {
    match problem {
        settings::Problem::Damaged { kept } => format!(
            "Die Einstellungen waren beschädigt. Sie liegen jetzt in {}, das Programm beginnt mit neuen.",
            kept.display()
        ),
        settings::Problem::Unreadable(error) => format!(
            "Die Einstellungen ließen sich nicht lesen. Die Datei bleibt unverändert, und Änderungen werden erst wieder \
            gespeichert, wenn sie sich beim Start lesen lässt.\n{UNREAD_HELP}\n{}\n{error}",
            file.display()
        ),
    }
}

/// Die Meldung, wenn die Einstellungen nicht zu speichern sind.
fn save_text(error: &std::io::Error, file: &Path) -> String {
    // so lehnt settings::save ab, wenn die Datei beim Start nicht zu lesen war, der Text dazu ist englisch
    if error.kind() == std::io::ErrorKind::Other {
        return format!(
            "Die Änderung wurde nicht gespeichert, weil sich die Einstellungen beim Start nicht lesen ließen.\n\
            {UNREAD_HELP}\n{}",
            file.display()
        );
    }
    format!(
        "Die Einstellungen ließen sich nicht speichern. Ist auf dem Laufwerk noch Platz, und sind Ordner und Datei \
        beschreibbar?\n{}\n{error}",
        file.display()
    )
}

fn save_image(path: &Path, img: &egui::ColorImage) -> image::ImageResult<()> {
    let [w, h] = img.resolution();
    image::save_buffer(path, img.as_raw(), w as u32, h as u32, image::ExtendedColorType::Rgba8)
}

impl App {
    fn new(ctx: &egui::Context, shot: Option<PathBuf>, icon: &egui::IconData) -> Self {
        look::set_up(ctx, look::Density::Normal);
        let logo = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
        let mut app = App {
            file: settings::folder("The Cleaner", "the-cleaner").unwrap_or_default().join("settings.json"),
            conf: Conf::default(),
            updater: Updater::new(PROGRAM),
            logo: ctx.load_texture("logo", logo, egui::TextureOptions::LINEAR),
            note: None,
            shot,
            frames: 0,
            started: Instant::now(),
        };
        // das Bild für release.yml sieht immer gleich aus
        if app.shot.is_none() {
            match settings::load(&app.file) {
                Ok(found) => {
                    app.conf = found.unwrap_or_default();
                    app.updater.start(ctx, &app.conf.update);
                }
                // ohne start: Vielleicht ist die Suche nach Updates in der Datei abgeschaltet
                Err(problem) => app.note = Some(problem_text(&problem, &app.file)),
            }
        }
        app
    }

    fn store(&mut self) {
        if let Err(e) = settings::save(&self.file, &self.conf) {
            self.note = Some(save_text(&e, &self.file));
        }
    }

    fn windows(&mut self, ctx: &egui::Context) {
        if let Some(note) = &self.note {
            let answer = look::dialog(ctx, "Einstellungen", 420.0, |ui| {
                ui.label(note);
                look::buttons(ui, |ui| look::main_button(ui, "OK").clicked())
            });
            // verbraucht, sonst schließt Enter auch das Über-Fenster dahinter
            let enter = answer.is_top_modal
                && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if answer.inner || enter || answer.should_close() {
                self.note = None;
            }
        }
        match self.updater.show(ctx, self.logo.id(), &mut self.conf.update) {
            Some(Event::Save) => self.store(),
            Some(Event::Install(version)) => {
                self.store();
                self.updater.install(ctx, version);
            }
            None => {}
        }
    }

    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = &self.shot else { return };
        self.frames += 1;
        // die ersten Bilder sind noch nicht fertig aufgebaut
        if self.frames == 30 {
            let path = path.clone();
            ctx.request_screenshot(move |img: std::sync::Arc<egui::ColorImage>| {
                std::process::exit(if save_image(&path, &img).is_ok() { 0 } else { 1 });
            });
        }
        if self.started.elapsed() > Duration::from_secs(40) {
            eprintln!("Kein Bild nach 40 Sekunden");
            std::process::exit(2);
        }
        ctx.request_repaint();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.screenshot(&ctx);
        egui::Panel::top("menu").show(ui, |ui| {
            look::menu_bar(ui, |ui| {
                ui.menu_button("Hilfe", |ui| {
                    if ui.button("Über The Cleaner").clicked() {
                        self.updater.open_about();
                        // mit der Tastatur bleibt das Menü sonst offen
                        ui.close();
                    }
                });
                self.updater.button(ui, &self.conf.update);
            })
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("The Cleaner");
            ui.label("Hier entsteht das Programm.");
        });
        self.windows(&ctx);
    }
}

/// Der Pfad hinter `--screenshot`.
fn shot_path(args: &[String]) -> Option<PathBuf> {
    let at = args.iter().position(|a| a == "--screenshot")?;
    args.get(at + 1).map(PathBuf::from)
}

fn main() -> eframe::Result {
    cleaner_core::libraries::only_from_the_system();
    // Aus einem Terminal gestartet, ist dort das Terminalprogramm gemeint, siehe launcher.rs
    #[cfg(unix)]
    launcher::go_on_in_terminal();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Der Helfer mit Adminrechten und der geplante Lauf sind auch dieses Programm: Unter Windows hat es keine Konsole,
    // die aufblitzt, und ohne Installation gibt es kein anderes.
    if cleaner_core::elevate::start(&args).is_some() || cleaner_core::schedule::start(&args) {
        return Ok(());
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../packaging/icon.png")).expect("icon.png");
    // Wayland ordnet das Fenster über diese Kennung der Datei the-cleaner.desktop zu
    let viewport = egui::ViewportBuilder::default()
        // so hoch, dass die Knöpfe im Über-Fenster auch bei langem Namen und langer Beschreibung zu sehen sind
        .with_inner_size([800.0, 600.0])
        .with_min_inner_size([480.0, 360.0])
        .with_icon(icon.clone())
        .with_app_id("the-cleaner");
    let shot = shot_path(&args);
    let options = || eframe::NativeOptions { viewport: viewport.clone(), ..Default::default() };
    let run = rust_bausteine::window::run(
        PROGRAM.name,
        options,
        Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, shot, &icon)))),
    );
    if let Err(e) = &run {
        // ohne Konsole bliebe der Fehler sonst unsichtbar
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(format!("{} startet nicht", PROGRAM.name))
            .set_description(e.to_string())
            .show();
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_file_is_named() {
        let text = problem_text(&settings::Problem::Damaged { kept: "settings.damaged.json".into() }, Path::new(""));
        assert!(text.starts_with("Die Einstellungen waren beschädigt"), "{text}");
        assert!(text.contains("settings.damaged.json"), "{text}");
    }

    /// Ein Ordner lässt sich auf keinem System als Datei lesen.
    #[test]
    fn a_refused_save_is_explained() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(matches!(settings::load::<Conf>(folder), Err(settings::Problem::Unreadable(_))));
        let refused = settings::save(folder, &Conf::default()).unwrap_err();
        let text = save_text(&refused, folder);
        assert!(text.contains(UNREAD_HELP) && !text.contains(&refused.to_string()), "{text}");
    }

    #[test]
    fn a_failed_save_names_the_file_and_the_reason() {
        let full = std::io::Error::new(std::io::ErrorKind::StorageFull, "voll");
        let text = save_text(&full, Path::new("settings.json"));
        assert!(text.contains("settings.json") && text.ends_with("voll"), "{text}");
    }

    #[test]
    fn screenshot_path() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(shot_path(&args(&["--screenshot", "a.png"])), Some("a.png".into()));
        assert_eq!(shot_path(&args(&["--screenshot"])), None);
        assert_eq!(shot_path(&args(&[])), None);
    }

    /// Abstände und Farben kommen aus rust-bausteine.
    #[test]
    fn looks_like_the_others() {
        look::check::sources(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
    }
}
