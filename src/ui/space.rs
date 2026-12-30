//! Disk space: the view "What takes up the space?" from rust-bausteine with what this program adds to it. What a person
//! chooses there is deleted by `sweep` like everything else, and the findings of the search are signs at their folders.

use super::clean;
use super::say::t;
use super::work::Stream;
use super::{Act, Env};
use crate::world::{self, Marked, World};
use eframe::egui::{self, Ui};
use rust_bausteine::look::step;
use rust_bausteine::space::{Action, Outcome, Session};
use rust_bausteine::space_window::{self as window, Settings};
use std::path::{Path, PathBuf};

pub struct View {
    /// Made when somebody first comes here, so the program starts as fast as without it.
    view: Option<window::View>,
    marked: Marked,
    /// The window of the system in which a folder is chosen
    picking: Option<Stream<Option<PathBuf>>>,
}

impl View {
    pub fn new() -> Self {
        Self { view: None, marked: Marked::default(), picking: None }
    }

    pub fn session(&mut self) -> Option<&mut Session> {
        self.view.as_mut().map(|view| &mut view.session)
    }

    /// Only looks which drives there are. Nothing is read before somebody chooses one.
    pub fn open(&mut self, ctx: &egui::Context, world: World, settings: &Settings) -> &mut window::View {
        self.view.get_or_insert_with(|| {
            let mut view = window::View::new(ctx, world.stays());
            view.settings = settings.clone();
            world.invent_space(&mut view.session);
            world.offer_rights(&mut view.session);
            view
        })
    }

    pub fn on_duplicates(&self) -> bool {
        self.view.as_ref().is_some_and(|view| view.tab == window::Tab::Dups)
    }

    /// To the duplicates, or away from them to the folders. The list of files stays when somebody was there.
    pub fn turn_to_duplicates(&mut self, on: bool) {
        let Some(view) = &mut self.view else { return };
        if on {
            view.tab = window::Tab::Dups;
        } else if view.tab == window::Tab::Dups {
            view.tab = window::Tab::Folders;
        }
    }

    pub fn has_tree(&self) -> bool {
        self.view.as_ref().is_some_and(|view| view.session.tree().is_some())
    }

    pub fn pick_folder(&mut self, ctx: &egui::Context) {
        let title = t("Ordner auswählen", "Choose a folder");
        // in a thread, otherwise the window would stand still for as long
        self.picking = Some(Stream::once(ctx, move |_| rfd::FileDialog::new().set_title(title).pick_folder()));
    }

    pub fn collect(&mut self) {
        if let Some(answer) = self.picking.as_ref().and_then(Stream::answer) {
            self.picking = None;
            if let (Some(session), Some(folder)) = (self.session(), answer.flatten()) {
                session.read(&folder);
            }
        }
    }

    /// These folders were cleaned from somewhere else.
    pub fn changed(&mut self, folders: &[PathBuf]) {
        if let Some(session) = self.session() {
            world::read_again(session, folders);
        }
    }

    pub fn deleted(&mut self, outcomes: Vec<Outcome>) {
        if let Some(session) = self.session() {
            session.deleted(outcomes);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, env: &Env, settings: &mut Settings, found: &clean::View, acts: &mut Vec<Act>) {
        let world = env.world();
        self.open(ui.ctx(), world, settings);
        if self.on_duplicates() && !self.has_tree() {
            // the drives below say nothing of duplicates
            let frame = super::padded(ui, step::L, step::S);
            egui::Panel::top("duplicates").frame(frame).show(ui, |ui| {
                let text = t(
                    "Erst ein Laufwerk oder einen Ordner wählen, dann lassen sich darin Duplikate suchen.",
                    "First choose a drive or a folder, then duplicates can be looked for in it.",
                );
                ui.add(egui::Label::new(text).wrap());
            });
        }
        let Some(view) = &mut self.view else { return };
        if !found.searching() {
            self.marked.refresh(world, found.findings(), &mut view.session);
        }
        let actions = view.show(ui);
        world.invent_duplicates(&mut view.session);
        for action in actions {
            match action {
                Action::Delete { paths, way } => acts.push(Act::DeleteChosen(paths, way)),
                Action::StopDelete => acts.push(Act::CancelJob),
                Action::Open(path) => acts.push(Act::Open(path)),
                Action::Reveal(path) => acts.push(Act::Reveal(path)),
                Action::Copy(text) => ui.ctx().copy_text(text),
                Action::Mark(at) => acts.extend(self.marked.id(at).map(|id| Act::ShowFinding(id.to_owned()))),
                Action::PickFolder => acts.push(Act::PickFolder),
                Action::Save => {
                    settings.clone_from(&view.settings);
                    acts.push(Act::Look);
                }
                Action::Elevate(path) => view.session.read_elevated(&path),
                // not offered, see `Session::offers`
                Action::Properties(_) => {}
            }
        }
    }

    /// For pictures: one step after the other until the view shows what the name says.
    pub fn pose(&mut self, what: &str, frame: u32) {
        use window::Tab;
        let Some(view) = &mut self.view else { return };
        let home = |rest: &str| cleaner_core::demo::path(rest);
        match (what, frame) {
            ("space-drives" | "duplicates", _) => {}
            (_, 3) => view.go_to(&home("Videos/Sommer 2026")),
            ("space" | "space-question", 8) => view.go_to(&home("Projekte/wetterstation/target")),
            ("space-files", 8) => view.tab = Tab::Files,
            ("space-duplicates", 8) => view.tab = Tab::Dups,
            ("space-question", 12) => {
                let paths = ["Videos/Sommer 2026", "Projekte/wetterstation/target", "Downloads"].map(home);
                let ids = view.session.tree().map(|tree| tree.find(&paths).into_iter().flatten().collect());
                view.session.ask(ids.unwrap_or_default(), rust_bausteine::space::Way::ForGood);
            }
            _ => {}
        }
    }

    /// Goes to this folder, whatever is there now.
    pub fn go_to(&mut self, ctx: &egui::Context, world: World, settings: &Settings, path: &Path) {
        self.open(ctx, world, settings).go_to(path);
    }

    #[cfg(test)]
    pub fn sign(&self, id: u64) -> Option<&str> {
        self.marked.id(id)
    }

    #[cfg(test)]
    pub fn loading(&self) -> bool {
        self.view.as_ref().is_some_and(|view| view.session.is_waiting() || view.session.is_listing())
    }
}
