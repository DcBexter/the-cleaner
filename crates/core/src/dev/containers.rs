//! What Docker and Podman keep: build cache, images nobody uses any more, volumes. They are asked themselves, with a
//! time limit, and only while they run. Nothing here starts them, and nothing here talks to another computer.

use crate::context::{self, Context};
use crate::finding::{Area, Finding, Fixed, Part, Plan, Risk};
use crate::run::{Limits, run};
use crate::text::{Text, t};
use rust_bausteine::files;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// An engine that hangs does not even answer this.
const PING: Duration = Duration::from_secs(5);
/// Docker counts every file in every volume. That takes many seconds, and minutes when the computer is busy.
/// Nobody waits for it, see `scan::LATE`.
const COUNT: Duration = Duration::from_secs(180);

pub(crate) fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
    std::thread::scope(|scope| {
        scope.spawn(|| docker(cx).into_iter().for_each(found));
        scope.spawn(|| podman(cx).into_iter().for_each(found));
    });
}

/// The program. With administrator rights only from folders nobody else can write to.
fn program(cx: &Context, name: &str) -> Option<PathBuf> {
    if !context::is_elevated() {
        return super::versions::program(cx, name);
    }
    let folders: &[&str] = if cfg!(windows) { &[] } else { &["/usr/bin", "/bin"] };
    folders.iter().map(|folder| Path::new(folder).join(name)).find(|program| program.is_file())
}

/// An engine that was found on this computer, with the arguments that lead to it. They stand in front of every question
/// and of every command: which one is meant without them may change between search and cleaning, and a server of
/// somebody else must never be cleaned up from here.
struct Engine {
    name: &'static str,
    program: PathBuf,
    here: Vec<String>,
    /// Set when the user cancels the search. Otherwise every new one would let Docker count once more beside the others.
    stop: Arc<AtomicBool>,
}

impl Engine {
    fn ask(&self, args: &[&str], timeout: Duration) -> Option<String> {
        ask(
            &self.program,
            &self.here.iter().map(String::as_str).chain(args.iter().copied()).collect::<Vec<_>>(),
            timeout,
            &self.stop,
        )
    }

    /// One JSON object per line, or a list of them
    fn list(&self, args: &[&str], timeout: Duration) -> Vec<Value> {
        let text = self.ask(args, timeout).unwrap_or_default();
        serde_json::from_str(&text)
            .unwrap_or_else(|_| text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect())
    }
}

fn ask(program: &Path, args: &[&str], timeout: Duration, stop: &AtomicBool) -> Option<String> {
    let limits = Limits { timeout, max_output: 16 * 1024 * 1024 };
    run(program, args, limits, stop).ok().filter(|out| out.success()).map(|out| out.stdout)
}

/// Only what cannot lead anywhere else. Behind an address like `localhost:2375` may be the tunnel to a server.
fn is_here(host: &str) -> bool {
    host.starts_with("unix:///") || host.starts_with("npipe:////./pipe/")
}

