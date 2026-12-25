//! Worktrees of Git. Never with `git worktree remove`: on Windows that follows links, and it deletes files nobody has told
//! the user about.

use super::{Outcome, files};
use crate::dev::worktrees::still;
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
    let checked = match still(one, progress) {
        Ok(checked) => checked,
        Err(why) => return Outcome::stuck(why),
    };
    // Each step only when the one before left nothing behind. As long as `.git` is there, Git and the next search know
    // what the rest of the folder is.
    let mut steps = Vec::new();
    if !checked.bin.is_empty() {
        steps.push(checked.bin);
    }
    if let Some(tree) = checked.tree {
        #[cfg(unix)]
        super::unlock::folders(&tree);
        steps.push(vec![FileSet { keep: vec![".git".to_owned()], ..tree.clone() }]);
        steps.push(vec![tree]);
    }
    let mut all = Outcome::default();
    for sets in steps {
        add(&mut all, files::clean(&sets, progress));
        if all.open.is_some() || progress.cancelled() {
            all.open.get_or_insert_with(left);
            return all;
        }
    }
    if is_gone(&one.folder) {
        add(&mut all, files::clean(&[checked.entry], progress));
    } else {
        all.open = Some(left());
    }
    all
}

fn add(all: &mut Outcome, more: Outcome) {
    all.bytes += more.bytes;
    all.count += more.count;
    all.open = more.open.or(all.open.take());
}

fn left() -> crate::text::Text {
    t(
        "Ein Teil des Ordners ist noch da, deshalb kennt Git den Worktree weiterhin",
        "A part of the folder is still there, so Git still knows the worktree",
    )
}

fn is_gone(folder: &Path) -> bool {
    fs::symlink_metadata(folder).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// With real repositories, made by the installed Git. Everything looks a month old, see `files::now`.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;
    use crate::dev::worktrees::{Git, search};
    use crate::finding::{Finding, Plan, Report, Risk, WayBack};
    use crate::journal::{Journal, link_fixture};
    use crate::sweep::{rights, sweep};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::Mutex;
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
            let found = Mutex::new(Vec::new());
            search(&Context::default(), git, &repositories, offered, &|one| found.lock().unwrap().push(one));
            found.into_inner().unwrap()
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
            sweep(std::slice::from_ref(finding), &Journal::at(self.root.join("journal"), false), &Progress::new())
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
            build(&tree, 5);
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
            // The search saw nothing of it, sweep has to.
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
        let bin: Vec<_> = checked.bin.iter().map(|set| (set.folder.clone(), set.only.clone())).collect();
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

    /// On the runners of GitHub only: it fills the recycle bin there.
    #[test]
    fn system_own_files_of_a_worktree_go_into_the_bin() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        plant(&tree, ".env", "A=1");
        let report = bed.clean(&bed.offer());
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
        let rest = |days| ["HEAD", "logs/HEAD"].iter().for_each(|file| since(&bed.entry("fix-7").join(file), days));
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
        let rest = |days| ["HEAD", "logs/HEAD"].iter().for_each(|file| since(&bed.entry("fix-7").join(file), days));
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
        assert!(bed.look_with(None, &[]).is_empty());
    }

    #[test]
    fn build_folders_count_once() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        build(&tree, 1 << 20);
        let git = Git::find(&Context::default());
        let alone = bed.look_with(git.as_ref(), &[]).remove(0);
        let beside = bed.look_with(git.as_ref(), &[tree.join("target")]).remove(0);
        if beside.what.en.contains("temporary files") {
            assert_eq!((alone.bytes, beside.bytes), (0, 0), "they count there");
        } else {
            assert!(alone.bytes >= 1 << 20 && beside.bytes < 1 << 20 && beside.bytes > 0);
            assert!(beside.what.en.contains("only the rest counts here"));
        }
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
        bed.stays("1 file without a commit");
        fs::remove_file(tree.join("Cargo.toml")).unwrap();
        fs::remove_file(tree.join(".gitignore")).unwrap();
        let one = bed.offer();
        assert!(one.risk == Risk::Touchy && one.what.en.contains("All 3 files of the repository are missing"));
        bed.is_clean(&one);
        assert!(!tree.exists() && !bed.entry("fix-7").exists());
    }

    #[test]
    fn many_own_files_in_a_build_folder_are_told_as_more() {
        let bed = Bed::new();
        let tree = bed.tree("fix-7");
        build(&tree, 5);
        (0..9).for_each(|number| plant(&tree, &format!("target/debug/save-{number}.dat"), "x"));
        let one = bed.offer();
        assert!(one.risk == Risk::Touchy && one.what.en.contains("target/…"));
        bed.is_clean(&one);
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
        fs::write(bed.shop.join(".git/objects/info/alternates"), "//server/share/objects\n").unwrap();
        bed.stays("so Git is not asked here");
        assert_eq!(snapped(&bed), Vec::<String>::new());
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
