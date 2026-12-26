//! A small Linux in a folder of its own. Nothing here asks or changes the real system.

use super::look;
use crate::context::Context;
use crate::finding::{Change, Finding, Part, Plan};
use crate::journal::{self, Journal};
use crate::progress::Progress;
use crate::sweep::{rights, sweep};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Empty ones are not set.
const VARS: [(&str, &str); 11] = [
    ("HOME", "/home/me"),
    ("PATH", "/usr/bin:/home/me/.local/bin"),
    ("container", ""),
    ("XDG_CONFIG_HOME", ""),
    ("XDG_CONFIG_DIRS", ""),
    ("XDG_DATA_HOME", ""),
    ("XDG_DATA_DIRS", ""),
    ("XDG_STATE_HOME", ""),
    ("ZDOTDIR", ""),
    ("FLATPAK_USER_DIR", ""),
    ("FLATPAK_SYSTEM_DIR", ""),
];

struct Linux {
    dir: tempfile::TempDir,
    cx: Context,
    /// Program and answer. The arguments of every call are kept.
    answers: Vec<(&'static str, String)>,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl Linux {
    /// Debian with systemd. dpkg knows only itself.
    fn new() -> Self {
        let linux = Self::bare(&[]);
        linux.system();
        linux
    }

    fn system(&self) {
        fs::create_dir_all(self.at("/run/systemd/system")).unwrap();
        for program in ["/usr/bin/app", "/usr/bin/dpkg-query", "/usr/bin/env", "/usr/bin/flatpak", "/usr/bin/snap"] {
            self.file(program, "");
        }
        // Folders that are never empty on a real one
        for file in ["/home/me/.local/share/x", "/var/lib/x", "/disk/x", "/data/x", "/games/x"] {
            self.file(file, "");
        }
    }

    /// Nothing but a home folder.
    fn bare(vars: &[(&str, &str)]) -> Self {
        let all = [VARS.as_slice(), vars].concat();
        let linux = Self {
            dir: rights::test_dir(),
            cx: Context::fake(&all, &[]),
            answers: vec![("/usr/bin/dpkg-query", "dpkg: /usr/bin/dpkg-query\n".into())],
            calls: Mutex::default(),
        };
        fs::create_dir_all(linux.at("/home/me")).unwrap();
        linux
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path.trim_start_matches('/'))
    }

    /// Ten days old, so it counts in temp folders as well.
    fn file(&self, path: &str, text: &str) {
        self.bytes(path, text.as_bytes());
    }

    fn bytes(&self, path: &str, bytes: &[u8]) {
        let place = self.at(path);
        let folder = place.parent().unwrap();
        fs::create_dir_all(folder).unwrap();
        let mut file = tempfile::NamedTempFile::new_in(folder).unwrap();
        file.write_all(bytes).unwrap();
        file.as_file().set_modified(SystemTime::now() - Duration::from_secs(10 * 24 * 60 * 60)).unwrap();
        file.persist(place).unwrap();
    }

    /// Makes a file or folder ten days old, like [`Linux::file`].
    fn age(&self, path: &str) {
        journal::date_fixture(&self.at(path), SystemTime::now() - Duration::from_secs(10 * 24 * 60 * 60));
    }

    /// A file from just now.
    fn now(&self, path: &str) {
        self.file(path, "");
        journal::date_fixture(&self.at(path), SystemTime::now());
    }

    /// `false` on a Windows that does not allow links. On the runners both systems do.
    fn link(&self, path: &str, target: &str) -> bool {
        let place = self.at(path);
        fs::create_dir_all(place.parent().unwrap()).unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, place);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(target, place);
        assert!(made.is_ok() || (cfg!(windows) && std::env::var_os("CI").is_none()), "{made:?}");
        made.is_ok()
    }

    fn find(&self) -> Vec<Finding> {
        let call = |program: &str, args: &[&str]| {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect();
            self.calls.lock().unwrap().push((program.to_owned(), args));
            self.answers.iter().find(|(name, _)| *name == program).map(|(_, answer)| answer.clone())
        };
        let found = Mutex::new(Vec::new());
        look(&self.cx, self.dir.path(), &call, &|finding| found.lock().unwrap().push(finding));
        let mut found = found.into_inner().unwrap();
        found.sort_by(|a: &Finding, b| a.id.cmp(&b.id));
        for (at, finding) in found.iter().enumerate() {
            // `scan` drops the second one without a word.
            assert!(at == 0 || found[at - 1].id != finding.id, "{} twice", finding.id);
            if let Plan::Changes(changes) = &finding.plan
                && !changes.is_empty()
            {
                assert_eq!(finding.parts.len(), changes.len(), "one part for every change");
                assert!(changes.iter().all(|change| matches!(change, Change::IfStill { .. })), "{changes:?}");
            }
        }
        found
    }

    /// The parts of the finding with this ID. One that ends with `:all` stands for all that begin with it.
    fn parts(&self, id: &str) -> Vec<Part> {
        let all = format!("{id}:");
        let fits = |finding: &Finding| finding.id == id || (id.ends_with(":all") && finding.id.starts_with(&all));
        self.find().into_iter().filter(fits).flat_map(|finding| finding.parts).collect()
    }

    /// What comes after " -> " in the finding with this ID, without the path that tells two of them apart.
    fn missing(&self, id: &str) -> Vec<String> {
        let parts = self.parts(id).into_iter();
        let mut names: Vec<_> =
            parts.map(|part| part.name.split(" -> ").nth(1).unwrap().split(" (").next().unwrap().to_owned()).collect();
        names.sort_unstable();
        names
    }

    /// The names in the finding with this ID, without what comes after " -> ".
    fn names(&self, id: &str) -> Vec<String> {
        let mut names: Vec<_> =
            self.parts(id).iter().map(|part| part.name.split(" -> ").next().unwrap().to_owned()).collect();
        names.sort_unstable();
        names
    }

    /// Removes a finding, looks at it, and brings everything back.
    fn there_and_back(&self, id: &str, path: &str, check: impl Fn(Option<&str>)) {
        let state = || fs::read_to_string(self.at(path)).ok();
        let before = state();
        let found: Vec<_> = self.find().into_iter().filter(|finding| finding.id == id).collect();
        assert_eq!(found.len(), 1, "{id}");
        let journal = Journal::at(self.at("/journal"), true);
        let report = sweep(&found, &journal, &Progress::new());
        assert!(report.open.is_empty() && report.done.len() == 1, "{report:?}");
        check(state().as_deref());
        assert!(self.find().iter().all(|finding| finding.id != id), "still found");
        let undone = journal.undo(report.run);
        assert!(undone.open.is_empty(), "{undone:?}");
        assert_eq!(state(), before);
    }
}

fn service(program: &str) -> String {
    format!("[Unit]\nDescription=x\n\n[Service]\nExecStart={program}\n\n[Install]\nWantedBy=multi-user.target\n")
}

fn starter(exec: &str, more: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName=X\nExec={exec}\n{more}\n[Desktop Action new]\nExec=/opt/other\n")
}

