#![windows_subsystem = "windows"]
//! The Cleaner, the window. `--screenshot picture.png` saves a picture of it with sample data and ends the program;
//! release.yml needs that. Look, settings and updates come from https://github.com/DcBexter/rust-bausteine.
mod fetch;
#[cfg(unix)]
mod launcher;
#[cfg(windows)]
mod screen;
mod ui;
mod world;

use cleaner_core::settings::Settings;
use eframe::egui;
use rust_bausteine::update::{Program, TEXTS};
use ui::{App, Start, say};

const ABOUT: &str = "Cleans up your computer and explains first what can go and why";

/// Never change the names of the files: published versions look for exactly these.
pub const PROGRAM: Program = Program {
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
    // The helper with administrator rights is the program for the terminal, so both always have the same version.
    companions: &[("the-cleaner-cli.exe", "bin/the-cleaner-cli")],
    // on Linux it would otherwise go on in the terminal it may have been started from
    start_args: &["--window"],
    terminal: false,
    special: || None,
    translate,
};

/// The texts of the update window in the language of the person.
fn translate(english: &'static str) -> &'static str {
    if !say::german() {
        return english;
    }
    if english == ABOUT {
        return "Räumt den Computer auf und erklärt vorher, was weg kann und warum";
    }
    TEXTS.iter().find(|text| text.0 == english).map_or(english, |text| text.1)
}

/// What the command line wants, and how large the window is.
fn read_args(args: &[String]) -> (Start, [f32; 2]) {
    let after = |name: &str| args.iter().position(|arg| arg == name).and_then(|at| args.get(at + 1));
    let has = |name: &str| args.iter().any(|arg| arg == name);
    let shot = after("--screenshot").map(Into::into);
    let size = after("--size").and_then(|size| {
        let (w, h) = size.split_once('x')?;
        Some([w.parse().ok()?, h.parse().ok()?])
    });
    let start = Start {
        // a picture never shows what is on a real computer
        demo: has("--demo") || shot.is_some(),
        tab: after("--tab").cloned().unwrap_or_default(),
        dark: has("--dark"),
        language: after("--lang").cloned().unwrap_or_else(|| if shot.is_some() { "de".into() } else { String::new() }),
        scale: after("--scale").and_then(|scale| scale.parse().ok()).filter(|scale| (0.5..=4.0).contains(scale)),
        shot,
    };
    (start, size.unwrap_or([1060.0, 700.0]))
}

fn main() -> eframe::Result {
    cleaner_core::libraries::only_from_the_system();
    // Started from a terminal, the program for the terminal is meant, see launcher.rs.
    #[cfg(unix)]
    launcher::go_on_in_terminal();
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into()).collect();
    // The helper with administrator rights and the scheduled run are this program too: on Windows it has no console that
    // flashes up, and without an installation there is no other one.
    let newer_rules = |settings: &Settings| _ = fetch::rules_if_due(&PROGRAM, settings.update_rules);
    if cleaner_core::elevate::start(&args).is_some() || cleaner_core::schedule::start(&args, newer_rules) {
        return Ok(());
    }
    let (start, [w, h]) = read_args(&args);
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../packaging/icon.png")).expect("icon.png");
    let mut viewport = egui::ViewportBuilder::default()
        .with_min_inner_size([760.0, 520.0])
        .with_icon(icon.clone())
        // Wayland finds the-cleaner.desktop by this name
        .with_app_id("the-cleaner");
    let picture = start.shot.is_some();
    if picture {
        // the picture is `--scale` times as large, whatever the screen has
        let scale = start.scale.unwrap_or(1.0);
        viewport = viewport.with_inner_size([w * scale, h * scale]).with_min_inner_size([1.0, 1.0]);
        viewport = viewport.with_active(false).with_window_level(egui::WindowLevel::AlwaysOnBottom);
    } else {
        viewport = viewport.with_inner_size([w, h]);
    }
    let options = || eframe::NativeOptions {
        centered: true,
        viewport: viewport.clone(),
        #[cfg(windows)]
        window_builder: if picture { None } else { Some(Box::new(screen::fit)) },
        ..Default::default()
    };
    let run = rust_bausteine::window::run(
        PROGRAM.name,
        options,
        Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, start, &icon)))),
    );
    if let Err(e) = &run {
        // without a console the error would stay unseen
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(format!("{} {}", PROGRAM.name, say::t("startet nicht", "does not start")))
            .set_description(e.to_string())
            .show();
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line() {
        let read = |line: &str| read_args(&line.split_whitespace().map(String::from).collect::<Vec<_>>());
        let (start, size) = read("");
        assert!(!start.demo && start.shot.is_none() && start.language.is_empty() && size == [1060.0, 700.0]);
        let (start, size) = read("--screenshot a.png --tab speed --dark --lang en --size 800x600 --scale 1.5");
        assert_eq!((start.shot, size, start.scale), (Some("a.png".into()), [800.0, 600.0], Some(1.5)));
        assert!(start.demo && start.dark && start.tab == "speed" && start.language == "en");
        // nothing behind it, or nonsense
        let (start, size) = read("--demo --size big --scale 99 --screenshot");
        assert!(start.demo && start.shot.is_none() && start.scale.is_none() && size == [1060.0, 700.0]);
    }

    /// Distances and colours come from rust-bausteine.
    #[test]
    fn looks_like_the_others() {
        rust_bausteine::look::check::sources(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
    }
}
