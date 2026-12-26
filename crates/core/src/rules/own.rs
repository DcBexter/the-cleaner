//! Our own rules from `rules/own`, reviewed and built into the program. They delete for good.

use super::paths::{all, all_below};
use super::{Draft, Title, add, area, pair, par_map, risk};
use crate::context::{self, Context};
use crate::finding::{Change, FileSet, Fixed, Spared, Way, wildcard};
use crate::places;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::OnceLock;

const FILES: &[&str] = &[
    include_str!("../../../../rules/own/dev-container-cloud-git.toml"),
    include_str!("../../../../rules/own/dev-jvm-dotnet-spiele-editoren.toml"),
    include_str!("../../../../rules/own/dev-native-paketverwaltungen.toml"),
    include_str!("../../../../rules/own/dev-web-python-ki.toml"),
    include_str!("../../../../rules/own/linux-apps.toml"),
    include_str!("../../../../rules/own/linux-system.toml"),
    include_str!("../../../../rules/own/windows-apps.toml"),
    include_str!("../../../../rules/own/windows-system.toml"),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    rule: Vec<Rule>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    title: Title,
    area: String,
    risk: String,
    what: Vec<String>,
    after: Vec<String>,
    #[serde(default)]
    windows: Vec<String>,
    #[serde(default)]
    linux: Vec<String>,
    /// `VARIABLE` or `VARIABLE/rest`: a variable the tool itself reads, and what lies below. It replaces the usual place.
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    only: Vec<String>,
    /// Files with these names stay everywhere, folders with these names stay at the top, also when they come later.
    /// `v*/links` is a folder further down.
    #[serde(default)]
    keep: Vec<String>,
    #[serde(default)]
    min_age_days: u32,
    #[serde(default)]
    busy: Vec<String>,
    /// The tool's own command instead of deleting its files
    #[serde(default)]
    command: Vec<String>,
    /// Keys or `key:value`, traces only
    #[serde(default)]
    registry: Vec<String>,
    #[serde(default)]
    admin: bool,
    source: String,
}

/// Variables with more than one folder in them. In all others a `;` or `:` belongs to the name of the folder.
const LISTS: &[&str] = &["GOPATH", "NLTK_DATA"];

/// Why a rule offers nothing right now. Nobody drops a rule without one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    /// It names no place on this system.
    OtherSystem,
    /// None of its places is there, so the program is not in use here.
    NotHere,
    /// Area, risk or texts are wrong. A test keeps this from getting out.
    Broken,
}

/// The rules in the program. Read once.
fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        FILES.iter().filter_map(|text| toml::from_str::<File>(text).ok()).flat_map(|file| file.rule).collect()
    })
}

pub(super) fn drafts(cx: &Context) -> Vec<Draft> {
    par_map(rules(), |rule| draft(cx, rule).ok())
}

/// What the rule takes on this computer, or why nothing.
fn draft(cx: &Context, rule: &Rule) -> Result<Draft, Why> {
    let places = if cfg!(windows) { &rule.windows } else { &rule.linux };
    let registry = if cfg!(windows) { rule.registry.as_slice() } else { &[] };
    if places.is_empty() && rule.env.is_empty() && registry.is_empty() {
        return Err(Why::OtherSystem);
    }
    let changes: Vec<Change> = registry.iter().flat_map(|key| keys(key)).filter_map(|key| change(&key)).collect();
    let mut sets = Vec::new();
    // Every program of this user can set a variable. So none of them decides what goes with administrator rights:
    // neither here nor in the part of a finding that asks for them.
    let is_ours = |set: &FileSet| !places::needs_admin(&set.folder);
    for raw in rule.env.iter().filter(|_| !context::is_elevated()) {
        let (name, rest) = raw.split_once('/').unwrap_or((raw, ""));
        let Some(value) = cx.var(name) else { continue };
        let bases = if LISTS.contains(&name) { std::env::split_paths(&value).collect() } else { vec![value.into()] };
        for base in bases {
            for set in take(cx, rule, |rest| all_below(cx, &base, rest), rest).into_iter().filter(is_ours) {
                add(&mut sets, set);
            }
        }
    }
    // A tool that was told another place does not use the usual one, and its command would not clean it either.
    if sets.is_empty() || rule.command.is_empty() {
        for raw in places {
            let is_temp = raw.starts_with("%TEMP%");
            for set in take(cx, rule, |raw| all(cx, raw), raw).into_iter().filter(|set| !is_temp || is_ours(set)) {
                add(&mut sets, set);
            }
        }
    }
    if sets.is_empty() && changes.is_empty() {
        return Err(Why::NotHere);
    }
    Ok(Draft {
        id: format!("own:{}", rule.id),
        area: area(&rule.area).ok_or(Why::Broken)?,
        risk: risk(&rule.risk).ok_or(Why::Broken)?,
        title: rule.title.text(),
        what: pair(&rule.what).ok_or(Why::Broken)?,
        after: pair(&rule.after).ok_or(Why::Broken)?,
        source: Some(rule.source.clone()),
        reviewed: true,
        fresh: false,
        admin: rule.admin,
        busy: rule.busy.clone(),
        command: command(cx, rule, &sets),
        sets,
        changes,
        app: None,
    })
}