#[test]
fn a_system_that_is_empty_or_not_ours_has_no_orphans() {
    assert!(Linux::new().find().is_empty());
    let marks = ["/run/.containerenv", "/.dockerenv", "/run/ostree-booted", "/etc/NIXOS"].map(|mark| (mark, ""));
    let marks = marks.into_iter().chain([("/run/systemd/container", "lxc\n")]);
    let layers = "1 0 0:1 / / rw,relatime - overlay overlay rw,lowerdir=/a\n";
    let read_only = "1 0 8:1 / / rw - ext4 /dev/a rw\n2 1 8:2 / /usr ro,relatime - ext4 /dev/b ro\n";
    for (mark, text) in marks.chain([layers, read_only].map(|m| ("/proc/self/mountinfo", m))) {
        let linux = Linux::new();
        linux.file("/etc/systemd/system/old.service", &service("/opt/old/app"));
        linux.file("/home/me/.local/share/applications/old.desktop", &starter("/opt/old/app", ""));
        linux.file("/run/systemd/container", "wsl\n");
        assert_eq!(linux.find().len(), 2, "without the mark");
        linux.file(mark, text);
        assert!(linux.find().is_empty(), "{mark}");
    }
    let linux = Linux::bare(&[("container", "podman")]);
    linux.file("/home/me/.local/share/applications/old.desktop", &starter("/opt/old/app", ""));
    assert!(linux.find().is_empty());
}

#[test]
fn units_without_a_program_are_found() {
    let linux = Linux::new();
    let unit = |name: &str, text: &str| linux.file(&format!("/etc/systemd/system/{name}"), text);
    unit("gone.service", &service("-/opt/gone/app --x"));
    unit("two.service", "[Service]\nType=oneshot\nExecStart=/opt/a\nExecStart=!/opt/b\n");
    unit("reset.service", "[Service]\nExecStart=/usr/bin/app\nExecStart=\nExecStart=/opt/b\n");
    unit("short.service", &service("surely-gone --x"));
    unit("many@.service", &service("/opt/gone/app %i"));
    unit("gone.timer", "[Timer]\nOnCalendar=daily\n");
    unit("other.timer", "[Timer]\nOnCalendar=daily\nUnit=nobody-has-it.service\n");
    unit("talk.socket", "[Socket]\nListenStream=1\nAccept=yes\n");

    unit("fine.service", &service("/usr/bin/app"));
    unit("fine.timer", "[Timer]\nOnCalendar=daily\n");
    unit("short-fine.service", &service("app"));
    unit("one-left.service", "[Service]\nExecStart=/opt/a\nExecStart=/usr/bin/app\n");
    unit("condition.service", &format!("[Unit]\nConditionPathExists=/opt/gone\n{}", service("/opt/gone/app")));
    unit("place.service", &service("/opt/%i/app"));
    unit("root.service", &format!("{}\n[Service]\nRootDirectory=/srv/x\n", service("/opt/gone/app")));
    unit("run.service", &service("/run/app/start"));
    unit("nothing.service", "[Service]\nType=oneshot\n");
    unit("masked.service", "");
    unit("extra.service", &service("/opt/gone/app"));
    unit("extra.service.d/override.conf", "[Service]\nExecStart=\nExecStart=/usr/bin/app\n");
    unit("double.service", &service("/opt/gone/app"));
    linux.file("/usr/lib/systemd/system/double.service", &service("/usr/bin/app"));
    linux.file("/run/systemd/generator/made.service", &service("/opt/gone/app"));
    let expected = [
        "gone.service",
        "gone.timer",
        "many@.service",
        "other.timer",
        "reset.service",
        "short.service",
        "talk.socket",
        "two.service",
    ];
    assert_eq!(linux.names("orphan:units:all"), expected);
    let found = linux.find();
    assert!(found.iter().all(|finding| finding.admin && !finding.ticked && finding.parts.len() == 1));
    let gone = found.iter().find(|finding| finding.id == "orphan:units:all:/etc/systemd/system/gone.service").unwrap();
    assert_eq!(gone.parts[0].name, "gone.service -> /opt/gone/app");
    assert_eq!(gone.title.en, "Services without a program: gone.service (all users)");

    // The same for the units of the user, where %h is the home folder.
    linux.file("/home/me/.config/systemd/user/mine.service", &service("%h/gone/app"));
    linux.file("/home/me/bin/here", "");
    linux.file("/home/me/.config/systemd/user/here.service", &service("%h/bin/here"));
    assert_eq!(linux.names("orphan:units"), ["mine.service"]);
    linux.there_and_back("orphan:units", "/home/me/.config/systemd/user/mine.service", |now| assert_eq!(now, None));
    // One of these needs an answer from the package manager and the other does not. Still one finding.
    linux.file("/etc/systemd/user/all.service", &service("/opt/gone/app"));
    linux.file("/home/me/.config/systemd/user/all.timer", "[Timer]\nOnCalendar=daily\n");
    assert_eq!(linux.names("orphan:units"), ["all.timer", "mine.service"]);

    let linux = Linux::bare(&[]);
    linux.file("/home/me/.config/systemd/user/mine.service", &service("%h/gone/app"));
    assert!(linux.find().is_empty(), "without systemd");
}

#[test]
fn links_to_units_count_by_their_name() {
    let linux = Linux::new();
    let system = "/etc/systemd/system";
    if !linux.link(&format!("{system}/multi-user.target.wants/dead.service"), "/usr/lib/systemd/system/dead.service") {
        return;
    }
    linux.file("/usr/lib/systemd/system/fine.service", &service("/usr/bin/app"));
    linux.file("/usr/lib/systemd/system/many@.service", &service("/usr/bin/app %i"));
    linux.file(&format!("{system}/gone.service"), &service("/opt/gone"));
    // The target of this one is wrong, but systemd only looks at the name.
    linux.link(&format!("{system}/a.target.wants/fine.service"), "/lib/old/place/fine.service");
    linux.link(&format!("{system}/a.target.wants/many@1.service"), "../nowhere/many@.service");
    linux.link(&format!("{system}/a.target.wants/dev-sda.device"), "/usr/lib/systemd/system/dev-sda.device");
    linux.link(&format!("{system}/a.target.wants/gone.service"), "../gone.service");
    linux.link(&format!("{system}/other-name.service"), "gone.service");
    linux.file(&format!("{system}/needed.service"), &service("/opt/gone"));
    linux.link(&format!("{system}/a.target.requires/needed.service"), "../needed.service");
    linux.file("/opt/project/there.service", &service("/opt/gone"));
    linux.link(&format!("{system}/there.service"), "/opt/project/there.service");
    linux.link(&format!("{system}/alias.service"), "/lib/systemd/system/fine.service");
    linux.link(&format!("{system}/linked.service"), "/opt/project/linked.service");
    linux.link(&format!("{system}/masked.service"), "/dev/null");
    // A removed package of Debian whose settings are still there
    linux.link(&format!("{system}/a.target.wants/removed.service"), "/usr/lib/systemd/system/removed.service");
    linux.link(&format!("{system}/also-removed.service"), "/usr/lib/systemd/system/removed.service");
    linux.file("/var/lib/systemd/deb-systemd-helper-enabled/removed.service.dsh-also", "");
    assert_eq!(linux.names("orphan:unit-links:all"), ["linked.service", "multi-user.target.wants/dead.service"]);
    // The unit, what switches it on, its other name, and a link to a unit somewhere else
    let expected = ["a.target.wants/gone.service", "gone.service", "other-name.service", "there.service"];
    assert_eq!(linux.names("orphan:units:all"), expected);
}

