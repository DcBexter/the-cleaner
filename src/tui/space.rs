//! Disk space: the view "What takes up the space?" from rust-bausteine with what this program adds to it. Its list, its
//! questions and its keys are its own; what it does not know goes on to the rest.

use super::{Tab, Then, Tui};
use crate::harmless;
use crate::say::{get, t};
use crate::world::{self, Marked, World};
use cleaner_core::finding::Finding;
use cleaner_core::run::{self, Shown};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::Line;
use rust_bausteine::space::{Action, scan};
use rust_bausteine::space_terminal::View;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) struct Space {
    pub(super) view: View,
    marked: Marked,
    /// A folder is being typed.
    pub(super) folder: Option<String>,
}

impl Space {
    pub(super) fn new(world: World) -> Space {
        // Nobody has to be woken: the view is asked as long as it is on the screen.
        let mut view = View::new(world.stays(), || {});
        world.invent_space(&mut view.session);
        Space { view, marked: Marked::default(), folder: None }
    }
}

impl Tui {
    fn findings(&self) -> impl Iterator<Item = &Finding> + Clone {
        self.found.iter().map(|one| &one.finding)
    }

    /// Shows a folder there, from a finding.
    pub(super) fn show_space(&mut self, folder: &Path) {
        self.space.view.go_to(folder);
        self.visit(Tab::Space);
    }

    /// Whether the key belonged to the view.
    pub(super) fn key_space(&mut self, key: KeyEvent) -> bool {
        if self.type_folder(key.code) {
            return true;
        }
        let used = self.space.view.key(key);
        self.act_on_space();
        used
    }

    /// What the view wants the program to do. To be asked after each key and each time it was drawn.
    pub(super) fn act_on_space(&mut self) {
        for action in self.space.view.actions() {
            self.act_space(action);
        }
    }

    fn type_folder(&mut self, code: KeyCode) -> bool {
        let Some(typed) = &mut self.space.folder else { return false };
        match code {
            KeyCode::Char(c) => typed.push(c),
            KeyCode::Backspace => _ = typed.pop(),
            KeyCode::Esc => self.space.folder = None,
            KeyCode::Enter => {
                let typed = self.space.folder.take().unwrap_or_default();
                if typed.trim().is_empty() {
                    return true;
                }
                let folder = scan::tidy(&typed);
                if folder.is_dir() || self.world.is_sample() {
                    self.space.view.session.read(&folder);
                } else {
                    let text = t("Diesen Ordner gibt es nicht:", "There is no such folder:");
                    self.warn(format!("{text} {typed}"));
                }
            }
            _ => {}
        }
        true
    }

    fn act_space(&mut self, action: Action) {
        match action {
            Action::Delete { paths, way } => {
                let findings = self.world.chosen(&paths, way);
                self.begin(Then::Chosen(paths, findings));
            }
            Action::StopDelete => {
                if let Some(job) = &self.job {
                    job.stream.progress.cancel();
                }
            }
            Action::Open(path) => self.show_outside(Shown::Open(&path), &path),
            Action::Reveal(path) => self.show_outside(Shown::Reveal(&path), &path),
            Action::Copy(text) => self.copy(&text),
            Action::Mark(at) => {
                if let Some(id) = self.space.marked.id(at).map(str::to_owned) {
                    self.show_finding(&id);
                }
            }
            Action::PickFolder => self.space.folder = Some(String::new()),
            // not offered, see `Session::offers`, and there are no switches to keep
            Action::Properties(_) | Action::Elevate(_) | Action::Save => {}
        }
    }

    fn show_outside(&mut self, what: Shown, path: &Path) {
        if self.world.is_sample() {
            return self.say(path.display().to_string());
        }
        if let Err(error) = run::show(what) {
            self.warn(format!("{}: {error}", path.display()));
        }
    }

    /// The terminal puts it into the clipboard, also over SSH. Not every one does, and none says so.
    fn copy(&mut self, text: &str) {
        use base64::{Engine, prelude::BASE64_STANDARD};
        if !cfg!(test) {
            let mut out = std::io::stdout();
            let _ = write!(out, "\x1b]52;c;{}\x07", BASE64_STANDARD.encode(text)).and_then(|()| out.flush());
        }
        self.say(format!("{} {text}", t("Kopiert, wenn das Terminal es kann:", "Copied, if the terminal can:")));
    }

    /// Goes to this finding, whatever is searched for or folded there.
    fn show_finding(&mut self, id: &str) {
        let Some(one) = self.found.iter().find(|one| one.finding.id == id) else { return };
        self.unfolded[one.finding.risk as usize] = true;
        self.area = None;
        self.visit(Tab::Clean);
        let list = self.list();
        list.query.clear();
        (list.key, list.moved) = (id.to_owned(), true);
    }

    /// What became of the chosen paths. `None`: the work crashed.
    pub(super) fn chosen_deleted(&mut self, paths: &[PathBuf], report: Option<&cleaner_core::Report>) {
        self.space.view.session.deleted(world::outcomes(paths, report));
        // what the search has found there is not true any more
        if !self.searching() && self.world.touches(self.findings(), paths) {
            self.load(Tab::Clean);
        }
    }

    pub(super) fn draw_space(&mut self, frame: &mut Frame, inner: Rect) {
        let findings = self.found.iter().map(|one| &one.finding);
        if !self.searching() {
            self.space.marked.refresh(self.world, findings, &mut self.space.view.session);
        }
        let own = matches!(self.job.as_ref().map(|job| &job.then), None | Some(Then::Chosen(..)));
        let line = if let Some(typed) = &self.space.folder {
            let text = format!("{} {}_", t("Laufwerk oder Ordner:", "Drive or folder:"), harmless(typed));
            Some(Line::from(text).cyan().bold())
        } else {
            (!own || !self.note.is_empty()).then(|| self.info(inner.width as usize))
        };
        let [above, body] =
            Layout::vertical([Constraint::Length(u16::from(line.is_some())), Constraint::Min(0)]).areas(inner);
        frame.render_widget(line, above);
        self.space.view.draw(frame, body);
        self.world.invent_duplicates(&mut self.space.view.session);
    }

    /// For a finding: its folder in the view, or why there is none.
    pub(super) fn show_folder_of(&mut self, i: usize) {
        let finding = &self.found[i].finding;
        match self.world.folder_of(finding) {
            Some(folder) => self.show_space(&folder),
            None => {
                let text = t("{} liegt nicht in einem Ordner.", "{} does not lie in a folder.");
                self.say(text.replace("{}", &harmless(get(&self.found[i].finding.title))));
            }
        }
    }
}
