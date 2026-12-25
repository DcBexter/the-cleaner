//! What we know about programs that came with the computer, and about those that have to stay: `rules/preinstalled.toml`.

use super::Kind;
use crate::finding::wildcard;
use crate::text::{Text, t};
use serde::Deserialize;
use std::sync::OnceLock;

const FILE: &str = include_str!("../../../../rules/preinstalled.toml");

#[derive(Default, Deserialize)]
#[serde(default)]
struct Known {
    app: Vec<App>,
    needed: Vec<Needed>,
}

#[derive(Deserialize)]
struct App {
    #[serde(rename = "match")]
    names: Vec<String>,
    kind: String,
    without: [String; 2],
    /// It does not come with the computer, only the sentence counts.
    #[serde(default)]
    #[cfg_attr(unix, allow(dead_code, reason = "Linux sees from the date what came with the system"))]
    own: bool,
}

#[derive(Deserialize)]
struct Needed {
    #[serde(rename = "match")]
    names: Vec<String>,
    kind: String,
    why: [String; 2],
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    // A test reads the file, so it can only be fine here.
    KNOWN.get_or_init(|| toml::from_str(FILE).unwrap_or_default())
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Setup | Kind::Msi => "setup",
        Kind::Store => "store",
        Kind::Package => "package",
        Kind::Snap => "snap",
        // Nothing comes with the computer this way.
        Kind::Flatpak | Kind::AppImage => "",
    }
}

fn hit(names: &[String], name: &str) -> bool {
    names
        .iter()
        .any(|pattern| pattern.eq_ignore_ascii_case(name) || (pattern.contains(['*', '?']) && wildcard(pattern, name)))
}

fn app(kind: Kind, name: &str) -> Option<&'static App> {
    known().app.iter().find(|app| app.kind == kind_name(kind) && hit(&app.names, name))
}

/// One sentence: what is missing without it. `None` when we know nothing about it.
pub fn without(kind: Kind, name: &str) -> Option<Text> {
    app(kind, name).map(|app| t(&app.without[0], &app.without[1]))
}

/// Did it come with the computer?
#[cfg(windows)]
pub fn came_along(kind: Kind, name: &str) -> bool {
    app(kind, name).is_some_and(|app| !app.own)
}

/// Why it has to stay, `None` when it may go.
pub fn needed(kind: Kind, name: &str) -> Option<Text> {
    let entry = known().needed.iter().find(|entry| entry.kind == kind_name(kind) && hit(&entry.names, name))?;
    Some(t(&entry.why[0], &entry.why[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_read_and_what_windows_needs_is_never_offered() {
        let file: Known = toml::from_str(FILE).expect("rules/preinstalled.toml");
        assert!(file.app.len() > 50 && file.needed.len() > 10);
        for name in [
            "Microsoft.WindowsStore",
            "Microsoft.DesktopAppInstaller",
            "Microsoft.VCLibs.140.00.UWPDesktop",
            "Microsoft.WebMediaExtensions",
            "Microsoft.SecHealthUI",
            "Microsoft.WindowsAppRuntime.1.8",
        ] {
            assert!(needed(Kind::Store, name).is_some(), "{name}");
        }
        assert!(needed(Kind::Setup, "Microsoft Visual C++ 2013 Redistributable (x64) - 12.0.30501").is_some());
        for name in ["bash", "zsh", "fish", "systemd", "NetworkManager", "kernel-core", "gdm3"] {
            assert!(needed(Kind::Package, name).is_some(), "{name}");
        }
        for name in ["linux6.12", "linux-cachyos", "linux-xanmod-x64v3", "linux-lowlatency"] {
            assert!(needed(Kind::Package, name).is_some(), "{name}");
        }
        assert!(needed(Kind::Package, "linuxdoc-tools").is_none());
        for name in
            ["NVIDIA HD Audio Driver 1.4.6.6", "Focusrite Audio Drivers 4.150.0.432", "Corsair iCUE 5 VHID Drivers v3"]
        {
            assert!(needed(Kind::Setup, name).is_some(), "{name}");
        }
        assert!(needed(Kind::Setup, "Display Driver Uninstaller").is_none());
        assert!(needed(Kind::Store, "Microsoft.BingWeather").is_none());
        assert!(without(Kind::Store, "microsoft.bingweather").is_some());
        assert!(without(Kind::Store, "Foo.Bar").is_none() && needed(Kind::Package, "gimp").is_none());
    }

    /// It breaks a lot, but it did not come with the computer.
    #[cfg(windows)]
    #[test]
    fn what_the_user_installed_is_not_called_preinstalled() {
        let wsl = "MicrosoftCorporationII.WindowsSubsystemForLinux";
        assert!(without(Kind::Store, wsl).is_some() && !came_along(Kind::Store, wsl));
        assert!(came_along(Kind::Store, "microsoft.bingweather"));
    }

    /// `needed` wins, so an entry in both lists would never be offered. Then the first list is wrong.
    #[test]
    fn nothing_is_in_both_lists() {
        for app in &known().app {
            for name in app.names.iter().filter(|name| !name.contains(['*', '?'])) {
                let both = known().needed.iter().any(|entry| entry.kind == app.kind && hit(&entry.names, name));
                assert!(!both, "{name}");
            }
        }
    }
}