#[test]
fn starters_without_a_program_are_found() {
    let linux = Linux::new();
    let menu = |name: &str, text: &str| linux.file(&format!("/home/me/.local/share/applications/{name}.desktop"), text);
    menu("gone", &starter("\"/opt/My App/app\" %U", ""));
    menu("sub/gone-too", &starter("surely-gone", ""));
    menu("env", &starter("env A=1 B=2 /opt/gone/app", ""));
    menu("tried", &starter("sh -c 'x'", "TryExec=/opt/gone/app"));
    menu("flatpak", &starter("/usr/bin/flatpak run --branch=stable --command=x org.gone.App @@u %U @@", ""));
    menu("snap", &starter("snap run gone-snap", ""));

    menu("fine", &starter("app %U", "TryExec=app"));
    menu("bus", &starter("/opt/gone/app", "DBusActivatable=true"));
    menu("hidden", &starter("/opt/gone/app", "Hidden=true"));
    menu("web", "[Desktop Entry]\nType=Link\nName=X\nURL=x\n");
    menu("drive", &starter("/media/me/usb/app", ""));
    menu("open-quote", &starter("\"/opt/gone/app", ""));
    menu("flatpak-fine", &starter("flatpak run org.here.App", ""));
    menu("flatpak-odd", &starter("flatpak run --command x org.gone.App", ""));
    menu("snap-fine", &starter("snap run here-snap", ""));
    fs::create_dir_all(linux.at("/var/lib/flatpak/app/org.here.App")).unwrap();
    linux.file("/var/lib/snapd/snaps/here-snap_12.snap", "");
    let found = linux.find();
    assert_eq!(found.len(), 1);
    let expected = ["/opt/My App/app", "/opt/gone/app", "/opt/gone/app", "gone-snap", "org.gone.App", "surely-gone"];
    assert_eq!(linux.missing("orphan:starters"), expected);
    (0..60).for_each(|nr| menu(&format!("many-{nr}"), &starter("/opt/gone/app", "")));
    assert_eq!(linux.missing("orphan:starters").len(), 66, "all of them, each with its change");

    linux.file("/home/me/.config/autostart/old.desktop", &starter("/opt/gone/app", ""));
    linux.file("/etc/xdg/autostart/older.desktop", &starter("/opt/gone/app", ""));
    assert_eq!((linux.names("orphan:autostart").len(), linux.names("orphan:autostart:all").len()), (1, 1));
    linux.there_and_back("orphan:autostart", "/home/me/.config/autostart/old.desktop", |now| assert_eq!(now, None));

    if linux.link("/home/me/.local/share/applications/dead.desktop", "/opt/gone/app.desktop") {
        assert!(linux.names("orphan:starters").contains(&"dead.desktop".to_owned()));
    }
}

#[test]
fn what_belongs_to_a_package_stays_and_is_asked_once() {
    let mut linux = Linux::new();
    linux.file("/usr/share/applications/mine.desktop", &starter("/opt/gone/app", ""));
    linux.file("/usr/share/applications/theirs.desktop", &starter("/opt/gone/app", ""));
    linux.file("/usr/lib/systemd/system/theirs.service", &service("/opt/gone/app"));
    linux.file("/usr/lib/systemd/system/mine.service", &service("/opt/gone/app"));
    linux.answers[0].1 += "pkg: /usr/share/applications/theirs.desktop\npkg: /lib/systemd/system/theirs.service\n";
    let mine = [
        ("orphan:starters:all:/usr/share/applications/mine.desktop", 1),
        ("orphan:units:all:/usr/lib/systemd/system/mine.service", 1),
    ];
    let found = linux.find();
    let ids: Vec<_> = found.iter().map(|finding| (finding.id.as_str(), finding.count)).collect();
    assert_eq!(ids, mine);
    let calls = std::mem::take(&mut *linux.calls.lock().unwrap());
    assert_eq!(calls.len(), 1, "one call for everything");
    assert!(calls[0].1.contains(&"/lib/systemd/system/mine.service".to_owned()));

    // What starts a unit of a package stays with it, wherever it lies.
    linux.file("/etc/systemd/system/theirs.timer", "[Timer]\nOnCalendar=daily\n");
    linux.file("/usr/lib/systemd/user/theirs.service", &service("/opt/gone/app"));
    linux.answers[0].1 += "pkg: /usr/lib/systemd/user/theirs.service\n";
    if linux.link("/etc/systemd/system/a.target.wants/theirs.service", "/usr/lib/systemd/system/theirs.service") {
        linux.link(
            "/home/me/.config/systemd/user/a.target.wants/theirs.service",
            "/usr/lib/systemd/user/theirs.service",
        );
    }
    let found = linux.find();
    let ids: Vec<_> = found.iter().map(|finding| (finding.id.as_str(), finding.count)).collect();
    assert_eq!(ids, mine);
}

#[test]
fn without_a_clear_answer_from_the_package_manager_nothing_of_the_system_goes() {
    for answer in [None, Some(""), Some("somebody: /usr/share/x\n")] {
        let mut linux = Linux::new();
        linux.file("/usr/share/applications/mine.desktop", &starter("/opt/gone/app", ""));
        linux.answers = answer.map(|answer| ("/usr/bin/dpkg-query", answer.to_owned())).into_iter().collect();
        assert!(linux.find().is_empty(), "{answer:?}");
    }
    // A second one that is only a guest does not count.
    let mut linux = Linux::new();
    linux.file("/usr/share/applications/mine.desktop", &starter("/opt/gone/app", ""));
    linux.file("/usr/bin/rpm", "");
    linux.answers.push(("/usr/bin/rpm", "file /usr/bin/rpm is not owned by any package\n".into()));
    assert_eq!(linux.find().len(), 1);
}

#[test]
fn a_drive_that_is_not_connected_proves_nothing() {
    let linux = Linux::new();
    let menu = |name: &str, exec: &str| {
        linux.file(
            &format!("/home/me/.local/share/applications/{name}.desktop"),
            &starter(exec, &format!("Comment={name}")),
        );
    };
    for (name, folder) in [("table", "/data"), ("unit", "/games"), ("net", "/net-home/x"), ("local", "/disk")] {
        menu(name, &format!("{folder}/gone/app"));
    }
    linux.file("/etc/fstab", "# /disk\nUUID=1 /data ext4 noauto 0 0\nUUID=2 /disk ext4 defaults 0 0\n");
    linux.file("/etc/systemd/system/games.mount", "[Mount]\nWhat=/dev/x\nWhere=/games\n");
    linux.file(
        "/proc/self/mountinfo",
        "1 0 8:1 / / rw - ext4 /dev/a rw\n2 1 8:2 / /disk rw - ext4 /dev/b rw\n3 1 0:9 / /net-home rw - nfs4 s:/x rw\n",
    );
    let found = linux.find();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].parts.iter().map(|part| part.name.as_str()).collect::<Vec<_>>(), ["X -> /disk/gone/app"]);
}

#[test]
fn dead_commands_and_folders_in_path_are_found_and_come_back() {
    let linux = Linux::new();
    let rc = "alias x=y\nexport PATH=\"$PATH:/opt/gone/bin\"\nif true; then\nPATH=$PATH:/opt/gone/bin\nfi\n\
              export PATH=\"$HOME/bin:$PATH\"\nexport PATH=/usr/bin:$PATH\n";
    linux.file("/home/me/.bashrc", rc);
    linux.file("/home/me/.config/fish/config.fish", "fish_add_path /opt/gone/bin\nfish_add_path /mnt/x/bin");
    fs::create_dir_all(linux.at("/home/me/bin")).unwrap();
    linux.file("/home/me/.zshrc", "PATH=$PATH:/opt/a\nPATH=$PATH:/opt/b\n");
    let expected =
        ["~/.bashrc: /opt/gone/bin", "~/.config/fish/config.fish: /opt/gone/bin", "~/.zshrc: /opt/a, /opt/b"];
    assert_eq!(linux.names("orphan:path-dead"), expected);
    linux.there_and_back("orphan:path-dead", "/home/me/.bashrc", |now| {
        assert_eq!(now, Some(rc.replacen("export PATH=\"$PATH:/opt/gone/bin\"\n", "", 1).as_str()));
    });

    if linux.link("/home/me/.local/bin/old", "../share/old/run") {
        linux.link("/home/me/.local/bin/fine", "/usr/bin/app");
        linux.link("/home/me/.local/bin/drive", "/mnt/x/app");
        linux.link("/usr/local/bin/old", "/opt/old/app");
        assert_eq!(linux.names("orphan:commands"), ["old"]);
        assert_eq!(linux.names("orphan:commands:all"), ["old"]);
    }
}

