//! Our own rules from `rules/own`, reviewed and built into the program. They delete for good.

use super::paths::{all, all_below};
use super::{Draft, add, area, pair, par_map, risk};
use crate::claims::without;
use crate::context::{self, Context};
use crate::finding::{Change, FileSet, Fixed, Way, wildcard};
use crate::text::Text;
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
    title: String,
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
    /// Files with these names stay everywhere, folders with these names stay at the top.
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
    let changes: Vec<Change> = registry.iter().filter_map(|key| change(key)).collect();
    let mut sets = Vec::new();
    for raw in &rule.env {
        let (name, rest) = raw.split_once('/').unwrap_or((raw, ""));
        let Some(value) = cx.var(name) else { continue };
        for base in std::env::split_paths(&value) {
            for set in take(cx, rule, |rest| all_below(cx, &base, rest), rest) {
                add(&mut sets, set);
            }
        }
    }
    // A tool that was told another place does not use the usual one, and its command would not clean it either.
    if sets.is_empty() || rule.command.is_empty() {
        for raw in places {
            for set in take(cx, rule, |raw| all(cx, raw), raw) {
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
        title: Text::same(&rule.title),
        what: pair(&rule.what).ok_or(Why::Broken)?,
        after: pair(&rule.after).ok_or(Why::Broken)?,
        source: Some(rule.source.clone()),
        reviewed: true,
        fresh: false,
        admin: rule.admin,
        busy: rule.busy.clone(),
        sets,
        command: command(cx, rule),
        changes,
    })
}

/// The sets for one place of a rule: a folder with everything in it, a file, or `…/*` for what lies in a folder.
fn take(cx: &Context, rule: &Rule, find: impl Fn(&str) -> Vec<PathBuf>, raw: &str) -> Vec<FileSet> {
    let set = |folder: PathBuf| FileSet {
        only: rule.only.clone(),
        keep: rule.keep.clone(),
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
            let subfolders = subfolders.iter().filter(|e| e.is_dir);
            out.extend(subfolders.map(|e| FileSet { whole: rule.only.is_empty(), ..set(place.join(&e.name)) }));
            out.push(FileSet { deep: false, ..set(place) });
        } else {
            out.push(set(place));
        }
    }
    if rule.keep.is_empty() {
        return out;
    }
    // Folders to keep are cut out, names in `keep` of a set are only files.
    let mut left = Vec::new();
    for set in out {
        let listing = cx.listing(&set.folder);
        let kept =
            listing.iter().filter(|e| e.is_dir && rule.keep.iter().any(|k| wildcard(k, &e.name.to_string_lossy())));
        let mut parts = vec![set.clone()];
        for folder in kept {
            let gone = FileSet::all(set.folder.join(&folder.name), Way::Bin);
            parts = parts.iter().flat_map(|part| without(cx, part, &gone)).collect();
        }
        left.extend(parts);
    }
    left
}

/// `HKCU/Software/X` is a key with everything below it, `HKCU/Software/X:Name` one value. Only what is there.
fn change(raw: &str) -> Option<Change> {
    let (key, name) = raw.split_once(':').map_or((raw, None), |(key, name)| (key, Some(name)));
    super::winapp2::change(&super::ask::Registry::default(), &key.replace('/', "\\"), name)
}

/// The command of a tool, when the tool is there. Without it, or as administrator, the files go instead: with
/// administrator rights nothing from the search path of the user may run.
fn command(cx: &Context, rule: &Rule) -> Option<Fixed> {
    let (name, args) = rule.command.split_first()?;
    if context::is_elevated() {
        return None;
    }
    let path = cx.var("PATH")?;
    // Scripts (`npm.cmd`) would need a shell. For those the files go, the tools keep nothing else in these places.
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.clone() };
    let program = std::env::split_paths(&path).filter(|dir| dir.is_absolute()).map(|dir| dir.join(&file));
    let program = program.into_iter().find(|program| program.is_file())?;
    Some(Fixed { program, args: args.to_vec(), interactive: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::write_old_fixture;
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
        write_old_fixture(&folder.join(file), "content");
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
                let found = draft(&Context::fake(&vars, &[]), rule).map(|draft| draft.findings());
                let count: Option<u64> = found.ok().map(|f| f.iter().map(|f| f.count).sum());
                assert_eq!(count, Some(1), "{}: {raw} (variable: {env})", rule.id);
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

    #[test]
    fn kept_folders_and_files_stay_and_a_pattern_also_counts_for_single_files() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["cache/virtualenvs/one", "cache/http"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        for file in ["cache/virtualenvs/one/a.bin", "cache/http/b.bin", "cache/tool.conf", "cache/c.log"] {
            write_old_fixture(&dir.path().join(file), "content");
        }
        let cx = Context::fake(&[("TOOL_CACHE", dir.path().join("cache").to_str().unwrap()), ("PATH", "")], &[]);
        let count = |text: &str| draft(&cx, &rule(text)).unwrap().findings().iter().map(|f| f.count).sum::<u64>();
        assert_eq!(count("env=['TOOL_CACHE']"), 4);
        assert_eq!(count("env=['TOOL_CACHE']\nkeep=['virtualenvs', '*.conf']"), 2);
        assert_eq!(count("env=['TOOL_CACHE/*']"), 4, "files and folders in it");
        assert_eq!(count("env=['TOOL_CACHE/*']\nonly=['*.log']"), 1, "not the other files");
        assert_eq!(count("env=['TOOL_CACHE/c*']\nonly=['*.log']"), 1);
        assert_eq!(draft(&cx, &rule("env=['TOOL_CACHE/t*']\nonly=['*.log']")).err(), Some(Why::NotHere));
        assert_eq!(draft(&cx, &rule("env=['OTHER']")).err(), Some(Why::NotHere));
    }

    #[test]
    fn a_tool_that_is_there_cleans_up_itself() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("cache")).unwrap();
        write_old_fixture(&dir.path().join("cache").join("a.bin"), "content");
        write_old_fixture(&dir.path().join(if cfg!(windows) { "tool.exe" } else { "tool" }), "");
        write_old_fixture(&dir.path().join("script.cmd"), "");
        let (path, cache) = (dir.path().to_str().unwrap(), dir.path().join("cache"));
        let cx = Context::fake(&[("PATH", path), ("TOOL_CACHE", cache.to_str().unwrap())], &[]);
        let draft =
            |name: &str| draft(&cx, &rule(&format!("env=['TOOL_CACHE']\ncommand=['{name}', 'clean']"))).unwrap();
        let command = draft("tool").command;
        assert_eq!(command.is_some(), !context::is_elevated(), "never as administrator");
        assert!(command.is_none_or(|c| c.program.is_absolute() && c.args == ["clean"]));
        assert!(draft("script").command.is_none(), "no shell");
        assert!(draft("missing").command.is_none());
        let found = draft("tool").findings();
        assert_eq!((found.len(), found[0].count, found[0].bytes), (1, 1, 7), "measured like the files");
    }
}
