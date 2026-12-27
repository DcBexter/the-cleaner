//! What a build folder holds: its size, and whether it is really only what a build made. The same look is taken once more
//! right before deleting.

use super::own::Own;
use super::paths::{key, read};
use super::projects::{Part, Project, Rule};
use super::running::{self, Used};
use crate::context::{self, Context};
use crate::finding::{Area, Built, FileSet, Finding, Plan, Risk, wildcard};
use crate::places;
use crate::sweep;
use crate::text::{Text, t};
use rust_bausteine::files::Entry;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};

const DAY: i64 = 24 * 60 * 60;
/// Ticked after so many days without a change to the sources.
const QUIET_DAYS: i64 = 14;
/// A build folder that changed so recently belongs to a build that is running, or to one that just ended.
const BUILDING: i64 = 60 * 60;
/// Files a program keeps its data in. A build does not make them. Only for rules that do not say what the build makes, the
/// others know better.
const DATABASES: &[&str] = &["db", "db3", "sqlite", "sqlite3", "mdf", "mdb", "accdb", "litedb", "realm"];
/// Somebody put these folders aside on purpose.
const BACKUPS: &[&str] = &["backup", "sicherung", "kopie", " - copy", "copy of"];

/// What one look into a build folder tells.
#[derive(Default)]
struct Seen {
    newest: AtomicI64,
    /// Somebody keeps a repository in there: a worktree or a clone.
    repository: AtomicBool,
    /// Terraform wrote down there what it runs. Nobody else knows.
    state: AtomicBool,
    /// Data of a program that was started from there
    database: OnceLock<String>,
}

impl Seen {
    fn note(&self, entry: &Entry, folder: &Path, rule: Option<&Rule>, repos: &[String]) {
        if entry.touched() > self.newest.load(Relaxed) && !entry.is_folder {
            self.newest.fetch_max(entry.touched(), Relaxed);
        }
        if entry.name == ".git" {
            // Some tools clone into their folder themselves.
            let inside = inside(folder, entry.folder);
            let fits = |place: &String| {
                let (place, inside): (Vec<_>, Vec<_>) = (place.split('/').collect(), inside.split('/').collect());
                place.len() == inside.len() && place.iter().zip(inside).all(|(pattern, name)| wildcard(pattern, name))
            };
            if !repos.iter().any(fits) {
                self.repository.store(true, Relaxed);
            }
        }
        let Some(rule) = rule.filter(|_| !entry.is_folder) else { return };
        let name = entry.name.as_encoded_bytes();
        let Some(end) = name.iter().rposition(|byte| *byte == b'.').map(|at| &name[at + 1..]) else { return };
        let is = |other: &str| end.eq_ignore_ascii_case(other.as_bytes());
        if is("tfstate") && has_resources(&entry.folder.join(entry.name)) {
            self.state.store(true, Relaxed);
        }
        // A program keeps its data near itself. Deeper down lie files of the packages it was built from.
        let near = || inside(folder, entry.folder).split('/').count() <= 3;
        if rule.products.is_empty()
            && DATABASES.iter().any(|kind| is(kind))
            && has_programs(rule)
            && self.database.get().is_none()
            && near()
        {
            let _ = self.database.set(entry.name.to_string_lossy().into_owned());
        }
    }
}

/// One look into a build folder while somebody walks through it: a source for its finding, a worktree for all of them.
pub(super) struct Watch<'a> {
    seen: Seen,
    own: Option<Own<'a>>,
    pub part: &'a Part,
}

impl<'a> Watch<'a> {
    pub fn new(cx: &'a Context, project: &'a Project, part: &'a Part) -> Self {
        Self { seen: Seen::default(), own: Own::new(cx, project, part), part }
    }

    pub fn note(&self, entry: &Entry) {
        self.seen.note(entry, &self.part.folder, Some(self.part.rule), &self.part.rule.repos);
        if let Some(own) = &self.own {
            own.note(entry);
        }
    }

    /// Does something in it belong to somebody, so that it has to stay?
    pub fn must_stay(&self) -> bool {
        self.seen.repository.load(Relaxed) || self.seen.state.load(Relaxed)
    }