#[test]
fn programs_that_are_gone_leave_mimeapps_list() {
    let linux = Linux::new();
    linux.file("/usr/share/applications/kde/fine.desktop", &starter("app", ""));
    linux.file("/var/lib/flatpak/exports/share/applications/org.here.App.desktop", &starter("app", ""));
    let list =
        "[Default Applications]\na/b=kde-fine.desktop;gone.desktop;\nc/d=gone.desktop\ne/f=org.here.App.desktop\n";
    linux.file("/home/me/.config/mimeapps.list", list);
    assert_eq!(linux.names("orphan:default-apps"), ["~/.config/mimeapps.list: gone.desktop"]);
    linux.there_and_back("orphan:default-apps", "/home/me/.config/mimeapps.list", |now| {
        assert_eq!(now, Some("[Default Applications]\na/b=kde-fine.desktop;\ne/f=org.here.App.desktop\n"));
    });
    // A folder of starters may be a link into a collection of settings.
    #[cfg(unix)]
    {
        linux.file("/home/me/dots/x.desktop", &starter("app", ""));
        linux.link("/home/me/.local/share/applications/mine", "../../../dots");
        linux.file("/home/me/.config/gnome-mimeapps.list", "[Default Applications]\na/b=mine-x.desktop\n");
        assert_eq!(linux.names("orphan:default-apps").len(), 1);
    }
    // Starters on a drive that is not connected
    linux.file("/etc/flatpak/installations.d/usb.conf", "[Installation \"usb\"]\nPath=/media/usb/flatpak\n");
    assert!(linux.find().is_empty());
}

/// Debian with these packages in the state "rc": name, more lines for dpkg's list, script for purging.
fn removed(packages: &[(&str, &str, &str)], installed: &str) -> Linux {
    let linux = Linux::new();
    let status = |name: &str, status: &str, more: &str| {
        format!("Package: {name}\nStatus: {status}\nArchitecture: amd64\nVersion: 1\n{more}\n")
    };
    let mut all = installed.replace("Package: ", "Status: install ok installed\nPackage: ") + "\n\n";
    for (name, more, script) in packages {
        all += &status(name, "deinstall ok config-files", more);
        linux.file(&format!("/var/lib/dpkg/info/{name}.postrm"), script);
        linux.now(&format!("/var/lib/dpkg/info/{name}.list"));
    }
    linux.file("/var/lib/dpkg/status", &all);
    linux.file("/usr/bin/dpkg", "");
    linux
}

#[test]
fn removed_packages_are_purged_and_those_with_data_stand_alone() {
    let mut linux = removed(
        &[
            (
                "old-tool",
                "Conffiles:\n /etc/old-tool/a.conf 0a1b\n",
                "rm -rf /var/lib/old-tool /etc/old-tool /var/lib/dpkg/x\n",
            ),
            ("base-16", "", "rm -rf \"$DATA/$VERSION\"\n"),
        ],
        "Package: here\nVersion: 1",
    );
    linux.file("/etc/old-tool/a.conf", "a");
    linux.file("/var/lib/base/16/main/PG_VERSION", "16");
    linux.answers[0].1 += "base-16: /var/lib/base\n";
    let found = linux.find();
    let ids: Vec<_> = found.iter().map(|finding| (finding.id.as_str(), finding.count, finding.admin)).collect();
    assert_eq!(ids, [("orphan:settings:base-16:amd64", 1, true), ("orphan:settings:old-tool:amd64", 1, true)]);
    assert!(found[0].after.en.ends_with(": /var/lib/base"));
    assert!(found[1].what.en.contains("only its settings"));
    let Plan::Command(commands) = &found[1].plan else { panic!("a command") };
    assert_eq!(commands[0].program, Path::new("/usr/bin/env"));
    assert_eq!(commands[0].args, ["DEBIAN_FRONTEND=noninteractive", "/usr/bin/dpkg", "--purge", "old-tool:amd64"]);
    assert_eq!(linux.calls.lock().unwrap().len(), 1, "one call for everything");
    // Without dpkg nobody could remove them.
    let bare = Linux::new();
    bare.file("/var/lib/dpkg/status", "Package: x\nStatus: deinstall ok config-files\nArchitecture: all\n");
    assert!(bare.find().is_empty());
}

/// Keys and certificates of `/etc` are no settings that come back with a new installation.
#[test]
fn a_package_that_would_delete_more_than_its_settings_says_so() {
    let linux = removed(
        &[
            ("keys", "Conffiles:\n /etc/oldkeys/a.conf 0a1b\n", "[ \"$1\" = purge ] && rm -rf /etc/oldkeys\n"),
            ("certbot", "", ". /usr/share/debconf/confmodule\ndb_input high certbot/remove_live_certs\n"),
            ("single", "", "rm -f /etc/single.key\ngrep x /etc/other.conf\nrmdir /etc/oldkeys\n"),
        ],
        "",
    );
    // Not UTF-8, and still a script
    linux.bytes("/var/lib/dpkg/info/latin.postrm", b"# J\xFCrgen\nrm -rf /var/lib/old\n");
    linux.now("/var/lib/dpkg/info/latin.list");
    let status = fs::read_to_string(linux.at("/var/lib/dpkg/status")).unwrap();
    linux.file("/var/lib/dpkg/status", &(status + "\nPackage: latin\nStatus: deinstall ok config-files\n"));
    for file in
        ["/etc/oldkeys/a.conf", "/etc/oldkeys/live/me.pem", "/etc/single.key", "/etc/other.conf", "/var/lib/old/db"]
    {
        linux.file(file, "x");
    }
    let found = linux.find();
    let after = |id: &str| found.iter().find(|finding| finding.id == id).map(|finding| finding.after.en.as_str());
    let after = |name: &str| after(&format!("orphan:settings:{name}"));
    assert!(after("keys:amd64").unwrap().ends_with(": /etc/oldkeys"));
    assert!(after("single:amd64").unwrap().ends_with(": /etc/single.key"));
    assert!(after("latin").unwrap().ends_with(": /var/lib/old"));
    // It wants an answer, so only a person can do it.
    assert!(after("certbot:amd64").unwrap().contains("sudo dpkg --purge certbot"));
    let certbot = found.iter().find(|finding| finding.id.contains("certbot")).unwrap();
    assert!(!certbot.admin && matches!(&certbot.plan, Plan::Changes(list) if list.is_empty()));
}