/// The sets for one place of a rule: a folder with everything in it, a file, or `…/*` for what lies in a folder.
fn take(cx: &Context, rule: &Rule, find: impl Fn(&str) -> Vec<PathBuf>, raw: &str) -> Vec<FileSet> {
    let is_kept = |name: &str| rule.keep.iter().any(|keep| wildcard(keep, name));
    let spared = rule.keep.iter().map(|name| Spared {
        below: name.split('/').map(str::to_owned).collect(),
        only: Vec::new(),
        deep: true,
    });
    let spared: Vec<Spared> = spared.collect();
    let set = |folder: PathBuf| FileSet {
        only: rule.only.clone(),
        keep: rule.keep.clone(),
        spared: spared.clone(),
        // A pattern counts for the folder that is named, not for everything below.
        deep: rule.only.is_empty(),
        older_than_days: (rule.min_age_days > 0).then_some(rule.min_age_days),
        ..FileSet::all(folder, Way::ForGood)
    };
    let mut out = Vec::new();
    // `…/*` are the files in the folder itself and the folders in it. One set for all the files, not one for each.
    let (raw, level) = match raw.strip_suffix('*') {
        Some(folder) if folder.is_empty() || folder.ends_with('/') => (folder, true),
        _ => (raw, false),
    };
    for place in find(raw) {
        if place.is_file() {
            let name = place.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let parent = place.parent().map(PathBuf::from).unwrap_or_default();
            if rule.only.is_empty() || rule.only.iter().any(|only| wildcard(only, &name)) {
                out.push(FileSet { only: vec![name], deep: false, ..set(parent) });
            }
        } else if level {
            let subfolders = cx.listing(&place);
            let subfolders = subfolders.iter().filter(|e| e.is_dir && !is_kept(&e.name.to_string_lossy()));
            let here = set(place);
            out.extend(subfolders.map(|e| FileSet { whole: rule.only.is_empty(), ..here.inside(&e.name) }));
            out.push(FileSet { deep: false, ..here });
        } else {
            out.push(set(place));
        }
    }
    out
}

/// `HKCU/Software/X/*/Y`: the keys with a `Y` in every key below `X`. All others are what they say.
fn keys(raw: &str) -> Vec<String> {
    let Some((above, below)) = raw.split_once("/*/") else { return vec![raw.to_owned()] };
    let names = super::ask::subkeys(&above.replace('/', "\\"));
    names.into_iter().map(|name| format!("{above}/{name}/{below}")).collect()
}

/// `HKCU/Software/X` is a key with everything below it, `HKCU/Software/X:Name` one value. Only what is there.
fn change(raw: &str) -> Option<Change> {
    let (key, name) = raw.split_once(':').map_or((raw, None), |(key, name)| (key, Some(name)));
    super::winapp2::change(&super::ask::Registry::default(), &key.replace('/', "\\"), name)
}