    fn newest(&self) -> i64 {
        self.seen.newest.load(Relaxed)
    }

    /// Files the build does not seem to have made, and whether there are more.
    pub fn strange(self) -> (Vec<String>, bool) {
        let (names, more) = self.own.map(Own::found).unwrap_or_default();
        (self.seen.database.into_inner().into_iter().chain(names).collect(), more)
    }
}

/// The part of `path` below the build folder, with `/`. The walk writes the real folder, which may start in another way
/// than the one that was found, but both are equally deep.
fn inside(folder: &Path, path: &Path) -> String {
    let below: Vec<_> =
        path.components().skip(folder.components().count()).map(|c| c.as_os_str().to_string_lossy()).collect();
    below.join("/")
}

/// Does somebody start programs right from this folder? Not from downloaded packages, and in folders with a dot in front
/// (`.angular/cache`) are databases of the tool itself.
fn has_programs(rule: &Rule) -> bool {
    rule.risk() == Risk::Safe && !rule.folders.iter().any(|folder| folder.starts_with('.') || folder.contains("/."))
}

/// Without a remote backend this file is the only place that knows the servers Terraform started. One that only names a
/// backend has no resources. What cannot be read counts as important.
fn has_resources(file: &Path) -> bool {
    let state = read(file).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    state.is_none_or(|state| {
        let some = |value: &serde_json::Value| value.as_array().is_some_and(|all| !all.is_empty());
        let old = state["modules"].as_array().into_iter().flatten();
        some(&state["resources"]) || old.into_iter().any(|m| m["resources"].as_object().is_some_and(|r| !r.is_empty()))
    })
}

/// A build folder with what `sweep` would take from it.
struct Measured<'a> {
    part: &'a Part,
    set: FileSet,
    risk: Risk,
    bytes: u64,
    count: u64,
    newest: i64,
    /// Why this one needs a second look
    notes: Vec<Text>,
}

/// `None` when it is empty, or when something in it must stay.
fn measure<'a>(cx: &Context, project: &'a Project, part: &'a Part, now: i64) -> Option<Measured<'a>> {
    let rule = part.rule;
    let watch = Watch::new(cx, project, part);
    let look = |entry: &Entry| watch.note(entry);
    let (mut set, bytes, count) = sweep::files::measure_watched(part.set(), now, &cx.stop(), &look)?;
    if count == 0 || watch.must_stay() {
        return None;
    }
    let newest = watch.newest();
    set.built = Some(Built { newest, count, repos: &rule.repos, proven: false });
    let (mut risk, mut notes) = (rule.risk(), Vec::new());
    let place = part.folder.display();
    let (names, more) = watch.strange();
    if !names.is_empty() {
        risk = Risk::Touchy;
        let (de, en) = (names.join("“, „"), names.join("”, “"));
        let (und, and) = if more { (" und mehr", " and more") } else { ("", "") };
        notes.push(t(
            &format!("In {place} liegt „{de}“{und}. Das ist wohl nicht beim Bauen entstanden, es ist danach weg."),
            &format!("In {place} lies “{en}”{and}. The build does not seem to have made it, it is gone afterwards."),
        ));
    }
    let more = self::notes(part);
    if !more.is_empty() {
        risk = Risk::Touchy;
        notes.extend(more);
    }
    Some(Measured { part, set, risk, bytes, count, newest, notes })
}

/// Why this build folder is touchy, whatever files are in it.
pub(super) fn notes(part: &Part) -> Vec<Text> {
    let place = part.folder.display();
    let mut notes = Vec::new();
    if part.maybe_program {
        notes.push(t(
            &format!(
                "Bei {place} deutet nichts auf eigene Entwicklung hin (kein Git, kein Editor). Gehört der Ordner \
                 zu einem fertigen Programm, startet es danach nicht mehr."
            ),
            &format!(
                "Nothing at {place} shows that somebody develops there (no Git, no editor). If it \
                 belongs to a finished program, that no longer starts afterwards."
            ),
        ));
    }
    // `terraform workspace select` is only written down here.
    let workspace = read(&part.folder.join("environment")).unwrap_or_default();
    if part.rule.title == "Terraform" && !["", "default"].contains(&workspace.trim()) {
        let workspace = workspace.trim();
        notes.push(t(
            &format!(
                "In {place} ist der Workspace „{workspace}“ gewählt. Danach gilt „default“, \
                 wählen Sie ihn also vor dem nächsten „terraform apply“ neu."
            ),
            &format!(
                "In {place} the workspace “{workspace}” is selected. Afterwards “default” \
                 counts, so select it again before the next “terraform apply”."
            ),
        ));
    }
    notes
}

