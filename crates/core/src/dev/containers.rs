//! What Docker and Podman keep: build cache, images nobody uses any more, volumes. They are asked themselves, with a
//! time limit, and only while they run. Nothing here starts them, and nothing here talks to another computer.

use crate::context::{self, Context};
use crate::finding::{Area, Finding, Fixed, Part, Plan, Risk};
use crate::run::{Limits, run};
use crate::text::{Text, t};
use rust_bausteine::files;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// An engine that hangs does not even answer this.
const PING: Duration = Duration::from_secs(5);
/// Docker counts every file in every volume.
const COUNT: Duration = Duration::from_secs(30);

pub(super) fn find(cx: &Context, found: &(dyn Fn(Finding) + Sync)) {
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

fn ask(program: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let limits = Limits { timeout, max_output: 16 * 1024 * 1024 };
    run(program, args, limits, &AtomicBool::new(false)).ok().filter(|out| out.success()).map(|out| out.stdout)
}

/// Somebody else's server must never be cleaned up from here.
fn is_here(host: &str) -> bool {
    let host = host.trim();
    host.starts_with("unix://")
        || host.starts_with("npipe:////./pipe/")
        || host.split_once("://").is_some_and(|(_, rest)| {
            let address = rest.rsplit('@').next().unwrap_or(rest);
            ["127.0.0.1:", "localhost:", "[::1]:"].iter().any(|own| address.starts_with(own))
        })
}

fn docker(cx: &Context) -> Vec<Finding> {
    // The socket alone says nothing: with systemd a question to it starts the engine.
    let engines: &[&str] =
        if cfg!(windows) { &["com.docker.backend", "dockerd"] } else { &["dockerd", "com.docker.backend"] };
    if !engines.iter().any(|engine| context::is_running(cx.running(), engine)) {
        return Vec::new();
    }
    let Some(docker) = program(cx, "docker") else { return Vec::new() };
    let host = ask(&docker, &["context", "inspect", "--format", "{{.Endpoints.docker.Host}}"], PING);
    if !host.is_some_and(|host| is_here(&host))
        || ask(&docker, &["version", "--format", "{{.Server.Version}}"], PING).is_none()
    {
        return Vec::new();
    }
    let mut kept = ask(&docker, &["system", "df", "--verbose", "--format", "{{json .}}"], COUNT)
        .and_then(|text| of_docker(&text))
        .unwrap_or_default();
    if !kept.counted {
        // Without the sizes it is quick.
        let list = |kind: &str| {
            let args = [kind, "ls", "--filter", "dangling=true", "--format", "{{json .}}"];
            let text = ask(&docker, &args, PING).unwrap_or_default();
            text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).collect::<Vec<_>>()
        };
        for image in list("image") {
            kept.images += 1;
            kept.image_bytes += bytes(text(&image, "Size"));
        }
        kept.volumes = list("volume").iter().map(|v| (text(v, "Name").to_owned(), 0)).collect();
    }
    findings("Docker", &docker, &kept)
}

fn podman(cx: &Context) -> Vec<Finding> {
    // On Linux nothing runs in the background, asking is enough. On Windows it needs its virtual machine.
    if cfg!(windows) && !["win-sshproxy", "gvproxy"].iter().any(|p| context::is_running(cx.running(), p)) {
        return Vec::new();
    }
    let Some(podman) = program(cx, "podman") else { return Vec::new() };
    let json = |args: &[&str]| {
        let text = ask(&podman, &[args, &["--format", "json"]].concat(), COUNT).unwrap_or_default();
        serde_json::from_str::<Vec<Value>>(&text).unwrap_or_default()
    };
    let here = match cx.var("CONTAINER_HOST") {
        Some(host) => is_here(&host),
        None if cfg!(windows) => {
            let all = json(&["system", "connection", "list"]);
            all.iter().any(|one| one["Default"].as_bool() == Some(true) && is_here(text(one, "URI")))
        }
        None => true,
    };
    if !here {
        return Vec::new();
    }
    let images = json(&["images", "--filter", "dangling=true"]);
    let volumes = json(&["volume", "ls", "--filter", "dangling=true"]);
    let size = |volume: &Value| {
        // On Windows the place is inside of the virtual machine.
        let place = Path::new(text(volume, "Mountpoint"));
        if cfg!(windows) || !place.is_absolute() { 0 } else { files::measure(place, &AtomicBool::new(false)).bytes }
    };
    let kept = Kept {
        counted: true,
        images: images.len() as u64,
        image_bytes: images.iter().filter_map(|image| image["Size"].as_u64()).sum(),
        volumes: volumes.iter().map(|v| (text(v, "Name").to_owned(), size(v))).collect(),
        ..Kept::default()
    };
    findings("Podman", &podman, &kept)
}

/// What an engine keeps without anybody using it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Kept {
    /// Docker told the sizes.
    counted: bool,
    steps: u64,
    step_bytes: u64,
    images: u64,
    image_bytes: u64,
    volumes: Vec<(String, u64)>,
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
    for image in list("Images") {
        let nameless = text(&image, "Repository") == "<none>" && text(&image, "Tag") == "<none>";
        if nameless && text(&image, "Containers") == "0" {
            kept.images += 1;
            kept.image_bytes += bytes(text(&image, "UniqueSize"));
        }
    }
    for volume in list("Volumes") {
        if text(&volume, "Links") == "0" {
            kept.volumes.push((text(&volume, "Name").to_owned(), bytes(text(&volume, "Size"))));
        }
    }
    Some(kept)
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