fn docker(cx: &Context) -> Vec<Finding> {
    // The socket alone says nothing: with systemd a question to it starts the engine.
    let engines: &[&str] =
        if cfg!(windows) { &["com.docker.backend", "dockerd"] } else { &["dockerd", "com.docker.backend"] };
    let Some(running) = engines.iter().find(|engine| context::is_running(cx.running(), engine)) else {
        return Vec::new();
    };
    let Some(program) = program(cx, "docker") else { return Vec::new() };
    let host = ask(&program, &["context", "inspect", "--format", "{{.Endpoints.docker.Host}}"], PING, &cx.stop());
    let Some(host) = host.map(|host| host.trim().to_owned()).filter(|host| is_here(host)) else { return Vec::new() };
    let docker = Engine { name: "Docker", program, here: vec!["--host".to_owned(), host], stop: cx.stop() };
    if docker.ask(&["version", "--format", "{{.Server.Version}}"], PING).is_none() {
        return vec![silent(running)];
    }
    // The counting takes the longest by far. Everything else is asked in the meantime.
    let (kept, registry, buildx) = std::thread::scope(|scope| {
        let registry = scope.spawn(|| Registry::ask(&docker));
        let buildx = scope.spawn(|| docker.ask(&["buildx", "version"], PING).is_some());
        let kept = docker.ask(&["system", "df", "--verbose", "--format", "{{json .}}"], COUNT);
        (kept, registry.join().unwrap_or(Registry::Silent), buildx.join().unwrap_or(false))
    });
    let mut kept = kept.and_then(|text| of_docker(&text)).unwrap_or_default();
    if docker.stop.load(Ordering::Relaxed) {
        return Vec::new();
    }
    if !kept.counted {
        // Without the sizes it is quick.
        let list = |kind| docker.list(&[kind, "ls", "--filter", "dangling=true", "--format", "{{json .}}"], PING);
        for image in list("image") {
            kept.nameless += 1;
            kept.nameless_bytes += bytes(text(&image, "Size"));
        }
        kept.volumes = list("volume").iter().map(|v| (text(v, "Name").to_owned(), 0)).collect();
    }
    kept.loaded = registry.loaded(&kept.images);
    // `docker builder` works with the builder that is chosen right now, and that one may be on a server.
    let builder = if buildx {
        vec!["buildx", "--builder", "default", "prune", "--all", "--force"]
    } else {
        vec!["builder", "prune", "--all", "--force"]
    };
    let mut found = findings(&docker, &kept, &builder);
    found.extend((!kept.counted).then(uncounted));
    found
}

/// How Docker tells which images a registry has too. Images that were loaded have the check sum of the registry, those
/// that were built here do not. With the newer way to store images (containerd) all have one, but since version 29.2 the
/// engine tells where they come from.
enum Registry {
    /// The answers of `docker image inspect` for all images
    About(Vec<Value>),
    /// The numbers of the images with a check sum
    Loaded(Vec<String>),
    /// Then nobody can tell.
    Silent,
}

impl Registry {
    fn ask(docker: &Engine) -> Self {
        match docker.ask(&["info", "--format", "{{json .DriverStatus}}"], PING) {
            Some(store) if store.contains("containerd") => {
                let ids = docker.ask(&["image", "ls", "--quiet", "--no-trunc"], PING).unwrap_or_default();
                let ids: Vec<&str> = ids.lines().map(str::trim).filter(|id| is_sound(id)).collect();
                // So many at once, a command line has an end.
                let some = |ids: &[&str]| docker.list(&[&["image", "inspect"], ids].concat(), COUNT);
                Self::About(ids.chunks(200).flat_map(some).collect())
            }
            Some(_) => {
                let images = docker.list(&["image", "ls", "--digests", "--format", "{{json .}}"], PING);
                let loaded = images.iter().filter(|image| !["", "<none>"].contains(&text(image, "Digest")));
                Self::Loaded(loaded.map(|image| text(image, "ID").to_owned()).collect())
            }
            None => Self::Silent,
        }
    }

    fn loaded(self, images: &[Image]) -> Vec<String> {
        match self {
            Self::About(about) => from_registry(&about, images),
            Self::Loaded(loaded) => loaded,
            Self::Silent => Vec::new(),
        }
    }
}

/// It answers, but did not get through with counting. What is missing then is often the largest part of all.
fn uncounted() -> Finding {
    super::hint(
        "image:docker:counting",
        t("Docker zählt noch", "Docker is still counting"),
        t(
            "Docker hat nicht rechtzeitig gesagt, was es belegt. Größen, Build-Zwischenspeicher und Images mit Namen fehlen deshalb in der Liste.",
            "Docker did not say in time how much space it takes. So sizes, the build cache and images with a name are missing in the list.",
        ),
        t(
            "Suchen Sie später noch einmal, wenn der Computer weniger zu tun hat.",
            "Search again later, when the computer has less to do.",
        ),
    )
}