/// Something starts by itself from here, or whenever somebody types its name.
pub(super) fn leads_to(place: &Path) -> Text {
    let place = place.display();
    t(
        &format!("Der Suchpfad, ein Dienst, eine Aufgabe oder eine Verknüpfung führt nach {place}."),
        &format!("The search path, a service, a task or a shortcut leads to {place}."),
    )
}

/// One finding for each risk: what comes back by itself must not wait for a decision about the rest.
pub(super) fn findings(cx: &Context, project: &Project, used: &Used, now: i64) -> Vec<Finding> {
    let mut parts: Vec<Measured> = project.parts.iter().filter_map(|part| measure(cx, project, part, now)).collect();
    parts.sort_by_key(|part| std::cmp::Reverse(part.bytes));
    let days = (project.changed > 0).then(|| (now - project.changed).max(0) / DAY);
    let root = key(&project.root);
    // On Linux this also finds a server that was started in the project.
    let running = used.runs_in(&root);
    let put_aside = BACKUPS.iter().any(|word| root.to_lowercase().contains(word));
    let mut out = Vec::new();
    for risk in [Risk::Safe, Risk::Costs, Risk::Touchy] {
        let mine: Vec<&Measured> = parts.iter().filter(|part| part.risk == risk).collect();
        if mine.is_empty() {
            continue;
        }
        let mut after: Vec<Text> = Vec::new();
        for Measured { part, .. } in &mine {
            let text = t(&part.rule.after[0], &part.rule.after[1]);
            if !after.contains(&text) {
                after.push(text);
            }
        }
        // Every tool says it in its own words, and that is always the same.
        if risk == Risk::Safe && after.len() > 2 {
            after = vec![t(
                "Der nächste Build legt alles neu an und dauert einmal länger.",
                "The next build makes everything again and takes longer once.",
            )];
        }
        after.extend(mine.iter().flat_map(|part| part.notes.iter().cloned()));
        let mut what = vec![what(risk, &mine), root_of(project), since(days)];
        let led: Vec<_> = mine.iter().filter(|part| used.leads_to(&key(&part.part.folder))).collect();
        if let Some(part) = led.first() {
            what.push(leads_to(&part.part.folder));
        }
        let unsure = mine.iter().any(|part| !part.part.untracked);
        if unsure {
            what.push(t(
                "Ob die Versionsverwaltung etwas davon verfolgt, ließ sich nicht prüfen.",
                "Whether the version control keeps track of any of it could not be checked.",
            ));
        }
        let id = format!("project:{root}#{}", risk_name(risk));
        let sets: Vec<FileSet> = mine.iter().map(|part| part.set.clone()).collect();
        let admin = sets.iter().any(|set| places::needs_admin(&set.folder));
        let plan = Plan::Files(sets);
        let mut finding =
            Finding::new(&id, Area::Developer, risk, title(project, &mine), join(&what), join(&after), plan);
        finding.admin = admin;
        for program in mine.iter().flat_map(|part| &part.part.rule.busy) {
            if !finding.busy.contains(program) {
                finding.busy.push(program.clone());
            }
        }
        let building = running
            || mine.iter().any(|part| now - part.newest < BUILDING)
            || finding.busy.iter().any(|program| context::is_running(cx.running(), program));
        let quiet = days.is_some_and(|days| days >= QUIET_DAYS) && !building;
        finding.ticked = risk == Risk::Safe && quiet && led.is_empty() && !unsure && !put_aside;
        let names =
            mine.iter().map(|part| crate::finding::Part::new(part.part.folder.display().to_string(), part.bytes));
        let names = names.collect();
        let (bytes, count) = (mine.iter().map(|p| p.bytes).sum(), mine.iter().map(|p| p.count).sum());
        out.push(finding.measured(bytes, count, names));
    }
    out
}