#[test]
fn data_that_somebody_still_uses_is_only_shown() {
    let docker = [("docker.io", "", "nuke-graph-directory.sh /var/lib/docker\n")];
    let is_command = |linux: &Linux| {
        linux.file("/var/lib/docker/volumes/x", "x");
        linux.age("/var/lib/docker/volumes");
        linux.age("/var/lib/docker");
        let found = linux.find();
        assert_eq!(
            found.iter().map(|finding| finding.id.as_str()).collect::<Vec<_>>(),
            ["orphan:settings:docker.io:amd64"]
        );
        matches!(found[0].plan, Plan::Command(_))
    };
    assert!(is_command(&removed(&docker, "Package: docker-cli\nReplaces: docker.io (<< 20)")));
    // Another package took over.
    assert!(!is_command(&removed(&docker, "Package: docker-ce\nConflicts: docker (<< 1.5~), docker.io")));
    // It is there as a snap.
    let linux = removed(&docker, "");
    linux.file("/var/lib/snapd/snaps/docker_12.snap", "");
    assert!(!is_command(&linux));
    // It runs, from wherever.
    let mut linux = removed(&docker, "");
    linux.cx = Context::fake(&VARS, &["dockerd"]);
    assert!(!is_command(&linux));
    // The folder belongs to a package that is there.
    let mut linux = removed(&docker, "");
    linux.answers[0].1 += "docker.io, moby: /var/lib/docker\n";
    assert!(!is_command(&linux));
    // Something changed in it after the package was removed.
    let linux = removed(&docker, "");
    linux.age("/var/lib/dpkg/info/docker.io.list");
    linux.now("/var/lib/docker/image");
    assert!(!is_command(&linux));
    // The same program for another processor is there.
    assert!(removed(&docker, "Package: docker.io\nArchitecture: i386").find().is_empty());
}

/// The successor has taken over the settings, and purging the old package would delete them.
#[test]
fn settings_that_somebody_still_uses_are_only_shown() {
    let old = [("oldd", "Conffiles:\n /etc/oldd/a.conf 0a1b\n", "[ \"$1\" = purge ] && rm -rf /etc/oldd\n")];
    let is_command = |linux: &Linux| {
        linux.file("/etc/oldd/a.conf", "x");
        linux.age("/etc/oldd");
        let found = linux.find();
        assert_eq!(found.iter().map(|finding| finding.id.as_str()).collect::<Vec<_>>(), ["orphan:settings:oldd:amd64"]);
        matches!(found[0].plan, Plan::Command(_))
    };
    assert!(is_command(&removed(&old, "Package: here")));
    for field in ["Conflicts", "Replaces", "Provides"] {
        assert!(!is_command(&removed(&old, &format!("Package: newd\n{field}: oldd"))), "{field}");
    }
    let linux = removed(&old, "");
    linux.file("/var/lib/snapd/snaps/oldd_12.snap", "");
    assert!(!is_command(&linux), "as a snap");
    let mut linux = removed(&old, "");
    linux.cx = Context::fake(&VARS, &["oldd"]);
    assert!(!is_command(&linux), "it runs");
    for owned in ["/etc/oldd", "/etc/oldd/a.conf"] {
        let mut linux = removed(&old, "");
        linux.answers[0].1 += &format!("oldd, newd: {owned}\n");
        assert!(!is_command(&linux), "{owned} belongs to somebody else too");
    }
    // Only dpkg's own settings go, and that some Python runs says nothing about them.
    let python = [("python3-old", "Conffiles:\n /etc/old.conf 0a1b\n", "")];
    let mut linux = removed(&python, "");
    linux.file("/etc/old.conf", "x");
    linux.file("/etc/python3/debian_config", "x");
    linux.cx = Context::fake(&VARS, &["python3"]);
    assert!(matches!(linux.find()[0].plan, Plan::Command(_)));
}

#[test]
fn what_a_script_deletes_by_a_pattern_is_named() {
    let script = |name: &'static str, script: &'static str| (name, "", script);
    let mut linux = removed(
        &[
            script("star", "rm -f /etc/ssl/private/star-*.pem\n"),
            script("cont", "rm -f \\\n  /etc/ssl/cont.key\n"),
            script("vars", "D=/srv/vars\nrm -rf \"${D}-x\" $DATA/x\n"),
            script("finds", "find /etc/ssl -name 'finds-*' -delete\n"),
            script("brace", "rm -f /etc/ssl/brace.{key,crt}\n"),
            script("nothing", "rm -f /etc/ssl/none-*.pem /var/log/nothing*\n"),
        ],
        "",
    );
    for file in ["private/star-1.pem", "cont.key", "finds-1", "brace.key"] {
        linux.file(&format!("/etc/ssl/{file}"), "x");
    }
    for file in ["/srv/vars/keys/a", "/srv/vars-x/b", "/var/log/nothing.log"] {
        linux.file(file, "x");
    }
    linux.age("/etc/ssl/private");
    linux.age("/etc/ssl");
    linux.age("/srv/vars/keys");
    linux.age("/srv/vars");
    linux.age("/srv/vars-x");
    linux.answers[0].1 += "openssl: /etc/ssl\n";
    let found = linux.find();
    let after = |name: &str| {
        let finding = found.iter().find(|finding| finding.id == format!("orphan:settings:{name}:amd64")).unwrap();
        (matches!(finding.plan, Plan::Command(_)), finding.after.en.split(": ").nth(1).unwrap_or_default())
    };
    assert_eq!(after("star"), (true, "/etc/ssl/private/star-*.pem"));
    assert_eq!(after("cont"), (true, "/etc/ssl/cont.key"));
    assert_eq!(after("vars"), (true, "/srv/vars, /srv/vars-x"));
    assert_eq!(after("finds"), (false, "/etc/ssl"));
    assert_eq!(after("brace"), (true, "/etc/ssl/brace.{key,crt}"));
    assert_eq!(after("nothing"), (true, ""));
}

#[test]
fn data_of_apps_that_are_gone_is_found() {
    let linux = Linux::new();
    for app in ["org.gone.App", "org.here.App", "org.tool.Sdk", "notes"] {
        linux.file(&format!("/home/me/.var/app/{app}/data/x"), "abc");
    }
    fs::create_dir_all(linux.at("/home/me/.local/share/flatpak/app/org.here.App")).unwrap();
    fs::create_dir_all(linux.at("/var/lib/flatpak/runtime/org.tool.Sdk")).unwrap();
    for snap in ["gone", "here", "off"] {
        linux.file(&format!("/home/me/snap/{snap}/common/x"), "abc");
    }
    linux.file("/home/me/.snap/data/gone/x1/y", "abc");
    // The folder belongs to the user as well.
    linux.file("/home/me/snap/2024-urlaub/a.jpg", "abc");
    linux.file("/home/me/snap/photos/2024/a.jpg", "abc");
    linux.file("/home/me/snap/photos/best/a.jpg", "abc");
    fs::create_dir_all(linux.at("/snap/here")).unwrap();
    linux.file("/var/lib/snapd/snaps/off_3.snap", "");
    let found = linux.find();
    let ids: Vec<_> = found.iter().map(|finding| (finding.id.as_str(), finding.bytes, finding.ticked)).collect();
    assert_eq!(ids, [("orphan:flatpak-data:org.gone.App", 3, false), ("orphan:snap-data:gone", 6, false)]);
}

#[test]
fn jobs_of_cron_are_only_shown() {
    let mut linux = Linux::new();
    linux.file("/usr/bin/crontab", "");
    linux.answers.push(("/usr/bin/crontab", "@daily /opt/gone/mine\n* * * * * /usr/bin/app\n".into()));
    linux.file("/etc/crontab", "SHELL=/bin/sh\n1 1 * * * root /opt/gone/table\n2 2 * * * root cd / && run-parts x\n");
    linux.file("/etc/cron.d/mine", "1 1 * * * root /opt/gone/part\n");
    linux.file("/etc/cron.d/theirs", "1 1 * * * root /opt/gone/package\n");
    linux.answers[0].1 += "pkg: /etc/cron.d/theirs\n";
    let found = linux.find();
    assert_eq!(found.len(), 1);
    let names: Vec<_> = found[0].parts.iter().map(|part| part.name.as_str()).collect();
    assert_eq!(
        names,
        ["/etc/cron.d/mine: /opt/gone/part", "/etc/crontab: /opt/gone/table", "crontab -l: /opt/gone/mine"]
    );
    assert!(!found[0].admin && matches!(&found[0].plan, Plan::Changes(list) if list.is_empty()));
    let report = sweep(&found, &Journal::at(linux.at("/journal"), true), &Progress::new());
    assert!(report.done.is_empty() && report.open.len() == 1, "says that nothing was changed");
}

