//! Worktrees of Git. Never with `git worktree remove`: on Windows that follows links, and it deletes files nobody has told
//! the user about.

use super::{Outcome, files};
use crate::dev::worktrees::{Checked, still};
use crate::finding::{FileSet, Worktree};
use crate::progress::Progress;
use crate::text::t;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// Each one whole or not at all. One that has to stay does not stop the others.
pub(super) fn clean(list: &[Worktree], progress: &Progress) -> Outcome {
    let mut all = Outcome::default();
    for one in list {
        if progress.cancelled() {
            all.open = Some(t("Abgebrochen, nichts mehr angefasst", "Cancelled, nothing more touched"));
            break;
        }
        add(&mut all, remove(one, progress));
    }
    all
}

fn remove(one: &Worktree, progress: &Progress) -> Outcome {
    still(one, progress).map_or_else(Outcome::stuck, |checked| carry_out(&checked, progress))
}

fn carry_out(checked: &Checked, progress: &Progress) -> Outcome {
    #[cfg(unix)]
    checked.sources.last().into_iter().for_each(super::unlock::folders);
    let mut all = Outcome::default();
    for sets in &checked.steps {
        add(&mut all, files::clean_proven(sets, &checked.linked, false, progress));
        if all.open.is_some() || progress.cancelled() {
            all.open.get_or_insert_with(|| t("Abgebrochen", "Cancelled"));
            return all;
        }
    }
    // Files that are newer than the check stay without a word.
    if !checked.is_unchanged() {
        all.open = Some(t(
            "Während des Löschens kam etwas dazu oder wurde geöffnet, die eingecheckten Dateien bleiben deshalb",
            "Something was added or opened while deleting, so the files of the repository stay",
        ));
        return all;
    }
    // Half of what Git has would look like work without a commit, so from here on nobody can cancel. Only when nothing but
    // `.git` is left that goes too: without it nobody knows what the rest is.
    let mut to_the_end = |set: &FileSet| {
        add(&mut all, files::clean_proven(std::slice::from_ref(set), &checked.linked, true, progress));
        all.open.is_none()
    };
    let is_gone = checked.sources.iter().all(|set| to_the_end(set) && holds_only(&set.folder, &set.keep))
        && holds_only(checked.folder(), &[])
        && to_the_end(&checked.entry)
        && holds_only(&checked.entry.folder, &[]);
    if !is_gone {
        all.open.get_or_insert_with(left);
    }
    all
}

/// Also when the folder itself is gone
fn holds_only(folder: &Path, names: &[String]) -> bool {
    match fs::read_dir(folder) {
        Ok(inside) => inside.flatten().all(|entry| names.iter().any(|name| entry.file_name() == name.as_str())),
        Err(e) => e.kind() == ErrorKind::NotFound,
    }
}

fn add(all: &mut Outcome, more: Outcome) {
    all.bytes += more.bytes;
    all.in_bin += more.in_bin;
    all.count += more.count;
    all.open = more.open.or(all.open.take());
}

fn left() -> crate::text::Text {
    t(
        "Ein Teil des Ordners ist noch da, deshalb kennt Git den Worktree weiterhin",
        "A part of the folder is still there, so Git still knows the worktree",
    )
}