/// Asked right before deleting: is it still what the search saw? The window may stay open for days, and meanwhile
/// somebody may have built, started a program or put a worktree there.
pub(crate) fn unchanged(sets: &[FileSet]) -> Result<(), Text> {
    let mut running = None;
    for set in sets {
        let Some(built) = &set.built else { continue };
        let folder = key(&set.folder);
        let running = running.get_or_insert_with(running::programs);
        if running.iter().any(|program| super::paths::is_in(program, &folder)) {
            return Err(t(
                "Ein Programm aus diesem Projekt läuft gerade. Beenden Sie es, und räumen Sie dann noch einmal auf",
                "A program from this project is running. Quit it, and then clean up again",
            ));
        }
        let seen = Seen::default();
        let look = |entry: &Entry| seen.note(entry, &set.folder, None, built.repos);
        let measured =
            sweep::files::measure_watched(set.clone(), crate::journal::now(), &AtomicBool::new(false), &look);
        let Some((_, _, count)) = measured else { continue };
        if seen.newest.into_inner() > built.newest || count > built.count || seen.repository.into_inner() {
            return Err(t(
                "Dort hat sich seit der Suche etwas geändert, vielleicht wird gerade daran gearbeitet. Suchen Sie noch \
                 einmal",
                "Something there has changed since the search, maybe somebody is working on it. Search again",
            ));
        }
    }
    Ok(())
}

fn risk_name(risk: Risk) -> &'static str {
    match risk {
        Risk::Safe => "safe",
        Risk::Costs => "costs",
        Risk::Touchy => "touchy",
    }
}

/// `wetterstation (Rust, Node)`, the largest first
fn title(project: &Project, parts: &[&Measured]) -> Text {
    let kinds = |german: bool| {
        let mut kinds: Vec<&str> = Vec::new();
        for rule in parts.iter().map(|part| part.part.rule) {
            let kind = rule.title_en.as_deref().filter(|_| !german).unwrap_or(&rule.title);
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        let more = if kinds.len() > 3 { " …" } else { "" };
        kinds.truncate(3);
        kinds.join(", ") + more
    };
    let name = &project.title;
    t(&format!("{name} ({})", kinds(true)), &format!("{name} ({})", kinds(false)))
}

fn join(texts: &[Text]) -> Text {
    let join = |pick: fn(&Text) -> &String| {
        texts.iter().map(|text| pick(text).as_str()).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ")
    };
    t(&join(|text| &text.de), &join(|text| &text.en))
}

fn root_of(project: &Project) -> Text {
    let place = project.root.display();
    t(&format!("Projektordner: {place}."), &format!("Project folder: {place}."))
}

fn what(risk: Risk, parts: &[&Measured]) -> Text {
    match risk {
        Risk::Safe => t(
            "Dateien, die beim Bauen des Projekts entstanden sind.",
            "Files that were made when building the project.",
        ),
        Risk::Costs => t("Geladene und gebaute Teile des Projekts.", "Downloaded and built parts of the project."),
        Risk::Touchy if parts.iter().all(|part| part.notes.is_empty()) => t(
            "Eine Umgebung mit installierten Paketen für dieses Projekt.",
            "An environment with installed packages for this project.",
        ),
        Risk::Touchy => t(
            "Geladene und gebaute Teile des Projekts, in denen auch Eigenes liegen kann.",
            "Downloaded and built parts of the project that may also hold something of your own.",
        ),
    }
}

fn since(days: Option<i64>) -> Text {
    match days {
        None => t("", ""),
        Some(0) => t("Am Quelltext wurde heute gearbeitet.", "The sources were changed today."),
        Some(1) => t("Am Quelltext wurde gestern gearbeitet.", "The sources were changed yesterday."),
        Some(n) => t(
            &format!("Der Quelltext ist seit {n} Tagen unverändert."),
            &format!("The sources have not changed for {n} days."),
        ),
    }
}