/// `Type=simple` counts as started before its program is even looked for, so the other one runs until now.
#[test]
fn a_unit_that_another_one_needs_stays() {
    let linux = Linux::new();
    let unit = |name: &str, text: &str| linux.file(&format!("/etc/systemd/system/{name}"), text);
    for name in ["helper", "bound", "extra", "many@", "dying-too", "free"] {
        unit(&format!("{name}.service"), &service("/opt/gone/app"));
    }
    unit("helper.timer", "[Timer]\nOnCalendar=daily\n");
    unit("clock.timer", "[Timer]\nUnit=nobody.service\n");
    unit("important.service", &format!("[Unit]\nRequires=x.mount helper.service\n{}", service("/usr/bin/app")));
    unit("other.service", &format!("[Unit]\nBindsTo=bound.service\nRequisite=many@1.service\n{}", service("app")));
    linux.file("/run/systemd/generator/made.service.d/a.conf", "[Unit]\nRequires=extra.service clock.timer\n");
    linux.file("/run/systemd/generator/made.service", &service("app"));
    unit("dying.service", &format!("[Unit]\nRequires=dying-too.service\n{}", service("/opt/gone/app")));
    assert_eq!(linux.names("orphan:units:all"), ["dying-too.service", "dying.service", "free.service"]);
    // Letters that are not UTF-8 hide nothing.
    linux.bytes(
        "/etc/systemd/system/old.service",
        b"# J\xFCrgen\n[Unit]\nRequires=free.service\n[Service]\nExecStart=app\n",
    );
    assert_eq!(linux.names("orphan:units:all"), ["dying-too.service", "dying.service"]);
}

#[test]
fn extra_settings_of_a_unit_count_as_systemd_reads_them() {
    let linux = Linux::new();
    let unit = |name: &str, text: &str| linux.file(&format!("/etc/systemd/system/{name}"), text);
    unit("gone.service", &service("/opt/gone/app"));
    unit("gone.service.d/override.conf", "[Service]\nRestart=always\n");
    unit("changed.service", &service("/usr/bin/app"));
    unit("changed.service.d/1.conf", "[Service]\nExecStart=\n");
    unit("changed.service.d/2.conf", "[Service]\nExecStart=/opt/gone/app\n");
    // Of two extra files with the same name the one in /etc counts.
    unit("twice.service", &service("/usr/bin/app"));
    unit("twice.service.d/1.conf", "[Service]\nExecStart=\nExecStart=/opt/gone/app\n");
    linux.file("/usr/lib/systemd/system/twice.service.d/1.conf", "[Service]\nExecStart=\nExecStart=/usr/bin/app\n");
    unit("condition.service", &service("/opt/gone/app"));
    unit("condition.service.d/a.conf", "[Unit]\nConditionPathExists=/opt/gone\n");
    unit("one@.service", &service("/opt/gone/app"));
    unit("one@1.service.d/a.conf", "[Service]\nExecStart=\nExecStart=/usr/bin/app\n");
    // The program is on a drive that is not there, and the unit says so.
    unit("drive.service", &format!("[Unit]\nRequiresMountsFor=/opt/gone\n{}", service("/opt/gone/app")));
    // Here the missing program is no failure, and the rest still does something.
    let rest = "[Service]\nType=oneshot\nExecStartPre=/usr/bin/app\nExecStart=-/opt/gone/app\n";
    unit("rest.service", rest);
    unit("no-rest.service", &rest.replace("=-", "="));
    // Several commands on one line
    unit("two.service", "[Service]\nType=oneshot\nExecStart=-/opt/gone/x ; /usr/bin/app\n");
    unit("both.service", "[Service]\nType=oneshot\nExecStart=/opt/gone/x -c \"a ; b\" ; /opt/gone/y\n");
    assert_eq!(
        linux.names("orphan:units:all"),
        ["both.service", "changed.service", "gone.service", "no-rest.service", "twice.service"]
    );
}

/// The helper with administrator rights searches again and removes what it finds. That must not be more than the user
/// has seen.
#[test]
fn entries_of_all_users_do_not_depend_on_who_searches() {
    let found = |home: &str| {
        let linux = Linux::bare(&[("HOME", home), ("PATH", "/usr/bin:/home/me/tools")]);
        linux.system();
        linux.file("/home/me/tools/tool", "");
        linux.file("/home/me/.local/bin/tool2", "");
        linux.file("/home/me/bin/sync", "");
        linux.file("/root/x", "");
        linux.file("/home/me/.local/share/flatpak/app/org.mine.App/x", "");
        let auto = |name: &str, exec: &str| {
            linux.file(
                &format!("/etc/xdg/autostart/{name}.desktop"),
                &starter(exec, "").replace("=X", &format!("={name}")),
            );
        };
        for (name, exec) in [("tool", "tool"), ("tool2", "tool2"), ("mine", "flatpak run org.mine.App")] {
            auto(name, exec);
        }
        auto("gone", "/opt/gone/app");
        linux.file("/etc/systemd/user/sync.service", &service("%h/bin/sync"));
        linux.file("/etc/systemd/user/other.service", &service("%h/bin/other"));
        linux.file("/etc/systemd/user/gone.service", &service("/opt/gone/app"));
        // A service in the profile of somebody else is not to be seen, so a missing one proves nothing.
        linux.file("/etc/systemd/user/backup.timer", "[Timer]\nOnCalendar=daily\n");
        linux.file("/home/me/.config/systemd/user/backup.service", &service("/usr/bin/app"));
        if linux.link("/etc/systemd/user/a.target.wants/backup.service", "/usr/lib/systemd/user/backup.service") {
            linux.link("/etc/systemd/user/other-name.service", "/usr/lib/systemd/user/backup.service");
        }
        let all = linux.find().into_iter().filter(|finding| finding.id.contains(":all"));
        all.map(|finding| (finding.id, finding.parts)).collect::<Vec<_>>()
    };
    let mine = found("/home/me");
    assert_eq!(
        mine.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        ["orphan:autostart:all:/etc/xdg/autostart/gone.desktop", "orphan:units:all:/etc/systemd/user/gone.service"]
    );
    assert_eq!(mine, found("/root"));
}

/// What only one of them can see never adds to a finding of the other: every entry has its own ID.
#[test]
fn a_finding_for_all_users_is_about_one_entry_only() {
    let found = |home: &str| {
        let linux = Linux::bare(&[("HOME", home)]);
        linux.system();
        for name in ["helper", "gone"] {
            linux.file(&format!("/etc/systemd/user/{name}.service"), &service("/opt/gone/app"));
        }
        let needs = format!("[Unit]\nRequires=helper.service\n{}", service("/usr/bin/app"));
        linux.file("/home/me/.config/systemd/user/mine.service", &needs);
        linux.find()
    };
    let (user, root) = (found("/home/me"), found("/root"));
    assert_eq!(
        user.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
        ["orphan:units:all:/etc/systemd/user/gone.service"]
    );
    let same = root.iter().find(|finding| finding.id == user[0].id).unwrap();
    assert_eq!((root.len(), &same.parts), (2, &user[0].parts));
}