/// It runs and does not answer. Without a word the user would think that there is nothing to clean up.
fn silent(running: &str) -> Finding {
    super::hint(
        "image:docker:silent",
        t("Docker antwortet nicht", "Docker does not answer"),
        t(
            &format!("Docker läuft ({running}), antwortet aber nicht. Was es belegt, lässt sich so nicht sagen."),
            &format!("Docker runs ({running}) but does not answer. So nobody can say how much space it takes."),
        ),
        t("Starten Sie Docker neu, und suchen Sie noch einmal.", "Restart Docker and search again."),
    )
}

fn podman(cx: &Context) -> Vec<Finding> {
    // On Linux nothing runs in the background, asking is enough. On Windows it needs its virtual machine.
    if cfg!(windows) && !["win-sshproxy", "gvproxy"].iter().any(|p| context::is_running(cx.running(), p)) {
        return Vec::new();
    }
    let Some(program) = program(cx, "podman") else { return Vec::new() };
    let mut podman = Engine { name: "Podman", program, here: Vec::new(), stop: cx.stop() };
    podman.here = if cfg!(windows) {
        let connections = podman.list(&["system", "connection", "list", "--format", "json"], PING);
        let machines = podman.list(&["machine", "list", "--format", "json"], PING);
        let Some(here) = own_machine(&connections, &machines) else { return Vec::new() };
        here
    } else {
        match cx.var("CONTAINER_HOST").or_else(|| cx.var("CONTAINER_CONNECTION")) {
            Some(host) if is_here(&host) => vec!["--url".to_owned(), host],
            Some(_) => return Vec::new(),
            // Whatever the settings say, not over the network
            None => vec!["--remote=false".to_owned()],
        }
    };
    let images = podman.list(&["images", "--format", "json"], COUNT);
    let volumes = podman.list(&["volume", "ls", "--filter", "dangling=true", "--format", "json"], COUNT);
    let size = |volume: &Value| {
        // On Windows the place is inside of the virtual machine.
        let place = Path::new(text(volume, "Mountpoint"));
        if cfg!(windows) || !place.is_absolute() { 0 } else { files::measure(place, &podman.stop).bytes }
    };
    let mut kept = of_podman(&images);
    kept.volumes = volumes.iter().map(|v| (text(v, "Name").to_owned(), size(v))).collect();
    // Podman has no list of what it keeps between builds, but on Linux everybody can see the folder. Older ones cannot
    // empty it.
    #[cfg(unix)]
    if podman.ask(&["image", "prune", "--help"], PING).is_some_and(|help| help.contains("--build-cache")) {
        // SAFETY: geteuid takes nothing and cannot fail.
        let name = format!("buildah-cache-{}", unsafe { libc::geteuid() });
        let sum = files::measure(&cx.var("TMPDIR").map_or("/var/tmp".into(), PathBuf::from).join(name), &podman.stop);
        (kept.steps, kept.step_bytes) = (sum.files, sum.bytes);
    }
    findings(&podman, &kept, &["image", "prune", "--force", "--build-cache"])
}

/// The arguments for the default connection of Podman on Windows, when it leads to a virtual machine Podman itself
/// started on this computer. An address with the port of a tunnel to a server looks the same, but no machine has it.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only, but tested everywhere"))]
fn own_machine(connections: &[Value], machines: &[Value]) -> Option<Vec<String>> {
    let chosen = connections.iter().find(|one| one["Default"].as_bool() == Some(true))?;
    let address = text(chosen, "URI").strip_prefix("ssh://")?;
    let port: u64 = address.rsplit('@').next()?.strip_prefix("127.0.0.1:")?.split('/').next()?.parse().ok()?;
    let running =
        |machine: &&Value| machine["Running"].as_bool() == Some(true) && machine["Port"].as_u64() == Some(port);
    machines.iter().find(running)?;
    let mut here = vec!["--url".to_owned(), text(chosen, "URI").to_owned()];
    if let Some(identity) = chosen["Identity"].as_str().filter(|identity| !identity.is_empty()) {
        here.extend(["--identity".to_owned(), identity.to_owned()]);
    }
    Some(here)
}