/// The command of a tool, when the tool is there. Without it, or as administrator, the files go instead: with
/// administrator rights nothing from the search path of the user may run.
fn command(cx: &Context, rule: &Rule, sets: &[FileSet]) -> Option<Fixed> {
    let (name, args) = rule.command.split_first()?;
    if context::is_elevated() {
        return None;
    }
    let path = cx.var("PATH")?;
    // Scripts (`npm.cmd`) would need a shell. For those the files go. What else a tool has there, `keep` names.
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.clone() };
    let program = std::env::split_paths(&path).filter(|dir| dir.is_absolute()).map(|dir| dir.join(&file));
    let program = program.into_iter().find(|program| program.is_file())?;
    let frees = sets.iter().map(|set| set.folder.clone()).collect();
    Some(Fixed { program, args: args.to_vec(), frees, ..Fixed::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::write_fixture;
    use std::collections::HashSet;
    use std::path::Path;

    #[test]
    fn no_rule_is_missing_and_every_one_is_sound() {
        let texts = FILES.iter().map(|text| text.matches("[[rule]]").count()).sum::<usize>();
        assert_eq!(rules().len(), texts, "a file does not parse");
        assert!(texts > 160, "{texts}");
        let ids: HashSet<_> = rules().iter().map(|rule| &rule.id).collect();
        assert_eq!(ids.len(), texts, "an ID twice");
        for rule in rules() {
            let id = &rule.id;
            assert!(area(&rule.area).is_some() && risk(&rule.risk).is_some(), "{id}");
            assert!(pair(&rule.what).is_some() && pair(&rule.after).is_some() && !rule.source.is_empty(), "{id}");
            let files = !(rule.windows.is_empty() && rule.linux.is_empty() && rule.env.is_empty());
            assert!(files != (!rule.registry.is_empty()), "{id}: files or registry, one of them");
            assert!(rule.command.is_empty() || files, "{id}: a command needs places to measure");
            assert!(rule.registry.is_empty() || rule.area == "traces", "{id}: only traces go from the registry");
        }
    }

    /// Where a place of a rule lies in the made up profile, with one file in it that the rule takes.
    fn furnish(root: &Path, rule: &Rule, raw: &str) -> Vec<(String, String)> {
        let (name, rest) = if let Some(rest) = raw.strip_prefix('~') {
            ("HOME", rest)
        } else {
            let raw = raw.trim_start_matches(['$', '%']);
            raw.find(['%', '/']).map_or((raw, ""), |at| (&raw[..at], &raw[at + 1..]))
        };
        let base = root.join(name.to_uppercase().replace(['(', ')'], ""));
        let mut folder = base.clone();
        folder.extend(rest.split('/').filter(|part| !part.is_empty()).map(|part| part.replace('*', "x")));
        std::fs::create_dir_all(&folder).unwrap();
        let file = rule.only.first().map_or("x.bin".to_owned(), |only| only.replace("[0-9]", "1").replace('*', "x"));
        write_fixture(&folder.join(file), "content");
        // Variables in rule paths are asked in capitals on Windows, those of tools as they are written.
        let name = if raw.starts_with('%') { name.to_uppercase() } else { name.to_owned() };
        vec![(name, base.to_string_lossy().into_owned())]
    }

    #[test]
    fn every_rule_of_this_system_finds_its_files_and_the_others_say_why_not() {
        let mut counts = (0, 0);
        for rule in rules() {
            let places = if cfg!(windows) { &rule.windows } else { &rule.linux };
            // Fixed places of Linux and the recycle bin cannot be moved into a test folder.
            let movable: Vec<_> =
                places.iter().filter(|p| !p.starts_with('/') && !p.starts_with("%RecycleBin%")).collect();
            if movable.is_empty() && rule.env.is_empty() {
                let why = draft(&Context::new(), rule).err();
                let here = !places.is_empty() || (cfg!(windows) && !rule.registry.is_empty());
                assert_eq!(why == Some(Why::OtherSystem), !here, "{}", rule.id);
                counts.1 += 1;
                continue;
            }
            for (raw, env) in movable.iter().map(|p| (*p, false)).chain(rule.env.iter().map(|e| (e, true))) {
                let dir = tempfile::tempdir().unwrap();
                let mut vars = furnish(dir.path(), rule, raw);
                // Nothing real may be found, and no tool.
                let others = rule.env.iter().map(|e| e.split('/').next().unwrap_or(e).to_owned());
                let others =
                    others.chain(["PATH", "HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP"].map(str::to_owned));
                let taken = vars[0].0.clone();
                vars.extend(others.filter(|name| *name != taken).map(|name| (name, String::new())));
                let vars: Vec<_> = vars.iter().map(|(name, value)| (&**name, &**value)).collect();
                let cx = Context::fake(&vars, &[]);
                let found = draft(&cx, rule).map(|draft| draft.findings(&cx));
                let count: Option<u64> = found.ok().map(|f| f.iter().map(|f| f.count).sum());
                // With administrator rights no variable leads anywhere, not even %TEMP% when it lies outside of the
                // profile, as on some runners of GitHub. Others have it in the profile, but with a short name.
                let real = std::fs::canonicalize(dir.path()).unwrap();
                let elsewhere = raw.starts_with("%TEMP%") && places::needs_admin(&real);
                let expected = (!(env && context::is_elevated()) && !elsewhere).then_some(1);
                assert_eq!(count, expected, "{}: {raw} (variable: {env})", rule.id);
            }
            counts.0 += 1;
        }
        assert_eq!(counts.0 + counts.1, rules().len());
        assert!(counts.0 > 40, "{counts:?}");
    }

    fn rule(text: &str) -> Rule {
        let head = "id='x'\ntitle='X'\narea='developer'\nrisk='safe'\nwhat=['a','b']\nafter=['a','b']\nsource='x'\n";
        toml::from_str(&format!("{head}{text}")).unwrap()
    }

    /// A place of a rule in the made up profile of [`home`].
    fn at(rest: &str) -> String {
        format!("windows=['%APPDATA%/{rest}']\nlinux=['~/{rest}']")
    }

    fn home(dir: &Path, more: &[(&str, &str)]) -> Context {
        let path = dir.to_str().unwrap();
        Context::fake(&[&[("APPDATA", path), ("HOME", path), ("PATH", "")], more].concat(), &[])
    }

    fn make(dir: &Path, files: &[&str]) {
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            write_fixture(&path, "content");
        }
    }

    #[test]
    fn kept_folders_and_files_stay_and_a_pattern_also_counts_for_single_files() {
        let dir = tempfile::tempdir().unwrap();
        make(dir.path(), &["cache/virtualenvs/one/a.bin", "cache/http/b.bin", "cache/tool.conf", "cache/c.log"]);
        let cx = home(dir.path(), &[]);
        let found = |place: &str, rest: &str| draft(&cx, &rule(&format!("{}\n{rest}", at(place))));
        let count =
            |place: &str, rest: &str| found(place, rest).unwrap().findings(&cx).iter().map(|f| f.count).sum::<u64>();
        assert_eq!(count("cache", ""), 4);
        assert_eq!(count("cache", "keep=['virtualenvs', '*.conf']"), 2);
        assert_eq!(count("cache/*", ""), 4, "files and folders in it");
        assert_eq!(count("cache/*", "keep=['virtualenvs']"), 3);
        assert_eq!(count("cache/*", "only=['*.log']"), 1, "not the other files");
        assert_eq!(count("cache/c*", "only=['*.log']"), 1);
        assert_eq!(found("cache/t*", "only=['*.log']").err(), Some(Why::NotHere));
        assert_eq!(draft(&cx, &rule("env=['OTHER']")).err(), Some(Why::NotHere));
    }

    /// Tools installed with `pnpm add -g` lie in `links`, and `projects` says who else uses what is in there.
    #[test]
    fn without_its_command_pnpm_keeps_the_tools_it_installed() {
        let dir = tempfile::tempdir().unwrap();
        let files = ["store/v11/files/ab/x", "store/v11/index.db", "store/v11/links/@/tool/cli.js", "bin/pnpm.cmd"];
        make(&dir.path().join("pnpm"), &files);
        make(&dir.path().join("pnpm"), &["store/v11/projects/one", "store/v10/links/later.js"]);
        let root = dir.path().to_str().unwrap();
        let bin = dir.path().join("pnpm").join("bin");
        let vars =
            [("LOCALAPPDATA", root), ("XDG_DATA_HOME", root), ("PNPM_HOME", ""), ("PATH", bin.to_str().unwrap())];
        let cx = home(dir.path(), &vars);
        let found = draft(&cx, rules().iter().find(|rule| rule.id == "pnpm-store").unwrap()).unwrap().findings(&cx);
        assert_eq!((found.len(), found[0].count), (1, 2));
        let journal = crate::journal::Journal::at(dir.path().join("history"), false);
        crate::sweep::sweep(&found, &journal, &crate::Progress::new());
        let is_there = |file: &str| dir.path().join("pnpm/store").join(file).exists();
        assert!(!is_there("v11/files/ab/x") && !is_there("v11/index.db"));
        assert!(is_there("v11/links/@/tool/cli.js") && is_there("v11/projects/one") && is_there("v10/links/later.js"));
    }

    /// Classic Outlook opens attachments from there and leaves what somebody saves in them. It is the only copy.
    #[cfg(windows)]
    #[test]
    fn attachments_that_were_opened_in_outlook_stay() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("Microsoft/Windows/INetCache");
        make(&cache, &["IE/AB12/page.htm", "Low/IE/CD34/page.htm", "Content.Outlook/EF56/letter.docx"]);
        make(&cache, &["Content.Word/~WRS1.tmp", "Content.MSO/1.png", "Virtualized/C/own.txt", "Low/own.txt"]);
        let cx = home(dir.path(), &[("LOCALAPPDATA", dir.path().to_str().unwrap())]);
        let found = draft(&cx, rules().iter().find(|rule| rule.id == "inetcache-ie").unwrap()).unwrap().findings(&cx);
        let journal = crate::journal::Journal::at(dir.path().join("history"), false);
        crate::sweep::sweep(&found, &journal, &crate::Progress::new());
        let is_there = |file: &str| cache.join(file).exists();
        assert!(!is_there("IE/AB12/page.htm") && !is_there("Low/IE/CD34/page.htm"));
        assert!(is_there("Content.Outlook/EF56/letter.docx") && is_there("Content.Word/~WRS1.tmp"));
        assert!(is_there("Content.MSO/1.png") && is_there("Virtualized/C/own.txt") && is_there("Low/own.txt"));
    }

    /// Whoever wrote winapp2 has met files that must stay. Where a rule of ours takes the same folder, it spares them too.
    #[test]
    fn what_winapp2_spares_we_spare_as_well() {
        let plain = |path: &str| path.replace('\\', "/").trim_matches('/').to_lowercase();
        let same = |path: &str| plain(path).replace("%userprofile%/appdata/local/", "%localappdata%/");
        let mut met = 0;
        for line in super::super::winapp2::INI.lines().filter(|line| line.starts_with("ExcludeKey")) {
            let mut fields = line.split_once('=').unwrap().1.split('|');
            let (kind, folder, names) = (fields.next().unwrap(), fields.next().unwrap(), fields.next().unwrap_or("*"));
            if kind == "REG" {
                continue;
            }
            let folder = same(folder);
            for (rule, place) in rules().iter().flat_map(|rule| rule.windows.iter().map(move |place| (rule, place))) {
                // The same number of folders at the start, each fitting its pattern
                let (place, way): (Vec<_>, Vec<_>) =
                    (same(place).split('/').map(str::to_owned).collect(), folder.split('/').collect());
                let is_in = place.len() <= way.len() && place.iter().zip(&way).all(|(a, b)| wildcard(a, b));
                let below = way.get(place.len()..).unwrap_or_default();
                if !is_in || (!rule.only.is_empty() && !below.is_empty()) {
                    continue;
                }
                for name in names.split(';') {
                    let example = name.replace('*', "x");
                    let takes = rule.only.is_empty() || rule.only.iter().any(|only| wildcard(only, &example));
                    let keeps = rule.keep.iter().any(|keep| {
                        wildcard(keep, &example) || below.first().is_some_and(|folder| wildcard(keep, folder))
                    });
                    assert!(!takes || keeps, "{} takes {folder}/{name}", rule.id);
                    met += 1;
                }
            }
        }
        assert!(met > 0, "at least the pinned folders of Explorer");
    }

    /// The folders pinned in Explorer lie among the jump lists. What programs have pinned goes, so nobody may get rid of
    /// it without a question.
    #[test]
    fn what_somebody_pinned_stays_in_explorer_and_is_asked_about_elsewhere() {
        let rule = rules().iter().find(|rule| rule.id == "trace-jump-lists").unwrap();
        assert!(rule.keep.iter().any(|name| name == "f01b4d95cf55d32a.automaticDestinations-ms"));
        assert_eq!(risk(&rule.risk), Some(crate::Risk::Costs));
    }

    /// What CCleaner clears from the start, and `sweep` lets each of them go.
    #[test]
    fn the_traces_of_windows_are_complete_and_may_go() {
        let all: Vec<&String> = rules().iter().flat_map(|rule| &rule.registry).collect();
        let explorer = "HKCU/Software/Microsoft/Windows/CurrentVersion/Explorer";
        for name in ["RecentDocs", "RunMRU", "TypedPaths", "Map Network Drive MRU", "UserAssist/*/Count"] {
            assert!(all.contains(&&format!("{explorer}/{name}")), "{name}");
        }
        for key in all {
            let change = Change::RegKey { key: key.replace('*', "{x}").replace('/', "\\") };
            assert!(crate::sweep::registry::allowed(&change).is_ok(), "{key}");
        }
        let found = keys("HKCU/Software/Microsoft/Windows/*/Explorer");
        let expected = "HKCU/Software/Microsoft/Windows/CurrentVersion/Explorer".to_owned();
        assert_eq!(found.contains(&expected), cfg!(windows), "{found:?}");
        assert_eq!(keys("HKCU/Software/X"), ["HKCU/Software/X"]);
    }

    #[test]
    fn a_kept_folder_that_comes_after_the_search_stays() {
        let dir = tempfile::tempdir().unwrap();
        make(dir.path(), &["cache/http/b.bin"]);
        let rule = rule(&format!("{}\nkeep=['virtualenvs']", at("cache")));
        let cx = home(dir.path(), &[]);
        let found = draft(&cx, &rule).unwrap().findings(&cx);
        make(dir.path(), &["cache/virtualenvs/one/own.py"]);
        let journal = crate::journal::Journal::at(dir.path().join("history"), false);
        let report = crate::sweep::sweep(&found, &journal, &crate::Progress::new());
        assert!(report.open.is_empty() && report.done[0].count == 1, "{:?}", report.done);
        assert!(!dir.path().join("cache").join("http").join("b.bin").exists());
        assert!(dir.path().join("cache").join("virtualenvs").join("one").join("own.py").exists());
    }

    #[test]
    fn a_variable_is_one_folder_and_never_one_for_administrators() {
        let dir = tempfile::tempdir().unwrap();
        let odd = if cfg!(windows) { "work;old" } else { "work:old" };
        make(dir.path(), &["work/thesis.docx", &format!("{odd}/ccache/a.bin")]);
        let value = dir.path().join(odd).join("ccache");
        let both = std::env::join_paths([dir.path().join("work"), dir.path().join("none")]).unwrap();
        let folders = |name: &str, value: &str| {
            let cx = home(dir.path(), &[(name, value)]);
            draft(&cx, &rule(&format!("env=['{name}']")))
                .map(|draft| draft.sets.into_iter().map(|s| s.folder).collect())
        };
        let ours = |folder: PathBuf| if context::is_elevated() { Err(Why::NotHere) } else { Ok(vec![folder]) };
        assert_eq!(folders("TOOL_CACHE", value.to_str().unwrap()), ours(value.clone()));
        assert_eq!(folders("NLTK_DATA", both.to_str().unwrap()), ours(dir.path().join("work")), "this one is a list");

        // Not /usr/share: on the runners of GitHub everybody may write there.
        let system = if cfg!(windows) { r"C:\Program Files\Common Files" } else { "/etc" };
        assert!(Path::new(system).is_dir() && places::needs_admin(Path::new(system)));
        assert_eq!(folders("TOOL_CACHE", system), Err(Why::NotHere));
        let cx = home(dir.path(), &[("TEMP", system), ("LOCALAPPDATA", dir.path().to_str().unwrap())]);
        assert!(draft(&cx, &rule("windows=['%TEMP%']")).is_err(), "neither by a changed %TEMP%");
    }

    #[test]
    fn a_tool_that_is_there_cleans_up_itself() {
        let dir = tempfile::tempdir().unwrap();
        make(dir.path(), &["cache/a.bin", "script.cmd", if cfg!(windows) { "tool.exe" } else { "tool" }]);
        let cx = home(dir.path(), &[("PATH", dir.path().to_str().unwrap())]);
        let draft = |name: &str| draft(&cx, &rule(&format!("{}\ncommand=['{name}', 'clean']", at("cache")))).unwrap();
        let command = draft("tool").command;
        assert_eq!(command.is_some(), !context::is_elevated(), "never as administrator");
        let cache = dir.path().join("cache");
        assert!(command.is_none_or(|c| c.program.is_absolute() && c.args == ["clean"] && c.frees == [cache]));
        assert!(draft("script").command.is_none(), "no shell");
        assert!(draft("missing").command.is_none());
        let found = draft("tool").findings(&cx);
        assert_eq!((found.len(), found[0].count, found[0].bytes), (1, 1, 7), "measured like the files");
    }
}