/// What this user has changed for himself says nothing about the units of all.
#[test]
fn a_unit_for_all_users_is_not_judged_by_one_profile() {
    let linux = Linux::new();
    let (mine, all) = ("/home/me/.config/systemd/user", "/etc/systemd/user");
    linux.file(&format!("{all}/changed.service"), &service("/usr/bin/app"));
    linux.file(&format!("{mine}/changed.service.d/a.conf"), "[Service]\nExecStart=\nExecStart=/opt/gone/app\n");
    linux.file(&format!("{all}/job.timer"), "[Timer]\nOnCalendar=daily\n");
    linux.file(&format!("{mine}/job.service"), &service("/opt/gone/app"));
    linux.link(&format!("{all}/a.target.wants/job.service"), "/usr/lib/systemd/user/job.service");
    let found = linux.find();
    assert_eq!(found.iter().map(|finding| finding.id.as_str()).collect::<Vec<_>>(), ["orphan:units"], "{found:#?}");
}

#[test]
fn a_folder_that_is_a_link_to_a_drive_proves_nothing() {
    let linux = Linux::new();
    linux.file("/etc/fstab", "UUID=1 /mnt2/disk ext4 nofail 0 0\n");
    linux.file("/mnt2/x", "");
    linux.file("/home/me/.local/share/applications/game.desktop", &starter("/home/me/Games/x/start.sh", ""));
    linux.file("/etc/systemd/system/app.service", &service("/opt/app/run"));
    linux.file("/home/me/.profile", "PATH=$PATH:/home/me/Games/bin\n");
    assert_eq!(linux.find().len(), 3, "without the links");
    if linux.link("/home/me/Games", "../../mnt2/disk/games") && linux.link("/opt/app", "/mnt2/disk/app") {
        assert!(linux.find().is_empty(), "{:#?}", linux.find());
        // On a drive that is there a link is no excuse.
        linux.link("/home/me/Here", "/opt/here");
        linux.file("/opt/here/x", "");
        linux.file("/home/me/.local/share/applications/b.desktop", &starter("/home/me/Here/gone", ""));
        assert_eq!(linux.names("orphan:starters").len(), 1);
        linux.link("/home/me/Loop", "Loop");
        linux.file("/home/me/.local/share/applications/c.desktop", &starter("/home/me/Loop/gone", ""));
        assert_eq!(linux.names("orphan:starters").len(), 1);
    }
}

/// ZFS, safes and what somebody mounts by hand stand in no list.
#[test]
fn an_empty_folder_may_be_the_place_of_a_drive() {
    let linux = Linux::new();
    let menu = |name: &str, exec: &str| {
        linux.file(&format!("/home/me/.local/share/applications/{name}.desktop"), &starter(exec, ""));
    };
    fs::create_dir_all(linux.at("/tank")).unwrap();
    fs::create_dir_all(linux.at("/home/me/Safe")).unwrap();
    fs::create_dir_all(linux.at("/usr/local/lib")).unwrap();
    menu("tank", "/tank/app/run");
    menu("safe", "/home/me/Safe/app");
    menu("top", "/pool/app/run");
    assert!(linux.find().is_empty());
    menu("local", "/usr/local/lib/app/run");
    linux.file("/tank/x", "");
    assert_eq!(linux.names("orphan:starters").len(), 2);
}

#[test]
fn lists_of_drives_that_cannot_be_read_as_text_still_count() {
    let linux = Linux::new();
    linux.file("/home/me/.local/share/applications/a.desktop", &starter("/data/app/run", ""));
    linux.file("/data/x", "");
    linux.bytes("/etc/fstab", b"# f\xFCr Spiele\nUUID=1 /data ext4 noauto 0 0\n");
    assert!(linux.find().is_empty());
    let linux = Linux::new();
    linux.file("/home/me/.local/share/applications/a.desktop", &starter("/opt/gone/run", ""));
    assert_eq!(linux.find().len(), 1);
    fs::create_dir_all(linux.at("/etc/fstab")).unwrap();
    let found = linux.find();
    assert!(found.len() == 1 && found[0].id == "orphan:unread", "there, but no text at all: {found:#?}");
    assert!(found[0].what.de.contains("/etc/fstab"), "says why");
}

/// `systemctl mask tmp.mount` is common, and some systems come with masked ones.
#[test]
fn a_masked_drive_hides_nothing() {
    let linux = Linux::new();
    linux.file("/home/me/.local/share/applications/a.desktop", &starter("/opt/gone/run", ""));
    linux.file("/home/me/.local/share/applications/b.desktop", &starter("/data/app/run", ""));
    linux.file("/etc/systemd/system/data.mount", "[Mount]\nWhere=/data\n");
    linux.file("/etc/systemd/system/empty.mount", "");
    if linux.link("/etc/systemd/system/tmp.mount", "/dev/null") {
        assert_eq!(linux.names("orphan:starters").len(), 1, "that of the other drive still counts");
    }
}