fn findings(engine: &str, program: &Path, kept: &Kept) -> Vec<Finding> {
    let make = |id: &str, risk: Risk, title: Text, what: Text, after: Text, args: &[&str]| {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        let plan = Plan::Command(vec![Fixed { program: program.to_owned(), args, interactive: false }]);
        let id = format!("image:{}:{id}", engine.to_lowercase());
        let mut finding = Finding::new(&id, Area::Developer, risk, title, what, after, plan);
        finding.source = Some(match engine {
            "Docker" => "https://docs.docker.com/engine/manage-resources/pruning/".to_owned(),
            _ => "https://docs.podman.io/en/latest/markdown/podman-system-prune.1.html".to_owned(),
        });
        finding
    };
    let mut out = Vec::new();
    if kept.step_bytes > 0 {
        let finding = make(
            "build-cache",
            Risk::Costs,
            t(&format!("{engine}: Build-Zwischenspeicher"), &format!("{engine}: build cache")),
            t("Zwischenschritte früherer Builds.", "Intermediate steps of earlier builds."),
            t(
                "Der nächste Build rechnet und lädt alles neu.",
                "The next build works everything out and loads it again.",
            ),
            &["builder", "prune", "--all", "--force"],
        );
        out.push(finding.measured(kept.step_bytes, kept.steps, Vec::new()));
    }
    if kept.images > 0 {
        let finding = make(
            "images",
            Risk::Costs,
            t(&format!("{engine}: Images ohne Namen"), &format!("{engine}: images without a name")),
            t("Reste, die beim Neubauen von Images übrig bleiben.", "Leftovers from building images again."),
            t(
                "Kein Container benutzt sie. Images mit Namen bleiben.",
                "No container uses them. Images with a name stay.",
            ),
            &["image", "prune", "--force"],
        );
        out.push(finding.measured(kept.image_bytes, kept.images, Vec::new()));
    }
    for (name, bytes) in &kept.volumes {
        // As Docker checks it. It also keeps out anything that reads like an option.
        let sound = name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
        if !sound {
            continue;
        }
        let short = if name.len() == 64 { &name[..12] } else { name };
        let finding = make(
            &format!("volume:{name}"),
            Risk::Touchy,
            t(&format!("{engine}: Daten von „{short}“"), &format!("{engine}: data of “{short}”")),
            t(
                "Ein Volume, das gerade zu keinem Container gehört. Darin können Datenbanken und eigene Dateien liegen.",
                "A volume that belongs to no container right now. It may hold databases and files of your own.",
            ),
            t("Der Inhalt ist endgültig weg.", "Its content is gone for good."),
            &["volume", "rm", name],
        );
        out.push(finding.measured(*bytes, 1, vec![Part { name: name.clone(), bytes: *bytes }]));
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
        {"Repository":"<none>","Tag":"<none>","Containers":"0","Size":"900MB","SharedSize":"600MB","UniqueSize":"300MB"},
        {"Repository":"<none>","Tag":"<none>","Containers":"1","Size":"1GB","UniqueSize":"1GB"},
        {"Repository":"postgres","Tag":"18","Containers":"0","Size":"500MB","UniqueSize":"500MB"}],
      "Volumes":[
        {"Name":"shop_data","Links":"0","Size":"48.2MB"},
        {"Name":"used","Links":"1","Size":"1GB"},
        {"Name":"--all","Links":"0","Size":"1GB"}]}"#;

    #[test]
    fn only_what_nobody_uses_is_offered_and_every_volume_by_itself() {
        let kept = of_docker(ANSWER).unwrap();
        let found = findings("Docker", Path::new("/usr/bin/docker"), &kept);
        let rows: Vec<_> = found.iter().map(|f| (f.id.as_str(), f.risk, f.bytes, f.count, f.ticked)).collect();
        assert_eq!(
            rows,
            [
                ("image:docker:build-cache", Risk::Costs, 1_500_000_000, 1, false),
                ("image:docker:images", Risk::Costs, 300_000_000, 1, false),
                ("image:docker:volume:shop_data", Risk::Touchy, 48_200_000, 1, false),
            ]
        );
        let Plan::Command(list) = &found[2].plan else { panic!("a command") };
        assert_eq!(list[0].args, ["volume", "rm", "shop_data"]);
        assert_eq!(of_docker("Cannot connect"), None);
    }

    #[test]
    fn another_computer_is_never_cleaned_up() {
        for host in [
            "unix:///run/docker.sock",
            "npipe:////./pipe/docker_engine\n",
            "tcp://127.0.0.1:2375",
            "ssh://user@127.0.0.1:50412/run/x",
        ] {
            assert!(is_here(host), "{host}");
        }
        for host in [
            "ssh://user@server",
            "tcp://10.0.0.4:2375",
            "npipe:////server/pipe/docker_engine",
            "tcp://localhost.example:1",
            "",
        ] {
            assert!(!is_here(host), "{host}");
        }
    }

    #[test]
    fn sizes_are_read_as_docker_writes_them() {
        assert_eq!([bytes("0B"), bytes("512kB"), bytes("1.84GB"), bytes("N/A")], [0, 512_000, 1_840_000_000, 0]);
    }

    /// Only on the machines of GitHub, where a real Docker runs: does it still answer the way it is read here?
    #[test]
    fn system_docker_answers_as_expected() {
        if std::env::var("CLEANER_SYSTEM_TESTS").is_err() || cfg!(windows) {
            return;
        }
        let docker = Path::new("/usr/bin/docker");
        let volume = ask(docker, &["volume", "create"], PING).expect("a volume");
        let answer = ask(docker, &["system", "df", "--verbose", "--format", "{{json .}}"], COUNT).expect("an answer");
        let kept = of_docker(&answer).expect("readable");
        let known = kept.volumes.iter().any(|(name, _)| name == volume.trim());
        ask(docker, &["volume", "rm", volume.trim()], PING);
        assert!(known, "{answer}");
    }
}