/// What an engine keeps without anybody using it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Kept {
    /// Docker told the sizes.
    counted: bool,
    steps: u64,
    step_bytes: u64,
    nameless: u64,
    nameless_bytes: u64,
    images: Vec<Image>,
    /// Images that can be loaded again
    loaded: Vec<String>,
    volumes: Vec<(String, u64)>,
}

/// An image with all its names, that no container uses
#[derive(Debug, Default, PartialEq, Eq)]
struct Image {
    id: String,
    names: Vec<String>,
    bytes: u64,
}

/// The answer of `docker system df --verbose --format "{{json .}}"`. Docker writes every number as text.
fn of_docker(answer: &str) -> Option<Kept> {
    let answer: Value = serde_json::from_str(answer.trim()).ok()?;
    let list = |name: &str| answer[name].as_array().cloned().unwrap_or_default();
    let mut kept = Kept { counted: true, ..Kept::default() };
    for step in list("BuildCache") {
        if text(&step, "InUse") != "true" && text(&step, "Shared") != "true" {
            kept.steps += 1;
            kept.step_bytes += bytes(text(&step, "Size"));
        }
    }
    for image in list("Images").iter().filter(|image| text(image, "Containers") == "0") {
        let (id, own) = (text(image, "ID"), bytes(text(image, "UniqueSize")));
        let (repository, tag) = (text(image, "Repository"), text(image, "Tag"));
        match (repository, tag) {
            ("<none>", _) => {
                kept.nameless += 1;
                kept.nameless_bytes += own;
            }
            // Loaded by its check sum. It has no name to remove it by, and `prune` leaves it alone.
            (_, "<none>") => {}
            _ => {
                let name = format!("{repository}:{tag}");
                match kept.images.iter_mut().find(|known| known.id == id) {
                    Some(known) => known.names.push(name),
                    None => kept.images.push(Image { id: id.to_owned(), names: vec![name], bytes: own }),
                }
            }
        }
    }
    for volume in list("Volumes") {
        if text(&volume, "Links") == "0" {
            kept.volumes.push((text(&volume, "Name").to_owned(), bytes(text(&volume, "Size"))));
        }
    }
    Some(kept)
}

/// Those of these images that Docker has loaded or pushed itself, so a registry has them too, by the answer of
/// `docker image inspect`. An older engine says nothing about it, and then nobody can tell.
fn from_registry(about: &[Value], images: &[Image]) -> Vec<String> {
    let bare = |id: &str| id.trim_start_matches("sha256:").to_owned();
    let known = |one: &&Value| one["Identity"]["Pull"].as_array().is_some_and(|all| !all.is_empty());
    let loaded: Vec<String> = about.iter().filter(known).map(|one| bare(text(one, "Id"))).collect();
    // The other lists cut the number short.
    let is_loaded = |image: &&Image| loaded.iter().any(|id| id.starts_with(&bare(&image.id)));
    images.iter().filter(|image| !image.id.is_empty()).filter(is_loaded).map(|image| image.id.clone()).collect()
}

/// The answer of `podman images --format json`
fn of_podman(images: &[Value]) -> Kept {
    let mut kept = Kept { counted: true, ..Kept::default() };
    for image in images.iter().filter(|image| image["Containers"].as_u64().unwrap_or(0) == 0) {
        let names: Vec<String> =
            image["Names"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_owned)).collect();
        let size = image["Size"].as_u64().unwrap_or(0);
        if names.is_empty() {
            kept.nameless += 1;
            kept.nameless_bytes += size;
        } else {
            // What was built here gets this name in front.
            if !names.iter().all(|name| name.starts_with("localhost/")) {
                kept.loaded.push(text(image, "Id").to_owned());
            }
            kept.images.push(Image { id: text(image, "Id").to_owned(), names, bytes: size });
        }
    }
    kept
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