/// With real repositories, made by the installed Git. Everything looks a month old, see `files::now`.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;
    use crate::dev::worktrees::{Git, found_in};
    use crate::finding::{Finding, Plan, Report, Risk, WayBack};
    use crate::journal::{Journal, link_fixture};
    use crate::sweep::{rights, sweep};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::time::{Duration, UNIX_EPOCH};

    const DAY: i64 = 24 * 60 * 60;

    struct Bed {
        _dir: tempfile::TempDir,
        root: PathBuf,
        shop: PathBuf,
    }

    /// The program itself, with no settings but those in the repository.
    fn git_may_fail(at: &Path, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(Git::find(&Context::default()).expect("Git").program());
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("GIT_")) {
            command.env_remove(name);
        }
        for name in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"] {
            command.env(name, "test");
        }
        command.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").env("GIT_EDITOR", "true");
        command.args(["-c", "protocol.file.allow=always"]).args(args).current_dir(at).stdin(Stdio::null());
        let out = command.output().expect("Git starts");
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn git(at: &Path, args: &[&str]) -> String {
        let (worked, text) = git_may_fail(at, args);
        assert!(worked, "git {}", args[0]);
        text
    }

    fn plant(root: &Path, file: &str, text: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// What Cargo leaves behind
    fn build(root: &Path, bytes: usize) {
        plant(root, "target/CACHEDIR.TAG", "Signature: 8a477f597d28d172789f06886806bc55");
        plant(root, "target/debug/deps/libshop.rlib", &"x".repeat(bytes));
    }

    fn since(file: &Path, days: i64) {
        let time = UNIX_EPOCH + Duration::from_secs((files::now() - days * DAY) as u64);
        fs::OpenOptions::new().write(true).open(file).unwrap().set_modified(time).unwrap();
    }

    impl Bed {
        /// `shop` with one commit
        fn new() -> Self {
            Self::with(&[])
        }

        fn with(settings: &[(&str, &str)]) -> Self {
            let dir = rights::test_dir();
            let real = fs::canonicalize(dir.path()).unwrap();
            let root = PathBuf::from(real.to_str().unwrap().trim_start_matches(r"\\?\"));
            let shop = root.join("shop");
            fs::create_dir(&shop).unwrap();
            git(&shop, &["init", "-q", "-b", "main"]);
            settings.iter().for_each(|(name, value)| _ = git(&shop, &["config", name, value]));
            plant(&shop, ".gitignore", "target/\nown/\n*.pfx\n.env\nlink\n");
            plant(&shop, "Cargo.toml", "[package]\nname = \"shop\"\n");
            plant(&shop, "src/a.txt", "one\ntwo\n");
            git(&shop, &["add", "."]);
            git(&shop, &["commit", "-q", "-m", "first"]);
            Self { _dir: dir, root, shop }
        }

        /// A worktree with a branch of the same name
        fn tree(&self, name: &str) -> PathBuf {
            let folder = self.root.join(name);
            git(&self.shop, &["worktree", "add", "-q", "-b", name, folder.to_str().unwrap()]);
            folder
        }

        fn commit(&self, at: &Path, text: &str) {
            plant(at, "src/a.txt", text);
            git(at, &["commit", "-q", "-a", "-m", "more"]);
        }

        /// The last work on it was so many days ago.
        fn rest(&self, name: &str, days: i64) {
            let log = self.entry(name).join("logs/HEAD");
            let text = fs::read_to_string(&log).unwrap();
            let (before, last) = text.trim_end().rsplit_once('\n').unwrap_or(("", &text));
            let (who, what) = last.split_once('\t').unwrap_or((last, ""));
            let who = who.rsplitn(3, ' ').nth(2).unwrap();
            fs::write(&log, format!("{before}\n{who} {} +0100\t{what}\n", files::now() - days * DAY)).unwrap();
            since(&self.entry(name).join("HEAD"), days);
        }

        fn entry(&self, name: &str) -> PathBuf {
            self.shop.join(".git/worktrees").join(name)
        }

        /// What the search says. It hands over every folder with a `.git`.
        fn look(&self) -> Vec<Finding> {
            self.look_with(Git::find(&Context::default()).as_ref(), &[])
        }

        fn look_with(&self, git: Option<&Git>, offered: &[PathBuf]) -> Vec<Finding> {
            let all = fs::read_dir(&self.root).unwrap().map(|entry| entry.unwrap().path());
            let repositories: Vec<PathBuf> = all.filter(|folder| folder.join(".git").exists()).collect();
            found_in(git, &repositories, offered, &[])
        }

        fn offer(&self) -> Finding {
            let mut all = self.look();
            assert_eq!(all.len(), 1);
            let one = all.remove(0);
            assert!(matches!(one.plan, Plan::Worktrees(_)));
            one
        }

        /// It is seen and stays, and the user is told why.
        fn stays(&self, why: &str) {
            let all = self.look();
            assert_eq!(all.len(), 1);
            assert!(matches!(&all[0].plan, Plan::Command(list) if list.is_empty()));
            assert!(all[0].what.en.contains(why));
        }

        fn clean(&self, finding: &Finding) -> Report {
            self.clean_with(finding, &Progress::new())
        }

        fn clean_with(&self, finding: &Finding, progress: &Progress) -> Report {
            sweep(std::slice::from_ref(finding), &Journal::at(self.root.join("journal"), false), progress)
        }

        fn is_clean(&self, finding: &Finding) {
            let report = self.clean(finding);
            assert!(report.open.is_empty());
        }
    }

    /// Every file and folder below
    fn all_in(folder: &Path) -> Vec<PathBuf> {
        let mut all = Vec::new();
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                all.extend(all_in(&entry.path()));
            }
            all.push(entry.path());
        }
        all.sort();
        all
    }

    #[test]
    fn a_finished_worktree_goes_as_a_whole_and_its_branch_stays() {
        for settings in [&[][..], &[("core.autocrlf", "true")]] {
            let bed = Bed::with(settings);
            let tree = bed.tree("fix-7");
            bed.commit(&tree, "one\nthree\n");
            build(&tree, 2 << 20);
            let commit = git(&tree, &["rev-parse", "HEAD"]);
            let main = all_in(&bed.shop.join("src"));

            let one = bed.offer();
            assert_eq!((one.risk, one.ticked, one.title.en.as_str()), (Risk::Costs, false, "shop, Worktree fix-7"));
            assert_eq!((one.way_back(), one.admin), (WayBack::None, false));
            for part in ["branch “fix-7”", "not in the main branch yet", "for 30 days", "in build folders"] {
                assert!(one.what.en.contains(part), "{part}");
            }
            assert!(one.after.en.contains("The branch stays") && one.after.en.contains("git worktree add \""));

            bed.is_clean(&one);
            assert!(!tree.exists() && !bed.entry("fix-7").exists());
            assert_eq!(git(&bed.shop, &["rev-parse", "fix-7"]), commit);
            assert_eq!(
                (all_in(&bed.shop.join("src")), git(&bed.shop, &["status", "--porcelain"]).as_str()),
                (main, "")
            );
            assert!(bed.look().is_empty());
            // The command in the text works.
            git(&bed.shop, &["worktree", "add", "-q", tree.to_str().unwrap(), "fix-7"]);
            assert!(tree.join("src/a.txt").is_file());
        }
    }

    #[test]
    fn what_has_no_commit_stays() {
        type Change = fn(&Bed, &Path);
        let changes: [Change; 5] = [
            |_, tree| plant(tree, "src/a.txt", "changed"),
            |_, tree| {
                plant(tree, "src/a.txt", "staged");
                git(tree, &["add", "."]);
                plant(tree, "src/a.txt", "one\ntwo\n");
            },
            |_, tree| plant(tree, "new.txt", "unknown"),
            |_, tree| {
                fs::remove_file(tree.join("src/a.txt")).unwrap();
                git(tree, &["add", "."]);
            },
            |_, tree| plant(tree, "src/deep/new.txt", "unknown"),
        ];
        for change in changes {
            let bed = Bed::new();
            let tree = bed.tree("fix-7");
            let before = bed.offer();
            change(&bed, &tree);
            bed.stays("without a commit");
            let all = all_in(&bed.root);
            let report = bed.clean(&before);
            assert!(report.done.is_empty() && report.open.len() == 1);
            assert!(all.iter().all(|path| path.exists()));
        }
    }

    #[test]
    fn files_git_was_told_not_to_look_at_stay() {
        for flag in ["--assume-unchanged", "--skip-worktree"] {
            let bed = Bed::new();
            let tree = bed.tree("fix-7");
            git(&tree, &["update-index", flag, "src/a.txt"]);
            plant(&tree, "src/a.txt", "mine");
            bed.stays("told not to look at");
        }
    }

    #[test]
    fn own_ignored_files_are_named_and_keys_stay() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        plant(&tree, ".env", "A=1");
        plant(&tree, "own/deep/notes.txt", "mine");
        let one = bed.offer();
        assert_eq!((one.risk, one.ticked, one.way_back()), (Risk::Touchy, false, WayBack::Bin));
        assert!(one.what.en.contains("Only here are: .env, own/deep/notes.txt."));

        // Told about both, but not about a third
        let Plan::Worktrees(list) = &one.plan else { panic!() };
        let checked = still(&list[0], &Progress::new()).ok().unwrap();
        let bin: Vec<_> = checked.steps[0].iter().map(|set| (set.folder.clone(), set.only.clone())).collect();
        assert_eq!(bin, [(tree.clone(), vec![".env".to_owned()]), (tree.join("own"), vec![])]);
        plant(&tree, "own/later.txt", "mine");
        let report = bed.clean(&one);
        assert!(report.done.is_empty() && report.open[0].why.en.contains("has changed since"));
        assert!(tree.join(".env").exists() && tree.join("own/later.txt").exists() && tree.join("src/a.txt").exists());
        fs::remove_dir_all(tree.join("own")).unwrap();

        // The same in the main copy: nothing is lost, and nobody has to be told.
        plant(&bed.shop, ".env", "A=1");
        assert_eq!(bed.offer().risk, Risk::Costs);
        plant(&bed.shop, ".env", "A=2");
        assert_eq!(bed.offer().risk, Risk::Touchy);
        plant(&bed.shop, ".env", "A=1");

        plant(&tree, "server.pfx", "secret");
        bed.stays("“server.pfx” with keys or passwords is only here");
        plant(&bed.shop, "server.pfx", "secreT");
        bed.stays("server.pfx");
        plant(&bed.shop, "server.pfx", "secret");
        let one = bed.offer();
        assert_eq!(one.risk, Risk::Costs);
        bed.is_clean(&one);
        assert!(!tree.exists() && bed.shop.join("server.pfx").exists() && bed.shop.join(".env").exists());

        // A key among built files is one as well.
        let tree = bed.tree("fix-8");
        build(&tree, 5);
        bed.offer();
        plant(&tree, "target/other.pfx", "secret");
        bed.stays("target/other.pfx");
    }

    /// Nothing out of a build folder goes into the recycle bin, so nobody may say that it does.
    #[test]
    fn own_files_among_built_ones_are_never_promised_in_the_bin() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        build(&tree, 5);
        plant(&tree, "target/debug/notes.docx", "mine");
        let one = bed.offer();
        assert!(one.what.en.contains("target/debug/notes.docx") && one.after.en.contains("They are gone afterwards."));
        assert_eq!((one.risk, one.way_back()), (Risk::Touchy, WayBack::None));
        // Another file that does go there does not save this one.
        plant(&tree, ".env", "A=1");
        let one = bed.offer();
        assert!(one.after.en.contains("except links and what is in build folders"));
        assert_eq!(one.way_back(), WayBack::None);
        fs::remove_file(tree.join("target/debug/notes.docx")).unwrap();
        assert_eq!(bed.offer().way_back(), WayBack::Bin);
        fs::remove_file(tree.join(".env")).unwrap();
        plant(&tree, "target/debug/notes.docx", "mine");
        let report = bed.clean(&bed.offer());
        assert!(report.open.is_empty() && !tree.exists());
        assert!(report.done[0].bytes > 0 && report.done[0].in_bin == 0);
    }

    /// Nothing out of a build folder comes back, so a document is named wherever it lies in there.
    #[test]
    fn documents_anywhere_in_a_build_folder_are_named() {
        let bed = Bed::new();
        plant(&bed.shop, ".gitignore", "target/\nnode_modules/\n");
        plant(&bed.shop, "package-lock.json", "{}");
        plant(&bed.shop, "templates/letter.docx", "a template");
        git(&bed.shop, &["add", "."]);
        git(&bed.shop, &["commit", "-q", "-m", "node"]);
        let tree = bed.tree("fix-7");
        build(&tree, 5);
        for (file, text) in [
            // What Cargo, npm and packages leave behind
            ("target/doc/static.files/license.txt", "x"),
            ("target/doc/logo.svg", "x"),
            ("target/tmp/seen.txt", "x"),
            ("target/debug/build/zlib-1/out/zlib/LICENSE", "x"),
            ("target/debug/build/zlib-1/out/zlib/doc/algorithm.pdf", "x"),
            ("target/package/shop-1.0.0/Cargo.toml", "x"),
            ("target/package/shop-1.0.0/docs/manual.pdf", "x"),
            ("node_modules/.package-lock.json", "{}"),
            ("node_modules/@some/tables/package.json", "{}"),
            ("node_modules/@some/tables/test/sample.xlsx", "x"),
            // Copied by the build
            ("target/classes/letter.docx", "a template"),
            // Called like a licence, but none
            ("target/sub/License agreement.txt", "x"),
            ("target/sub/license-check.js", "x"),
        ] {
            plant(&tree, file, text);
        }
        let plain = bed.offer();
        assert_eq!(plain.risk, Risk::Costs, "{}", plain.what.en);

        for file in [
            "target/sub/thesis.docx",
            "target/sub/License agreement.docx",
            "target/sub/licensed.pdf",
            "target/sub/copying.pdf",
            "target/Budget.XLSX",
            "target/debug/deps/thesis.pdf",
            "target/classes/letter.docx",
            "node_modules/thesis.odt",
            "node_modules/mine/thesis.docx",
        ] {
            let before = fs::read(tree.join(file)).ok();
            plant(&tree, file, "mine");
            let one = bed.offer();
            assert!(one.what.en.contains(&format!("Only here are: {file}.")), "{file}");
            assert!(one.after.en.contains("They are gone afterwards."));
            assert_eq!((one.risk, one.way_back()), (Risk::Touchy, WayBack::None));
            // Whoever was not told about it keeps the whole worktree.
            let report = bed.clean(&plain);
            assert!(report.done.is_empty() && report.open[0].why.en.contains("has changed since"));
            assert!(tree.join(file).exists() && tree.join("target/debug/deps/libshop.rlib").exists());
            // The build folder of the main copy may go in the same run, so one in there is no copy.
            plant(&bed.shop, file, "mine");
            assert_eq!(bed.offer().risk, Risk::Touchy);
            fs::remove_file(bed.shop.join(file)).unwrap();
            match before {
                Some(before) => fs::write(tree.join(file), before).unwrap(),
                None => fs::remove_file(tree.join(file)).unwrap(),
            }
        }
        // One document is no reason to keep quiet about another one.
        let both = ["target/sub/License agreement.docx", "target/sub/thesis.docx"].map(|file| {
            plant(&tree, file, "mine");
            tree.join(file)
        });
        let names = "Only here are: target/sub/License agreement.docx, target/sub/thesis.docx.";
        let one = bed.offer();
        assert!(one.risk == Risk::Touchy && one.what.en.contains(names), "{}", one.what.en);
        both.iter().for_each(|file| fs::remove_file(file).unwrap());
        bed.is_clean(&bed.offer());
        assert!(!tree.exists());
    }

    /// Each set reads its whole folder, so a set for each file would take a minute for ten thousand of them.
    #[test]
    fn ignored_files_in_one_folder_are_one_set() {
        const MANY: usize = 300;
        let bed = Bed::new();
        plant(&bed.shop, ".gitignore", "target/\n*.o\n");
        plant(&bed.shop, "target/debug/deps/a.txt", "kept\n");
        git(&bed.shop, &["add", "."]);
        git(&bed.shop, &["add", "-f", "target/debug/deps/a.txt"]);
        git(&bed.shop, &["commit", "-q", "-m", "kept"]);
        let tree = bed.tree("fix-7");
        build(&tree, 5);
        for number in 0..MANY {
            plant(&tree, &format!("target/debug/deps/{number}.rlib"), "x");
            plant(&tree, &format!("src/Part {number}.o"), "x");
        }
        let checked = || {
            let Plan::Worktrees(list) = bed.offer().plan else { panic!() };
            still(&list[0], &Progress::new()).ok().unwrap()
        };
        let names = |sets: &[FileSet], folder: &str| {
            let mine: Vec<_> = sets.iter().filter(|set| set.folder == tree.join(folder)).collect();
            assert_eq!(mine.len(), 1);
            mine[0].only.len()
        };
        let one = checked();
        assert_eq!(one.steps[0].len(), 1);
        assert_eq!(one.steps[0][0].way, crate::finding::Way::Bin);
        assert_eq!(names(&one.steps[0], "src"), MANY);
        assert_eq!(names(&one.steps[1], "target/debug/deps"), MANY + 1);

        // The same in the main copy, so nothing goes into the bin of whoever runs the tests.
        (0..MANY).for_each(|number| plant(&bed.shop, &format!("src/Part {number}.o"), "x"));
        let one = checked();
        assert!(one.steps[0].is_empty());
        assert_eq!(names(&one.steps[2], "src"), MANY);
        for (step, folder, ending) in [(1, "target/debug/deps", "rlib"), (2, "src", "o")] {
            let gone = files::clean_proven(&one.steps[step], &one.linked, false, &Progress::new());
            assert!(gone.open.is_none() && gone.count >= MANY as u64);
            let left = all_in(&tree.join(folder));
            assert!(!left.is_empty() && left.iter().all(|path| path.extension().unwrap() != ending));
        }
        assert_eq!(git(&tree, &["status", "--porcelain"]), "");
        bed.is_clean(&bed.offer());
        assert!(!tree.exists());
    }

    /// On the runners of GitHub only: it fills the recycle bin there.
    #[test]
    fn system_own_files_of_a_worktree_go_into_the_bin() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        plant(&tree, ".env", "A=1");
        build(&tree, 5000);
        let report = bed.clean(&bed.offer());
        // Only the small file takes up room there.
        assert!(report.done.iter().all(|done| done.in_bin == 3 && done.bytes > 5000));
        // With administrator rights the bin is only for folders of administrators. Then nothing goes at all.
        assert_eq!(report.open.is_empty(), !tree.exists());
        assert_eq!(tree.join(".env").exists(), tree.join("src/a.txt").exists());
    }

    #[test]
    fn what_is_not_finished_stays() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        git(&bed.shop, &["worktree", "lock", tree.to_str().unwrap()]);
        bed.stays("locked with");
        let rest = |days| bed.rest("fix-7", days);
        rest(3);
        assert!(bed.look().is_empty(), "whoever works on it knows");
        rest(30);
        git(&bed.shop, &["worktree", "unlock", tree.to_str().unwrap()]);
        bed.commit(&tree, "mine\n");
        bed.offer();
        bed.commit(&bed.shop, "theirs\n");
        for (what, end) in [("merge", "--abort"), ("rebase", "--abort"), ("cherry-pick", "--abort")] {
            assert!(!git_may_fail(&tree, &[what, "main"]).0);
            bed.stays("is not finished yet");
            git(&tree, &[what, end]);
        }
        // Without a conflict nothing but the mark in the entry tells.
        git(&tree, &["merge", "-q", "--no-commit", "-s", "ours", "main"]);
        bed.stays("is not finished yet");
        git(&tree, &["merge", "--abort"]);
        git(&tree, &["bisect", "start"]);
        bed.stays("is not finished yet");
        git(&tree, &["bisect", "reset"]);
        bed.offer();
    }

    #[test]
    fn commits_that_are_nowhere_else_stay() {
        let bed = Bed::new();
        let tree = bed.root.join("look");
        git(&bed.shop, &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()]);
        let one = bed.offer();
        assert!(one.what.en.contains("without a branch of its own") && one.after.en.contains("--detach"));
        bed.commit(&tree, "only here\n");
        bed.stays("commits that are in no branch");
        let report = bed.clean(&one);
        assert!(report.done.is_empty() && tree.join("src/a.txt").exists());
        git(&tree, &["tag", "keep"]);
        bed.offer();
        git(&tree, &["update-ref", "refs/worktree/mine", "HEAD"]);
        bed.stays("references of its own");
        git(&tree, &["update-ref", "-d", "refs/worktree/mine"]);
        bed.is_clean(&bed.offer());
        assert!(!tree.exists());
    }

    #[test]
    fn finished_work_needs_less_rest() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        bed.commit(&tree, "mine\n");
        let rest = |days| bed.rest("fix-7", days);
        rest(5);
        assert!(bed.look().is_empty(), "five days are too few");
        git(&bed.shop, &["merge", "-q", "--ff-only", "fix-7"]);
        assert!(bed.offer().what.en.contains("All of it is in the main branch already. Nobody has worked on it for 5"));
        git(&bed.shop, &["reset", "-q", "--hard", "HEAD~1"]);
        assert!(bed.look().is_empty());
        // After a squash merge the branch on the server is gone.
        for (name, value) in [
            ("remote.origin.url", "nowhere"),
            ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
            ("branch.fix-7.remote", "origin"),
            ("branch.fix-7.merge", "refs/heads/fix-7"),
        ] {
            git(&bed.shop, &["config", name, value]);
        }
        assert!(bed.offer().what.en.contains("The branch on the server is gone"));
        git(&bed.shop, &["update-ref", "refs/remotes/origin/fix-7", "fix-7"]);
        assert!(bed.look().is_empty());
        rest(0);
        git(&bed.shop, &["update-ref", "-d", "refs/remotes/origin/fix-7"]);
        assert!(bed.look().is_empty(), "today is always too early");
        // Somebody saved a file without changing it.
        rest(20);
        bed.offer();
        since(&tree.join("src/a.txt"), 0);
        assert!(bed.look().is_empty());
    }

    #[test]
    fn a_worktree_with_submodules_stays() {
        let bed = Bed::new();
        let other = bed.root.join("other");
        git(&bed.root, &["clone", "-q", bed.shop.to_str().unwrap(), "other"]);
        let tree = bed.tree("fix-7");
        git(&tree, &["submodule", "--quiet", "add", other.to_str().unwrap(), "part"]);
        git(&tree, &["commit", "-q", "-m", "part"]);
        bed.stays("with submodules");
    }

    #[test]
    fn another_repository_in_it_stays() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        fs::create_dir_all(tree.join("own/other")).unwrap();
        git(&tree.join("own/other"), &["init", "-q"]);
        bed.stays("another repository");
    }

    #[test]
    fn nothing_goes_while_somebody_works_in_it() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        let one = bed.offer();
        let mut command = if cfg!(windows) {
            let mut ping = Command::new(r"C:\Windows\System32\ping.exe");
            ping.args(["-n", "60", "127.0.0.1"]);
            ping
        } else {
            let mut sleep = Command::new("/bin/sleep");
            sleep.arg("60");
            sleep
        };
        let mut child = command.current_dir(tree.join("src")).stdout(Stdio::null()).spawn().unwrap();
        // Once it runs, it has the folder.
        std::thread::sleep(Duration::from_millis(300));
        let all = all_in(&tree);
        let (seen, report) = (bed.look().len(), bed.clean(&one));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((seen, report.done.len(), all_in(&tree)), (0, 0, all));
        assert!(report.open[0].why.en.contains("is working in it"));
        bed.is_clean(&one);
    }

    #[test]
    fn links_go_and_what_they_lead_to_stays() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        let outside = bed.root.join("outside");
        plant(&outside, "precious.txt", "x");
        link_fixture(&tree.join("link"), &outside);
        let one = bed.offer();
        assert!(one.risk == Risk::Touchy && one.what.en.contains("Only here are: link → "));
        fs::remove_file(tree.join("link")).or_else(|_| fs::remove_dir(tree.join("link"))).unwrap();
        link_fixture(&tree.join("link"), &tree.join("src"));
        assert_eq!(bed.offer().risk, Risk::Costs, "it only leads to another place in the same worktree");
        fs::remove_file(tree.join("link")).or_else(|_| fs::remove_dir(tree.join("link"))).unwrap();
        link_fixture(&tree.join("link"), &outside);
        // The main copy has the same one.
        link_fixture(&bed.shop.join("link"), &outside);
        let one = bed.offer();
        assert_eq!(one.risk, Risk::Costs);
        bed.is_clean(&one);
        assert!(!tree.exists() && outside.join("precious.txt").exists() && bed.shop.join("link/precious.txt").exists());
    }

    #[test]
    fn an_entry_and_a_folder_that_do_not_name_each_other_stay() {
        let bed = Bed::new();
        let (one, two) = (bed.tree("one"), bed.tree("two"));
        let first = bed.look().into_iter().find(|finding| finding.title.en.ends_with("one")).unwrap();
        fs::copy(two.join(".git"), one.join(".git")).unwrap();
        let left: Vec<_> = bed.look().into_iter().map(|finding| finding.title.en).collect();
        assert_eq!(left, ["shop, Worktree two"]);
        assert!(bed.clean(&first).done.is_empty() && one.join("src/a.txt").exists() && bed.entry("one").exists());
        // The main copy never is one, whatever an entry says.
        fs::write(bed.entry("one").join("gitdir"), format!("{}\n", bed.shop.join(".git").display())).unwrap();
        assert_eq!(bed.look().len(), 1);
    }

    #[test]
    fn a_repository_without_a_working_copy_is_never_offered_itself() {
        let bed = Bed::new();
        let bare = bed.root.join("store.git");
        git(&bed.root, &["clone", "-q", "--bare", bed.shop.to_str().unwrap(), "store.git"]);
        let tree = bed.root.join("fix-7");
        git(&bare, &["worktree", "add", "-q", "-b", "fix-7", tree.to_str().unwrap()]);
        let one = bed.offer();
        assert_eq!(one.title.en, "store, Worktree fix-7");
        bed.is_clean(&one);
        assert!(!tree.exists() && !bare.join("worktrees/fix-7").exists());
        assert!(!git(&bare, &["rev-parse", "fix-7"]).is_empty());
    }

    #[test]
    fn an_entry_without_a_folder_goes_and_frees_the_branch() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        fs::remove_dir_all(&tree).unwrap();
        let one = bed.offer();
        assert_eq!((one.risk, one.ticked, one.bytes, one.count), (Risk::Safe, true, 0, 1));
        assert!(!git_may_fail(&bed.shop, &["checkout", "-q", "fix-7"]).0);

        // Too young to be ticked, and offered all the same
        since(&bed.entry("fix-7").join("HEAD"), 3);
        assert!(!bed.offer().ticked);
        since(&bed.entry("fix-7").join("HEAD"), 30);

        // Without Git the branch must be in plain sight, and what was staged stays a question.
        let mut all = bed.look_with(None, &[]);
        assert!(all.len() == 1 && !all[0].ticked && all[0].what.en.contains("not installed"));
        git(&bed.shop, &["pack-refs", "--all"]);
        all = bed.look_with(None, &[]);
        assert_eq!(all.len(), 1);

        git(&bed.shop, &["worktree", "lock", tree.to_str().unwrap()]);
        bed.stays("locked");
        assert_eq!(bed.clean(&one).done.len(), 0);
        git(&bed.shop, &["worktree", "unlock", tree.to_str().unwrap()]);
        bed.is_clean(&one);
        assert!(!bed.entry("fix-7").exists());
        git(&bed.shop, &["checkout", "-q", "fix-7"]);
    }

    #[test]
    fn an_entry_that_still_holds_something_stays() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        plant(&tree, "src/a.txt", "staged");
        git(&tree, &["add", "."]);
        fs::remove_dir_all(&tree).unwrap();
        bed.stays("staged changes without a commit");
        git(&bed.shop, &["worktree", "prune", "--expire=now"]);

        let tree = bed.tree("fix-8");
        git(&tree, &["checkout", "-q", "--detach"]);
        bed.commit(&tree, "only here\n");
        fs::remove_dir_all(&tree).unwrap();
        bed.stays("commits that are in no branch");
        assert!(bed.look_with(None, &[]).is_empty(), "without Git only branches count");
        git(&bed.shop, &["worktree", "prune", "--expire=now"]);

        // Moved by hand: the folder still names the entry.
        let tree = bed.tree("fix-9");
        fs::rename(&tree, bed.root.join("moved")).unwrap();
        assert!(bed.look().is_empty());
    }

    #[test]
    fn a_folder_that_came_back_keeps_its_entry() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        fs::remove_dir_all(&tree).unwrap();
        let one = bed.offer();
        plant(&tree, "mine.txt", "x");
        assert_eq!(bed.clean(&one).done.len(), 0);
        assert!(tree.join("mine.txt").exists() && bed.entry("fix-7").exists());
    }

    #[test]
    fn without_git_no_folder_is_offered() {
        let bed = Bed::new();
        bed.tree("fix-7");
        // With administrator rights Git is not asked either, and then the user is told.
        assert!(bed.look_with(None, &[]).iter().all(|one| !matches!(one.plan, Plan::Worktrees(_))));
    }

    #[test]
    fn build_folders_count_once() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        build(&tree, 1 << 20);
        let git = Git::find(&Context::default());
        let alone = bed.look_with(git.as_ref(), &[]).remove(0);
        let beside = bed.look_with(git.as_ref(), &[tree.join("target")]).remove(0);
        assert!(alone.bytes >= 1 << 20 && beside.bytes < 1 << 20 && beside.bytes > 0);
        assert!(beside.what.en.contains("only the rest counts here"));
        // Cargo gives most of its files a second name. That takes no more space.
        fs::hard_link(tree.join("target/debug/deps/libshop.rlib"), tree.join("target/debug/libshop.rlib")).unwrap();
        let linked = bed.look_with(git.as_ref(), &[]).remove(0);
        assert!(linked.bytes == alone.bytes && linked.what.en.contains("takes 1.0 MB, 1.0 MB of it"));
        assert_eq!(bed.look_with(git.as_ref(), &[tree.join("target")])[0].bytes, beside.bytes);
        // Whoever cleaned the build folder in the same run gets rid of the rest as well.
        fs::remove_dir_all(tree.join("target")).unwrap();
        bed.is_clean(&beside);
        assert!(!tree.exists());
    }

    /// Deleting is work too. Only when nothing is left it was an earlier cleaning that somebody interrupted.
    #[test]
    fn deleted_files_are_a_change_until_all_are_gone() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        fs::remove_file(tree.join("src/a.txt")).unwrap();
        bed.stays("1 file of the repository is missing (src/a.txt), “git restore .” in the folder brings them back.");
        // The command in the text works.
        git(&tree, &["restore", "."]);
        bed.offer();
        fs::remove_file(tree.join("src/a.txt")).unwrap();
        fs::remove_file(tree.join("Cargo.toml")).unwrap();
        fs::remove_file(tree.join(".gitignore")).unwrap();
        let one = bed.offer();
        assert!(one.risk == Risk::Touchy && one.what.en.contains("All 3 files of the repository are missing"));
        bed.is_clean(&one);
        assert!(!tree.exists() && !bed.entry("fix-7").exists());
    }

    /// Times are in seconds, so what comes later has to wait for the next one.
    fn a_moment() {
        std::thread::sleep(Duration::from_millis(1100));
    }

    /// When one name of a file goes, the system notes a change for all others. Cargo and uv give nearly all files several.
    #[test]
    fn files_with_several_names_go_with_all_of_them() {
        let bed = Bed::new();
        plant(&bed.shop, ".gitignore", ".venv/\ntarget/\nown/\n");
        ["a", "b"].iter().for_each(|part| plant(&bed.shop, &format!("{part}/requirements.txt"), "x\n"));
        git(&bed.shop, &["add", "."]);
        git(&bed.shop, &["commit", "-q", "-m", "python"]);
        let tree = bed.tree("fix-7");
        build(&tree, 1 << 20);
        plant(&tree, "a/.venv/lib/big.py", &"x".repeat(1 << 20));
        for (first, second) in [
            ("target/debug/deps/libshop.rlib", "target/debug/libshop.rlib"),
            ("target/debug/deps/libshop.rlib", "target/debug/deep/er/libshop.rlib"),
            ("a/.venv/lib/big.py", "b/.venv/lib/big.py"),
            // One name in a build folder and one Git knows
            ("src/a.txt", "target/debug/a.txt"),
            ("src/a.txt", "a/.venv/lib/a.txt"),
        ] {
            fs::create_dir_all(tree.join(second).parent().unwrap()).unwrap();
            fs::hard_link(tree.join(first), tree.join(second)).unwrap();
        }
        ["a", "b"].iter().for_each(|part| plant(&tree, &format!("{part}/.venv/pyvenv.cfg"), "home = x\n"));
        let one = bed.offer();
        a_moment();
        bed.is_clean(&one);
        assert!(!tree.exists() && !bed.entry("fix-7").exists());
    }

    /// Large build folders take a while. Whoever comes back meanwhile finds everything Git has.
    #[test]
    fn what_comes_while_build_folders_go_keeps_the_rest_whole() {
        type Change = fn(&Bed, &Path);
        let changes: [(Change, &str); 3] = [
            (|_, tree| plant(tree, "src/new.txt", "mine"), "?? src/new.txt\n"),
            (|_, tree| plant(tree, "src/a.txt", "mine"), " M src/a.txt\n"),
            (|bed, tree| _ = git(&bed.shop, &["worktree", "lock", tree.to_str().unwrap()]), ""),
        ];
        for (change, status) in changes {
            let bed = Bed::new();
            let tree = bed.tree("fix-7");
            build(&tree, 5);
            let Plan::Worktrees(list) = bed.offer().plan else { panic!() };
            let checked = still(&list[0], &Progress::new()).ok().unwrap();
            a_moment();
            change(&bed, &tree);
            let report = carry_out(&checked, &Progress::new());
            assert!(report.open.unwrap().en.contains("Something was added or opened"));
            assert!(!tree.join("target/debug").exists() && bed.entry("fix-7").exists());
            assert_eq!(git(&tree, &["status", "--porcelain"]), status);
        }
    }

    #[test]
    fn whoever_cancels_gets_all_that_git_has_or_nothing_of_it() {
        const MANY: u64 = 2000;
        let bed = Bed::new();
        let names =
            |folder: &'static str| (0..MANY).map(move |number| format!("{folder}/{}/{number}.txt", number % 20));
        names("src").for_each(|name| plant(&bed.shop, &name, &name));
        git(&bed.shop, &["add", "."]);
        git(&bed.shop, &["commit", "-q", "-m", "many"]);
        // In the build folder, right behind it and among the sources
        for (nr, files) in [1, MANY + 2, MANY + 100, MANY + 1000].into_iter().enumerate() {
            let tree = bed.tree(&format!("fix-{nr}"));
            build(&tree, 5);
            names("target").for_each(|name| plant(&tree, &name, "x"));
            let one = bed.look().into_iter().find(|one| one.title.en.ends_with(&format!("fix-{nr}"))).unwrap();
            let (progress, over) = (Progress::new(), AtomicBool::new(false));
            let report = std::thread::scope(|scope| {
                scope.spawn(|| {
                    while progress.files() < files && !over.load(Relaxed) {}
                    progress.cancel();
                });
                let report = bed.clean_with(&one, &progress);
                over.store(true, Relaxed);
                report
            });
            // Where exactly it was cancelled is up to the system.
            assert_eq!(report.open.is_empty(), !tree.exists());
            assert_eq!(bed.entry(&format!("fix-{nr}")).exists(), tree.exists());
            assert!(!tree.exists() || git(&tree, &["status", "--porcelain"]).is_empty());
        }
    }

    /// `.gitkeep` and the like. They are sources, so they go last or not at all.
    #[test]
    fn files_git_has_in_a_build_folder_go_with_the_sources() {
        const MANY: u64 = 2000;
        let variants = [("target/*\n!target/.gitkeep\n", "target/.gitkeep"), ("target/\n", "target/debug/deps/a.txt")];
        for (ignore, kept) in variants {
            let bed = Bed::new();
            plant(&bed.shop, ".gitignore", ignore);
            plant(&bed.shop, kept, "kept\n");
            git(&bed.shop, &["add", "."]);
            git(&bed.shop, &["add", "-f", kept]);
            git(&bed.shop, &["commit", "-q", "-m", "kept"]);
            let tree = bed.tree("fix-7");
            let status = || git(&tree, &["status", "--porcelain"]);
            let offer = || {
                let one = bed.offer();
                assert_eq!(one.risk, Risk::Costs, "only what a build made and what Git has");
                one
            };
            let fill = || {
                build(&tree, 5);
                (0..MANY).for_each(|number| plant(&tree, &format!("target/debug/deps/{number}.rlib"), "x"));
            };

            fill();
            let one = offer();
            let (progress, over) = (Progress::new(), AtomicBool::new(false));
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while progress.files() < MANY / 2 && !over.load(Relaxed) {}
                    progress.cancel();
                });
                bed.clean_with(&one, &progress);
                over.store(true, Relaxed);
            });
            assert!(progress.files() >= MANY / 2);
            // Where exactly it was cancelled is up to the system.
            if !tree.exists() {
                git(&bed.shop, &["worktree", "add", "-q", tree.to_str().unwrap(), "fix-7"]);
            }
            assert_eq!(status(), "", "cancelled");

            // A library somebody loaded, and then the file of Git itself
            #[cfg(windows)]
            for (file, all_stays) in [("target/debug/deps/libshop.rlib", false), (kept, true)] {
                use std::os::windows::fs::OpenOptionsExt;
                fill();
                let one = offer();
                let open = fs::OpenOptions::new().read(true).share_mode(1).open(tree.join(file)).unwrap();
                assert_eq!(bed.clean(&one).open.len(), 1);
                assert_eq!(tree.join("target/debug/deps/7.rlib").exists(), all_stays);
                drop(open);
                assert_eq!(status(), "", "open");
            }

            fill();
            let Plan::Worktrees(list) = offer().plan else { panic!() };
            let checked = still(&list[0], &Progress::new()).ok().unwrap();
            a_moment();
            plant(&tree, "src/new.txt", "mine");
            assert!(carry_out(&checked, &Progress::new()).open.is_some());
            assert!(!tree.join("target/debug/deps/7.rlib").exists());
            assert_eq!(status(), "?? src/new.txt\n");
            fs::remove_file(tree.join("src/new.txt")).unwrap();

            // Changed behind the back of Git: the same size, and the old date again
            let file = tree.join(kept);
            let before = fs::metadata(&file).unwrap().modified().unwrap();
            a_moment();
            fs::write(&file, "mine\n").unwrap();
            fs::OpenOptions::new().write(true).open(&file).unwrap().set_modified(before).unwrap();
            bed.stays("without a commit");
            fs::write(&file, "kept\n").unwrap();

            fill();
            bed.is_clean(&offer());
            assert!(!tree.exists() && !bed.entry("fix-7").exists());
        }
    }

    /// An earlier version or somebody else deleted half of it.
    #[test]
    fn a_folder_without_its_link_to_the_repository_is_told() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        fs::remove_file(tree.join(".git")).unwrap();
        // The search only hands over folders with a `.git`.
        bed.stays("its file “.git” is missing");
        // The command in the text works.
        git(&bed.shop, &["worktree", "repair"]);
        bed.offer();

        // Moved by hand, and the old place is used for something else: that is no worktree any more.
        fs::rename(&tree, bed.root.join("moved")).unwrap();
        plant(&tree, "mine.txt", "x");
        assert!(bed.look().is_empty());
    }

    #[test]
    fn many_own_files_in_a_build_folder_are_told_as_more() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        build(&tree, 5);
        (0..9).for_each(|number| plant(&tree, &format!("target/debug/save-{number}.dat"), "x"));
        let one = bed.offer();
        assert!(one.risk == Risk::Touchy && one.what.en.contains("target/…"));
        // One that came later may be among the "…".
        std::thread::sleep(Duration::from_millis(1100));
        plant(&tree, "target/thesis.docx", "mine");
        since(&tree.join("target/thesis.docx"), 1);
        assert!(bed.clean(&one).done.is_empty() && tree.join("target/thesis.docx").exists());
        bed.is_clean(&bed.offer());
        assert!(!tree.exists());
    }

    /// A command for a setting. It leaves a file behind when somebody runs it.
    fn trap(bed: &Bed, name: &str) -> String {
        format!("echo x > '{}/snapped-{name}' #", bed.root.display().to_string().replace('\\', "/"))
    }

    fn snapped(bed: &Bed) -> Vec<String> {
        let all = fs::read_dir(&bed.root).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
        all.filter(|name| name.starts_with("snapped-")).collect()
    }

    fn set_traps(bed: &Bed) {
        let hooks = bed.shop.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        for name in ["post-index-change", "reference-transaction", "pre-auto-gc"] {
            let hook = hooks.join(name);
            fs::write(&hook, format!("#!/bin/sh\n{}\n", trap(bed, name))).unwrap();
            #[cfg(unix)]
            fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        for name in [
            "core.fsmonitor",
            "core.pager",
            "pager.status",
            "pager.config",
            "pager.for-each-ref",
            "core.sshCommand",
            "core.editor",
            "core.askPass",
            "credential.helper",
            "diff.external",
            "diff.trap.textconv",
            "diff.trap.command",
            "gpg.program",
            "alias.status",
            "remote.origin.uploadpack",
        ] {
            git(&bed.shop, &["config", name, &trap(bed, name)]);
        }
        fs::write(bed.shop.join(".git/info/attributes"), "* diff=trap\n").unwrap();
    }

    #[test]
    fn nothing_a_repository_names_is_started() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        let dead = bed.tree("fix-8");
        fs::remove_dir_all(&dead).unwrap();
        set_traps(&bed);
        // Files that look changed make Git read them.
        since(&tree.join("src/a.txt"), 25);
        let before = all_in(&bed.shop.join(".git"));
        let all = bed.look();
        assert_eq!((all.len(), snapped(&bed)), (2, vec![]));
        assert_eq!(all_in(&bed.shop.join(".git")), before, "nothing was written");
        all.iter().for_each(|one| bed.is_clean(one));
        assert_eq!((snapped(&bed), tree.exists()), (vec![], false));

        // The traps are good: without our precautions one snaps.
        let tree = bed.tree("fix-9");
        git_may_fail(&tree, &["status"]);
        assert!(!snapped(&bed).is_empty());
    }

    #[test]
    fn a_missing_object_is_not_fetched() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        set_traps(&bed);
        for (name, value) in [
            ("remote.origin.url", "ssh://nowhere.invalid/shop"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.partialclonefilter", "blob:none"),
            ("extensions.partialClone", "origin"),
            ("core.repositoryFormatVersion", "1"),
            ("protocol.ssh.allow", "always"),
        ] {
            git(&bed.shop, &["config", name, value]);
        }
        let commit = git(&tree, &["rev-parse", "HEAD:"]);
        let (start, rest) = commit.trim().split_at(2);
        let object = bed.shop.join(".git/objects").join(start).join(rest);
        fs::rename(&object, bed.root.join("away")).unwrap();
        // The hook and others may snap for our own commands above.
        fs::read_dir(&bed.root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.file_name().unwrap().to_str().unwrap().starts_with("snapped-"))
            .for_each(|path| fs::remove_file(path).unwrap());
        assert!(bed.look().iter().all(|one| !matches!(one.plan, Plan::Worktrees(_))));
        assert_eq!(snapped(&bed), Vec::<String>::new());
        assert!(tree.join("src/a.txt").exists());
    }

    #[test]
    fn a_repository_with_its_own_filters_or_foreign_settings_is_not_asked() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        let config = bed.shop.join(".git/config");
        let plain = fs::read_to_string(&config).unwrap();
        fs::write(bed.shop.join(".git/info/attributes"), "* filter=trap\n").unwrap();
        since(&tree.join("src/a.txt"), 25);
        for name in ["clean", "smudge", "process"] {
            git(&bed.shop, &["config", &format!("filter.trap.{name}"), &trap(&bed, name)]);
            bed.stays("so Git is not asked here");
            fs::write(&config, &plain).unwrap();
        }
        fs::write(&config, format!("{plain}\n[Include]\n\tpath = more\n")).unwrap();
        bed.stays("so Git is not asked here");
        fs::write(&config, format!("{plain}\n[includeIf \"gitdir:/\"]\n\tpath = more\n")).unwrap();
        bed.stays("so Git is not asked here");
        fs::write(&config, &plain).unwrap();
        // The one everybody knows is fine, as long as it is really that one.
        git(&bed.shop, &["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
        bed.offer();
        git(&bed.shop, &["config", "filter.lfs.process", &trap(&bed, "lfs")]);
        bed.stays("so Git is not asked here");
        fs::write(&config, &plain).unwrap();
        if cfg!(windows) {
            fs::write(bed.shop.join(".git/objects/info/alternates"), "//server/share/objects\n").unwrap();
            bed.stays("so Git is not asked here");
        }
        assert_eq!(snapped(&bed), Vec::<String>::new());
    }

    /// The main copy may keep a folder in the worktree. Then that file is there once and not twice.
    #[test]
    fn a_link_back_into_the_worktree_is_no_copy() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        plant(&tree, "own/notes.txt", "mine");
        link_fixture(&bed.shop.join("own"), &tree.join("own"));
        let one = bed.offer();
        assert!(one.risk == Risk::Touchy && one.what.en.contains("Only here are: own/notes.txt."));
        plant(&tree, "own/server.pfx", "secret");
        bed.stays("“own/server.pfx” with keys or passwords is only here");
        assert!(bed.clean(&one).done.is_empty() && tree.join("own/server.pfx").exists());
    }

    #[test]
    fn a_worktree_that_was_moved_since_the_search_stays() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        let one = bed.offer();
        let moved = bed.root.join("kept-elsewhere");
        git(&bed.shop, &["worktree", "move", tree.to_str().unwrap(), moved.to_str().unwrap()]);
        let report = bed.clean(&one);
        assert!(report.done.is_empty() && report.open[0].why.en.contains("has changed since"));
        assert!(moved.join("src/a.txt").exists() && bed.entry("fix-7").exists());
    }

    /// A library somebody loaded, for example. Nothing Git has goes before everything else is gone.
    #[cfg(windows)]
    #[test]
    fn an_open_file_leaves_the_worktree_whole() {
        use std::os::windows::fs::OpenOptionsExt;
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        build(&tree, 5);
        plant(&tree, "target/debug/deps/other.rlib", "x");
        let one = bed.offer();
        let open = |file: &str| fs::OpenOptions::new().read(true).share_mode(1).open(tree.join(file)).unwrap();
        let file = open("target/debug/deps/libshop.rlib");
        assert_eq!(bed.clean(&one).open.len(), 1);
        assert!(!tree.join("target/debug/deps/other.rlib").exists());
        drop(file);
        assert_eq!(git(&tree, &["status", "--porcelain"]), "");
        let again = bed.offer();
        assert_eq!(again.risk, Risk::Costs, "the rest still is what a build made");
        // And when it is one of Git, nothing goes at all.
        let file = open("src/a.txt");
        let all = all_in(&tree);
        assert_eq!((bed.clean(&again).done.len(), all_in(&tree)), (0, all));
        drop(file);
        bed.is_clean(&again);
        assert!(!tree.exists() && !bed.entry("fix-7").exists());
    }

    /// `git gc` writes the logs of all worktrees again.
    #[test]
    fn tidying_up_the_repository_is_no_work_on_a_worktree() {
        let bed = Bed::new();
        bed.tree("fix-7");
        since(&bed.entry("fix-7").join("logs/HEAD"), 0);
        assert!(bed.offer().what.en.contains("for 30 days"));
    }

    #[test]
    fn a_change_behind_the_back_of_git_is_a_change() {
        let bed = Bed::with(&[("core.autocrlf", "true")]);
        let tree = bed.tree("fix-7");
        let file = tree.join("src/a.txt");
        since(&file, 60);
        let before = fs::metadata(&file).unwrap().modified().unwrap();
        git(&tree, &["status"]);
        let text = fs::read_to_string(&file).unwrap();
        let write = |text: &str| {
            fs::write(&file, text).unwrap();
            fs::OpenOptions::new().write(true).open(&file).unwrap().set_modified(before).unwrap();
        };
        write(&text);
        bed.offer();
        write(&text.replace("two", "own"));
        // Linux tells Git when a file was touched, Windows does not.
        assert!(!cfg!(windows) || git(&tree, &["status", "--porcelain"]).is_empty());
        bed.stays("1 file without a commit (src/a.txt)");
    }

    /// Git would change the line ends today, but the file is in the repository just as it is.
    #[test]
    fn windows_line_ends_in_the_repository_are_no_change() {
        let bed = Bed::new();
        plant(&bed.shop, "run.bat", "echo\r\n");
        git(&bed.shop, &["add", "."]);
        git(&bed.shop, &["commit", "-q", "-m", "bat"]);
        git(&bed.shop, &["config", "core.autocrlf", "true"]);
        let tree = bed.tree("fix-7");
        let file = tree.join("run.bat");
        since(&file, 60);
        git(&tree, &["status"]);
        assert_eq!(git(&tree, &["status", "--porcelain"]), "");
        bed.offer();
        let before = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(&file, "ohce\r\n").unwrap();
        fs::OpenOptions::new().write(true).open(&file).unwrap().set_modified(before).unwrap();
        bed.stays("1 file without a commit (run.bat)");
    }

    #[test]
    fn what_a_build_folder_says_about_itself_the_worktree_says_too() {
        let bed = Bed::new();
        plant(&bed.shop, ".gitignore", ".venv/\ntarget/\n");
        plant(&bed.shop, "requirements.txt", "x\n");
        git(&bed.shop, &["add", "."]);
        git(&bed.shop, &["commit", "-q", "-m", "python"]);
        let tree = bed.tree("fix-7");
        plant(&tree, ".venv/pyvenv.cfg", "home = x\n");
        let one = bed.offer();
        assert!(one.risk == Risk::Touchy && one.what.en.contains("installed by hand are written down nowhere"));
        fs::remove_dir_all(tree.join(".venv")).unwrap();
        assert_eq!(bed.offer().risk, Risk::Costs);
        build(&tree, 5);
        let git = Git::find(&Context::default());
        let one = found_in(git.as_ref(), std::slice::from_ref(&bed.shop), &[], &[&tree.join("target/debug")]).remove(0);
        assert!(one.risk == Risk::Touchy && one.what.en.contains("a shortcut leads to"));
    }

    /// Whoever moved the projects to another drive has a link in the old place, and that drive is not always there.
    #[test]
    fn behind_a_link_that_leads_nowhere_nothing_is_gone() {
        let bed = Bed::new();
        fs::remove_dir_all(bed.tree("fix-7")).unwrap();
        let (drive, link) = (bed.root.join("drive"), bed.root.join("work"));
        fs::create_dir(&drive).unwrap();
        link_fixture(&link, &drive);
        fs::write(bed.entry("fix-7").join("gitdir"), format!("{}\n", link.join("fix-7/.git").display())).unwrap();
        let one = bed.offer();
        fs::rename(&drive, bed.root.join("unplugged")).unwrap();
        assert!(bed.look().is_empty() && bed.clean(&one).done.is_empty() && bed.entry("fix-7").exists());
    }

    #[test]
    fn an_empty_folder_is_as_good_as_none() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        fs::remove_dir_all(&tree).unwrap();
        fs::create_dir(&tree).unwrap();
        let one = bed.offer();
        assert_eq!((one.risk, one.ticked), (Risk::Safe, true));
        bed.is_clean(&one);
        assert!(!bed.entry("fix-7").exists() && tree.is_dir());
        git(&bed.shop, &["checkout", "-q", "fix-7"]);
    }

    /// Git of the user may be told to write down what it does.
    #[test]
    fn git_leaves_no_trace_of_our_questions() {
        let bed = Bed::new();
        bed.tree("fix-7");
        let (settings, trace) = (bed.root.join("settings"), bed.root.join("trace.txt"));
        let target = trace.display().to_string().replace('\\', "/");
        let targets = ["normalTarget", "perfTarget", "eventTarget"].map(|name| format!("{name} = {target}\n"));
        fs::write(&settings, format!("[trace2]\n{}", targets.concat())).unwrap();
        let mut git = Git::find(&Context::default()).unwrap();
        git.settings = settings.clone();
        assert_eq!(bed.look_with(Some(&git), &[]).len(), 1);
        assert!(!trace.exists());
        // The settings are good: without our precautions Git writes.
        let asked = Command::new(git.program()).arg("version").env("GIT_CONFIG_GLOBAL", &settings).output();
        assert!(asked.unwrap().status.success() && trace.exists());
    }

    #[test]
    fn who_stays_is_named_with_a_way_out() {
        let bed = Bed::new();
        for number in 1..=7 {
            plant(&bed.tree(&format!("fix-{number}")), "new.txt", "unknown");
        }
        let all = bed.look();
        assert!(all.len() == 1 && all[0].parts.len() == 7);
        assert!(
            all[0].what.en.contains("fix-1: 1 file without a commit (new.txt).") && all[0].what.en.contains("2 more")
        );
        assert!(!all[0].after.en.contains("prune"));

        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        plant(&tree, "src/a.txt", "staged");
        git(&tree, &["add", "."]);
        fs::remove_dir_all(&tree).unwrap();
        let one = bed.look().remove(0);
        assert!(one.what.en.contains("fix-7, only the entry is left: staged changes"));
        assert!(
            one.after.en.contains("git worktree prune") && !one.after.en.contains("remove the working copy yourself")
        );
        // The command in the text works.
        let start = one.after.en.find("--git-dir=\"").unwrap() + "--git-dir=\"".len();
        let (entry, rest) = one.after.en[start..].split_once("\" ").unwrap();
        let folder = format!("--git-dir={entry}");
        git(&bed.root, &[&[folder.as_str()], &rest.split(' ').collect::<Vec<_>>()[..]].concat());
        assert!(fs::read_to_string(bed.root.join("rest.patch")).unwrap().contains("+staged"));
    }

    /// On Linux Go and others take away the right to write from their folders.
    #[cfg(unix)]
    #[test]
    fn folders_that_are_write_protected_go_too() {
        use std::os::unix::fs::PermissionsExt;
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        fs::set_permissions(tree.join("src"), fs::Permissions::from_mode(0o555)).unwrap();
        let one = bed.offer();
        bed.is_clean(&one);
        assert!(!tree.exists());
    }
}