/// Without rights "not allowed" is an answer of its own. Root may do everything, so there it cannot be tried.
#[cfg(unix)]
#[test]
fn what_we_may_not_see_is_not_missing() {
    if crate::context::is_elevated() {
        return;
    }
    let linux = Linux::new();
    linux.file("/etc/flatpak/installations.d/x.conf", "[Installation \"x\"]\nPath=/srv/flatpak\n");
    linux.file("/srv/flatpak/repo/x", "");
    linux.file("/srv/flatpak/app/org.far.App/x", "");
    linux.file("/home/me/.var/app/org.far.App/x", "abc");
    linux.file("/home/me/snap/far/common/x", "abc");
    linux.file("/var/lib/snapd/snaps/far_1.snap", "");
    linux.file("/usr/share/applications/sub/fine.desktop", &starter("app", ""));
    linux.file("/home/me/.config/mimeapps.list", "[Default Applications]\na/b=sub-fine.desktop\n");
    linux.file("/etc/systemd/system/gone.service", &service("/opt/gone"));
    fs::create_dir_all(linux.at("/etc/systemd/system.control")).unwrap();
    let closed = ["/srv/flatpak", "/var/lib/snapd/snaps", "/usr/share/applications/sub", "/etc/systemd/system.control"];
    closed.iter().for_each(|path| journal::close_fixture(&linux.at(path), 0));
    let found = linux.find();
    closed.iter().for_each(|path| journal::close_fixture(&linux.at(path), 0o755));
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn an_entry_that_is_new_since_the_search_stays() {
    let linux = Linux::new();
    let path = "/home/me/.config/autostart/a.desktop";
    linux.file(path, &starter("/opt/gone/app", ""));
    let clean = |found: &[Finding]| sweep(found, &Journal::at(linux.at("/journal"), true), &Progress::new());
    let found = linux.find();
    // Installed again: the entry is another one, and fine.
    linux.file(path, &starter("/usr/bin/app", ""));
    let report = clean(&found);
    assert!(report.done.is_empty() && report.open.len() == 1 && linux.at(path).exists(), "{report:?}");
}

/// Whatever kind of entry it is: when what it starts is back between search and cleaning, it stays.
#[test]
fn an_entry_whose_program_is_back_stays() {
    let auto = "/home/me/.config/autostart/a.desktop";
    let units = "/home/me/.config/systemd/user";
    let unit = |name: &str| format!("{units}/{name}");
    let menu = "/usr/share/applications/kde/back.desktop";
    let list = "[Default Applications]\na/b=kde-back.desktop\n";
    let timer = "[Timer]\nOnCalendar=daily\n";
    let flatpak = starter("flatpak run org.back.App", "");
    let cases = [
        (auto.to_owned(), starter("/opt/gone/app", ""), "/opt/gone/app"),
        (auto.to_owned(), starter("bare-name", ""), "/usr/bin/bare-name"),
        (auto.to_owned(), flatpak.clone(), "/var/lib/flatpak/app/org.back.App/x"),
        (auto.to_owned(), flatpak, "/home/me/.local/share/flatpak/app/org.back.App/x"),
        (auto.to_owned(), starter("snap run back", ""), "/snap/back/x"),
        ("/home/me/.config/mimeapps.list".to_owned(), list.to_owned(), menu),
        (unit("t.timer"), timer.to_owned(), "/etc/systemd/user/t.service"),
        (unit("t@1.timer"), timer.to_owned(), "/usr/lib/systemd/user/t@.service"),
        (unit("s.service"), service("bare-name"), "/usr/local/bin/bare-name"),
    ];
    for (path, text, back) in cases {
        let linux = Linux::new();
        linux.file(&path, &text);
        let found = linux.find();
        assert_eq!(found.len(), 1, "{path}");
        linux.file(back, &service("/usr/bin/app"));
        let report = sweep(&found, &Journal::at(linux.at("/journal"), true), &Progress::new());
        assert!(report.done.is_empty() && report.open.len() == 1, "{path} for {back}: {report:?}");
        assert_eq!(fs::read_to_string(linux.at(&path)).unwrap(), text);
    }
    // The service has another program by now, and its timer is fine again.
    let linux = Linux::new();
    linux.file(&unit("t.timer"), timer);
    linux.file(&unit("t.service"), &service("/opt/gone/app"));
    let found = linux.find();
    linux.file(&unit("t.service"), &service("/usr/bin/app"));
    let report = sweep(&found, &Journal::at(linux.at("/journal"), true), &Progress::new());
    assert!(report.done.is_empty() && linux.at(&unit("t.timer")).exists(), "{report:?}");
}

/// The command is a link that leads to the new version by now.
#[cfg(unix)]
#[test]
fn a_link_that_leads_to_a_program_again_counts() {
    let linux = Linux::new();
    let path = "/home/me/.config/autostart/a.desktop";
    linux.file(path, &starter("/usr/local/bin/app", ""));
    linux.link("/usr/local/bin/app", "../../../opt/app-1/run");
    let found = linux.find();
    let ours: Vec<_> = found.into_iter().filter(|finding| finding.id == "orphan:autostart").collect();
    assert_eq!(ours.len(), 1);
    // Replaces the link itself.
    linux.file("/usr/local/bin/app", "");
    let report = sweep(&ours, &Journal::at(linux.at("/journal"), true), &Progress::new());
    assert!(report.done.is_empty() && linux.at(path).exists(), "{report:?}");
}

#[test]
fn what_covers_another_entry_stays() {
    let linux = Linux::new();
    let (mine, all) = ("/home/me/.config/autostart", "/etc/xdg/autostart");
    linux.file(&format!("{mine}/a.desktop"), &starter("/opt/gone/app", ""));
    linux.file(&format!("{mine}/off.desktop"), &starter("/opt/gone/app", "X-GNOME-Autostart-enabled=false"));
    linux.file("/usr/share/applications/b.desktop", &starter("app", ""));
    linux.file("/usr/local/share/applications/b.desktop", &starter("/opt/gone/app", ""));
    linux.file("/home/me/.local/share/applications/b.desktop", &starter("/opt/gone/app", "NoDisplay=true"));
    assert_eq!(linux.find().iter().map(|finding| finding.id.as_str()).collect::<Vec<_>>(), ["orphan:autostart"]);
    linux.file(&format!("{all}/a.desktop"), &starter("app", ""));
    assert!(linux.find().is_empty());
}

#[test]
fn scripts_and_the_desktop_count_too() {
    let mut linux = Linux::new();
    for program in ["python3", "java", "bash"] {
        linux.file(&format!("/usr/bin/{program}"), "");
    }
    let menu = |name: &str, exec: &str| {
        linux.file(&format!("/home/me/.local/share/applications/{name}.desktop"), &starter(exec, ""));
    };
    menu("a", "python3 /opt/gone/a.py %U");
    menu("b", "/usr/bin/java -jar /opt/gone/b.jar");
    menu("fine", "bash /usr/bin/app");
    menu("odd", "python3 -m x /opt/gone/c.py");
    menu("text", "bash -c \"/opt/gone/d\"");
    linux.file("/home/me/.config/user-dirs.dirs", "XDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\n");
    linux.file("/home/me/Schreibtisch/e.desktop", &starter("/opt/gone/e", ""));
    linux.file("/home/me/Schreibtisch/deep/f.desktop", &starter("/opt/gone/f", ""));
    linux.file("/etc/cron.d/mine", "1 1 * * * root /usr/bin/python3 /opt/gone/g.py\n");
    linux.answers.push(("/usr/bin/crontab", String::new()));
    assert_eq!(linux.missing("orphan:starters"), ["/opt/gone/a.py", "/opt/gone/b.jar", "/opt/gone/e"]);
    assert_eq!(linux.names("orphan:cron"), ["/etc/cron.d/mine: /opt/gone/g.py"]);
}

#[test]
fn gentoo_is_asked_through_its_own_database() {
    let linux = Linux::bare(&[]);
    fs::create_dir_all(linux.at("/run/systemd/system")).unwrap();
    linux.file("/opt/x", "");
    for name in ["mine", "theirs"] {
        linux.file(&format!("/usr/share/applications/{name}.desktop"), &starter("/opt/gone/app", ""));
    }
    let owned = "dir /usr/share\nobj /usr/share/applications/theirs.desktop 0a1b 123\n";
    linux.file("/var/db/pkg/app-misc/x-1/CONTENTS", owned);
    assert!(linux.find().is_empty(), "a database that does not know emerge is none");
    linux.file("/var/db/pkg/sys-apps/portage-3/CONTENTS", "sym /usr/bin/emerge -> ../lib/x 123\n");
    let found = linux.find();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].parts.len(), 1);
    assert!(found[0].id.starts_with("orphan:starters:all:") && linux.calls.lock().unwrap().is_empty());
}

/// Asks the real package manager, but only reads. Also right for rpm, pacman and xbps: run it in their containers.
#[cfg(target_os = "linux")]
#[test]
fn system_the_package_manager_knows_what_is_its_own() {
    if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
        return;
    }
    let linux = Linux::bare(&[]);
    for manager in ["dpkg-query", "rpm", "pacman", "xbps-query"].map(|name| format!("/usr/bin/{name}")) {
        if Path::new(&manager).exists() {
            linux.file(&manager, "");
        }
    }
    // Gentoo has no program for it, only its database.
    if Path::new("/var/db/pkg").exists() {
        fs::create_dir_all(linux.at("/var/db")).unwrap();
        std::os::unix::fs::symlink("/var/db/pkg", linux.at("/var/db/pkg")).unwrap();
    }
    let host = super::host::Host::open(&linux.cx, linux.dir.path(), &super::packages::call).unwrap().unwrap();
    // One is there but belongs to nobody, the others do not even exist. The last one is no pattern.
    let own = std::env::current_exe().unwrap();
    let strangers = [own.to_str().unwrap(), "/usr/lib/systemd/system/a\\x2db (1).service", "/usr/lib/os-releas?"];
    let start = std::time::Instant::now();
    let files = [strangers.as_slice(), &["/usr/lib/os-release", "/etc/os-release"]].concat();
    let owners = super::packages::ask(&host, &files);
    println!("asked in {:?}", start.elapsed());
    let owned: Vec<_> = files.iter().filter(|file| owners.have(file)).collect();
    assert!(!owned.is_empty() && owned.iter().all(|file| file.ends_with("/os-release")), "{owned:?}");
}