/// `1.84GB`, `512kB`, `0B`. What is no size (`N/A`) counts as nothing.
fn bytes(text: &str) -> u64 {
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    let factor = match unit.trim() {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return 0,
    };
    number.parse::<f64>().map_or(0, |number| (number * factor) as u64)
}

/// A name as the engines allow it. That also keeps out anything that reads like an option.
fn is_sound(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-/:".contains(c))
}

/// `builder`: the arguments that empty the build cache of this engine
fn findings(engine: &Engine, kept: &Kept, builder: &[&str]) -> Vec<Finding> {
    let name = engine.name;
    let make = |id: &str, risk: Risk, title: Text, what: Text, after: Text, args: &[&str]| {
        let args = engine.here.iter().cloned().chain(args.iter().map(|arg| (*arg).to_owned())).collect();
        let plan = Plan::Command(vec![Fixed { program: engine.program.clone(), args, ..Fixed::default() }]);
        let id = format!("image:{}:{id}", name.to_lowercase());
        let mut finding = Finding::new(&id, Area::Developer, risk, title, what, after, plan);
        finding.source = Some(match name {
            "Docker" => "https://docs.docker.com/engine/manage-resources/pruning/".to_owned(),
            _ => "https://docs.podman.io/en/latest/markdown/podman-image-prune.1.html".to_owned(),
        });
        finding
    };
    let mut out = Vec::new();
    if kept.step_bytes > 0 {
        let after = if builder[0] == "image" {
            t(
                "Der nächste Build lädt alles neu. Images ohne Namen gehen dabei mit weg.",
                "The next build loads everything again. Images without a name go along with it.",
            )
        } else {
            t(
                "Der nächste Build rechnet und lädt alles neu.",
                "The next build works everything out and loads it again.",
            )
        };
        let finding = make(
            "build-cache",
            Risk::Costs,
            t(&format!("{name}: Build-Zwischenspeicher"), &format!("{name}: build cache")),
            t("Zwischenschritte früherer Builds.", "Intermediate steps of earlier builds."),
            after,
            builder,
        );
        out.push(finding.measured(kept.step_bytes, kept.steps, Vec::new()));
    }
    if kept.nameless > 0 {
        let finding = make(
            "images",
            Risk::Costs,
            t(&format!("{name}: Images ohne Namen"), &format!("{name}: images without a name")),
            t("Reste, die beim Neubauen von Images übrig bleiben.", "Leftovers from building images again."),
            t(
                "Kein Container benutzt sie. Images mit Namen bleiben.",
                "No container uses them. Images with a name stay.",
            ),
            &["image", "prune", "--force"],
        );
        out.push(finding.measured(kept.nameless_bytes, kept.nameless, Vec::new()));
    }
    for image in kept.images.iter().filter(|image| image.names.iter().all(|name| is_sound(name))) {
        let names = image.names.join(", ");
        let title = t(&format!("{name}: Image {names}"), &format!("{name}: image {names}"));
        let what = t(
            "Kein Container benutzt dieses Image, auch kein angehaltener.",
            "No container uses this image, not even a stopped one.",
        );
        // Without `--force`, so the engine itself refuses when a container has come along meanwhile.
        let args: Vec<&str> = ["image", "rm"].into_iter().chain(image.names.iter().map(String::as_str)).collect();
        let id = format!("image:{}", image.names[0]);
        let finding = if kept.loaded.contains(&image.id) {
            let after = t("Wer es wieder braucht, lädt es neu.", "Whoever needs it again loads it again.");
            make(&id, Risk::Costs, title, what, after, &args)
        } else {
            let after = t(
                "Es wurde wohl hier gebaut. Dann lässt es sich nirgends laden und ist ohne sein Dockerfile endgültig weg.",
                "It was probably built here. Then it cannot be loaded from anywhere, and without its Dockerfile it is gone \
                 for good.",
            );
            make(&id, Risk::Touchy, title, what, after, &args)
        };
        out.push(finding.measured(image.bytes, 1, vec![Part::new(names, image.bytes)]));
    }
    for (volume, bytes) in kept.volumes.iter().filter(|(volume, _)| is_sound(volume)) {
        let short = if volume.len() == 64 { &volume[..12] } else { volume };
        let finding = make(
            &format!("volume:{volume}"),
            Risk::Touchy,
            t(&format!("{name}: Daten von „{short}“"), &format!("{name}: data of “{short}”")),
            if kept.counted {
                t(
                    "Ein Volume, das gerade zu keinem Container gehört. Darin können Datenbanken und eigene Dateien liegen.",
                    "A volume that belongs to no container right now. It may hold databases and files of your own.",
                )
            } else {
                t(
                    "Ein Volume, das gerade zu keinem Container gehört. Größe unbekannt. Darin können Datenbanken und eigene Dateien liegen.",
                    "A volume that belongs to no container right now. Its size is unknown. It may hold databases and files of your own.",
                )
            },
            t("Der Inhalt ist endgültig weg.", "Its content is gone for good."),
            &["volume", "rm", volume],
        );
        out.push(finding.measured(*bytes, 1, vec![Part::new(volume.clone(), *bytes)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"BuildCache":[
        {"ID":"a","InUse":"false","Shared":"false","Size":"1.5GB"},
        {"ID":"b","InUse":"true","Shared":"false","Size":"9GB"},
        {"ID":"c","InUse":"false","Shared":"true","Size":"9GB"}],
      "Containers":[],
      "Images":[
        {"ID":"1","Repository":"<none>","Tag":"<none>","Containers":"0","Size":"900MB","SharedSize":"600MB","UniqueSize":"300MB"},
        {"ID":"2","Repository":"<none>","Tag":"<none>","Containers":"1","Size":"1GB","UniqueSize":"1GB"},
        {"ID":"3","Repository":"postgres","Tag":"18","Containers":"0","Size":"500MB","UniqueSize":"500MB"},
        {"ID":"3","Repository":"postgres","Tag":"latest","Containers":"0","Size":"500MB","UniqueSize":"500MB"},
        {"ID":"4","Repository":"shop","Tag":"dev","Containers":"0","Size":"2GB","UniqueSize":"2GB"},
        {"ID":"5","Repository":"redis","Tag":"<none>","Containers":"0","Size":"2GB","UniqueSize":"2GB"},
        {"ID":"6","Repository":"nginx","Tag":"1","Containers":"2","Size":"2GB","UniqueSize":"2GB"},
        {"ID":"7","Repository":"old","Tag":"1","Containers":"N/A","Size":"2GB","UniqueSize":"2GB"}],
      "Volumes":[
        {"Name":"shop_data","Links":"0","Size":"48.2MB"},
        {"Name":"used","Links":"1","Size":"1GB"},
        {"Name":"--all","Links":"0","Size":"1GB"}]}"#;

    #[test]
    fn only_what_nobody_uses_is_offered_and_every_command_names_its_engine() {
        let kept = Kept { loaded: vec!["3".into()], ..of_docker(ANSWER).unwrap() };
        let host = ["--host", "unix:///run/docker.sock"];
        let here = host.map(str::to_owned).into();
        let engine = Engine { name: "Docker", program: "/usr/bin/docker".into(), here, stop: Arc::default() };
        let found = findings(&engine, &kept, &["builder", "prune", "--all", "--force"]);
        let rows: Vec<_> = found.iter().map(|f| (f.id.as_str(), f.risk, f.bytes, f.count)).collect();
        assert_eq!(
            rows,
            [
                ("image:docker:build-cache", Risk::Costs, 1_500_000_000, 1),
                ("image:docker:images", Risk::Costs, 300_000_000, 1),
                ("image:docker:image:postgres:18", Risk::Costs, 500_000_000, 1),
                ("image:docker:image:shop:dev", Risk::Touchy, 2_000_000_000, 1),
                ("image:docker:volume:shop_data", Risk::Touchy, 48_200_000, 1),
            ]
        );
        for finding in &found {
            let Plan::Command(list) = &finding.plan else { panic!("a command") };
            // The context may change between search and cleaning. The address does not.
            assert_eq!(list[0].args[..2], host, "{}", finding.id);
            assert!(!finding.ticked && !list[0].args.iter().any(|arg| arg == "used" || arg == "nginx:1"));
        }
        let Plan::Command(list) = &found[2].plan else { panic!("a command") };
        assert_eq!(list[0].args[2..], ["image", "rm", "postgres:18", "postgres:latest"], "with all its names");
        assert_eq!(of_docker("Cannot connect"), None);
    }

    #[test]
    fn the_newer_store_says_which_images_were_loaded() {
        // As version 29.10 answers. The last one was built here and pushed: it can be loaded again.
        let about = r#"[{"Id":"sha256:aa11","Identity":{"Pull":[{"Repository":"docker.io/library/redis"}]}},
            {"Id":"sha256:bb22","RepoDigests":["shop@sha256:bb22"],"Identity":{"Build":[{"Ref":"x"}]}},
            {"Id":"sha256:cc33","RepoDigests":["old@sha256:cc33"]},
            {"Id":"sha256:dd44","Identity":{"Pull":[{"Repository":"me/app"}],"Build":[{"Ref":"y"}]}}]"#;
        let about: Vec<Value> = serde_json::from_str(about).unwrap();
        let image = |id: &str| Image { id: id.to_owned(), ..Image::default() };
        let images = ["aa1", "sha256:bb22", "cc33", "sha256:dd44", ""].map(image);
        assert_eq!(from_registry(&about, &images), ["aa1", "sha256:dd44"]);
    }

    #[test]
    fn podman_tells_what_was_built_here_by_its_name() {
        let answer = r#"[{"Id":"1","Names":["docker.io/library/alpine:3"],"Size":10,"Containers":0},
            {"Id":"2","Names":["localhost/app:dev"],"Size":20,"Containers":0},
            {"Id":"3","Size":30,"Containers":0},{"Id":"4","Names":["quay.io/x:1"],"Size":40,"Containers":1}]"#;
        let kept = of_podman(&serde_json::from_str::<Vec<Value>>(answer).unwrap());
        assert_eq!((kept.nameless, kept.nameless_bytes, kept.loaded.as_slice()), (1, 30, &["1".to_owned()][..]));
        assert_eq!(kept.images.iter().map(|image| image.id.as_str()).collect::<Vec<_>>(), ["1", "2"]);
    }

    #[test]
    fn another_computer_is_never_cleaned_up() {
        assert!(is_here("unix:///run/docker.sock") && is_here("npipe:////./pipe/docker_engine"));
        for host in [
            "ssh://user@server",
            "tcp://10.0.0.4:2375",
            "tcp://localhost:2375",
            "tcp://127.0.0.1:2375",
            "npipe:////server/pipe/docker_engine",
            "",
        ] {
            assert!(!is_here(host), "{host}");
        }
        let json = |text: &str| serde_json::from_str::<Vec<Value>>(text).unwrap();
        let chosen =
            r#"[{"Name":"a","URI":"ssh://core@127.0.0.1:50412/run/podman.sock","Identity":"C:/k","Default":true}]"#;
        let mine = json(r#"[{"Name":"a","Running":true,"Port":50412}]"#);
        let expected = ["--url", "ssh://core@127.0.0.1:50412/run/podman.sock", "--identity", "C:/k"];
        assert_eq!(own_machine(&json(chosen), &mine), Some(expected.map(str::to_owned).to_vec()));
        for (chosen, machines) in [
            (chosen, r#"[{"Running":true,"Port":1}]"#),
            (chosen, r#"[{"Running":false,"Port":50412}]"#),
            (r#"[{"URI":"ssh://core@server:50412/x","Default":true}]"#, r#"[{"Running":true,"Port":50412}]"#),
        ] {
            assert_eq!(own_machine(&json(chosen), &json(machines)), None, "a tunnel or a server");
        }
    }

    #[test]
    fn an_engine_that_hangs_is_not_passed_over() {
        let finding = silent("dockerd");
        assert!(!finding.ticked && finding.bytes == 0 && finding.what.de.contains("antwortet aber nicht"));
        assert_eq!(finding.plan, Plan::Command(Vec::new()));
    }

    /// Without a word nobody would know that the largest part is missing.
    #[test]
    fn what_docker_did_not_count_is_said() {
        let engine = Engine { name: "Docker", program: "/d".into(), here: Vec::new(), stop: Arc::default() };
        let kept = Kept { volumes: vec![("data".into(), 0)], ..Kept::default() };
        let found = findings(&engine, &kept, &["builder"]);
        assert!(found.len() == 1 && found[0].what.de.contains("Größe unbekannt"), "{found:#?}");
        let hint = uncounted();
        assert!(
            !hint.ticked && hint.what.de.contains("Build-Zwischenspeicher") && hint.plan == Plan::Command(Vec::new())
        );
    }

    #[test]
    fn sizes_are_read_as_docker_writes_them() {
        assert_eq!([bytes("0B"), bytes("512kB"), bytes("1.84GB"), bytes("N/A")], [0, 512_000, 1_840_000_000, 0]);
    }

    /// Only on the machines of GitHub, where real engines run: do they still answer the way it is read here, and do they
    /// understand every command? What is deleted there was made here.
    #[test]
    fn system_the_engines_answer_as_expected() {
        if std::env::var("CLEANER_SYSTEM_TESTS").is_err() || cfg!(windows) {
            return;
        }
        for name in ["docker", "podman"] {
            let program = Path::new("/usr/bin").join(name);
            let stop = AtomicBool::new(false);
            let ask = |args: &[&str]| ask(&program, args, COUNT, &stop).unwrap_or_else(|| panic!("{name} {}", args[0]));
            let dir = tempfile::tempdir().unwrap();
            crate::journal::write_fixture(&dir.path().join("Dockerfile"), "FROM scratch\nCOPY Dockerfile /\n");
            let (volume, folder) = (ask(&["volume", "create"]), dir.path().to_str().unwrap());
            ask(&["build", "--tag", "cleaner-test:1", folder]);
            let cx = Context::new();
            let found = || if name == "docker" { docker(&cx) } else { podman(&cx) };
            let of = |found: Vec<Finding>, end: &str| found.into_iter().find(|finding| finding.id.ends_with(end));
            let tag = if name == "docker" { "image:cleaner-test:1" } else { "image:localhost/cleaner-test:1" };
            for end in [tag, &format!("volume:{}", volume.trim())] {
                let finding = of(found(), end).unwrap_or_else(|| panic!("{name}: nothing for {end}"));
                assert_eq!(finding.risk, Risk::Touchy, "built here, or data");
                let Plan::Command(list) = &finding.plan else { panic!("a command") };
                ask(&list[0].args.iter().map(String::as_str).collect::<Vec<_>>());
                assert!(of(found(), end).is_none(), "{name}: {end} is still there");
            }
            // The build left something behind that only the engine knows.
            for finding in found().iter().filter(|finding| finding.id.ends_with("build-cache")) {
                let Plan::Command(list) = &finding.plan else { panic!("a command") };
                ask(&list[0].args.iter().map(String::as_str).collect::<Vec<_>>());
            }
        }
    }
}
