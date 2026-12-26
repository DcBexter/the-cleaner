//! What projects say about the versions they need: the value of a key in all the formats these files have, and where
//! that value only names another one (`libs.versions.java.get()`), the one it names.

use super::git;
use super::paths::{is_local, is_toml, read};
use crate::context::Context;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What the walk over the drives saw of the projects.
#[derive(Default)]
pub(super) struct Pins {
    /// Files that may name a version of a tool
    pub files: Vec<PathBuf>,
    /// Folders nobody let us look into. There may be projects in them.
    pub denied: Vec<PathBuf>,
    /// Folders with a version control, and the build folders in them that have a finding of their own
    pub repositories: Vec<PathBuf>,
    pub built: Vec<PathBuf>,
}

/// What a file says about a tool. `None` when the file is there but cannot be read: then nobody knows.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Named {
    pub value: Option<String>,
    pub file: PathBuf,
}

/// Files that were read already: a `package.json` is asked for several tools.
#[derive(Default)]
pub(super) struct Texts {
    read: RefCell<HashMap<PathBuf, Result<Rc<str>, io::ErrorKind>>>,
}

/// References lead to references, but not for ever.
const STEPS: u32 = 4;

impl Texts {
    pub fn get(&self, path: &Path) -> Result<Rc<str>, io::ErrorKind> {
        let mut known = self.read.borrow_mut();
        let read = || read(path).map(Into::into).map_err(|e| e.kind());
        known.entry(path.to_path_buf()).or_insert_with(read).clone()
    }

    pub fn values(&self, cx: &Context, path: &Path, wanted: Option<&str>) -> Vec<Named> {
        let named = |value| Named { value, file: path.to_path_buf() };
        match self.get(path) {
            Ok(text) => {
                let found = values(&text, is_toml(path), wanted);
                found
                    .into_iter()
                    .flat_map(|value| self.follow(cx, path, value, STEPS))
                    .map(|v| named(Some(v)))
                    .collect()
            }
            Err(io::ErrorKind::NotFound) => Vec::new(),
            Err(_) => vec![named(None)],
        }
    }

    /// In Gradle a version often stands somewhere else. This looks there, from the folder of the file up to the top of the
    /// repository. What leads nowhere comes back as it is.
    fn follow(&self, cx: &Context, file: &Path, value: String, steps: u32) -> Vec<String> {
        let gradle = file.file_name().is_some_and(|name| name.to_string_lossy().contains("gradle"));
        let name = if gradle && steps > 0 { reference(&value) } else { None };
        let Some(name) = name else { return vec![value] };
        let mut above = Vec::new();
        for folder in file.ancestors().skip(1).take(8) {
            above.push(folder);
            if git::is_root(cx, folder) {
                break;
            }
        }
        if let Some(name) = name.strip_prefix("flutter.") {
            return self.of_flutter(cx, &above, name).unwrap_or(vec![value]);
        }
        let catalog = name.split_once("versions.").map(|(_, key)| key);
        for folder in above {
            let found: Vec<String> = match catalog {
                Some(key) => self.in_catalog(&folder.join("gradle/libs.versions.toml"), key),
                None => {
                    let files =
                        ["build.gradle", "build.gradle.kts", "gradle.properties", "versions.gradle", "config.gradle"];
                    let code = ["kotlin", "java"].map(|language| format!("buildSrc/src/main/{language}/Versions.kt"));
                    let files = files
                        .into_iter()
                        .map(str::to_owned)
                        .chain(code)
                        .filter_map(|file| self.get(&folder.join(file)).ok());
                    let names = [name.clone(), format!("ext.{name}")];
                    files
                        .flat_map(|text| {
                            names.iter().flat_map(|name| values(&text, false, Some(name))).collect::<Vec<_>>()
                        })
                        .filter(|other| *other != value)
                        .collect()
                }
            };
            // The place that asks for the name has it too, but no value.
            let says = |value: &String| value.contains(|c: char| c.is_ascii_digit()) || reference(value).is_some();
            let found: Vec<String> = found.into_iter().filter(says).collect();
            if !found.is_empty() {
                return found.into_iter().flat_map(|value| self.follow(cx, file, value, steps - 1)).collect();
            }
        }
        vec![value]
    }

    /// `compileSdk = "35"` in `[versions]`. In Kotlin `-` and `_` of the name are written as dots.
    fn in_catalog(&self, file: &Path, key: &str) -> Vec<String> {
        let plain = |name: &str| name.replace(['-', '_'], ".").to_lowercase();
        let tree = self.get(file).ok().and_then(|text| toml::from_str::<serde_json::Value>(&text).ok());
        let Some(serde_json::Value::Object(versions)) = tree.as_ref().map(|tree| &tree["versions"]) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        versions.iter().filter(|(name, _)| plain(name) == plain(key)).for_each(|(_, v)| reach(v, &[], &mut found));
        found
    }

    /// The usual versions of a Flutter project stand in Flutter itself. Without Flutter nothing here is built with it, so
    /// nothing is needed. `None` when it is there and says nothing.
    fn of_flutter(&self, cx: &Context, above: &[&Path], name: &str) -> Option<Vec<String>> {
        let own = above.iter().find_map(|folder| {
            let text = self.get(&folder.join("local.properties")).ok()?;
            values(&text, false, Some("flutter.sdk"))
                .pop()
                .map(|sdk| PathBuf::from(sdk.replace("\\\\", "\\").replace("\\:", ":")))
        });
        let path = cx.var("PATH").unwrap_or_default();
        let known = std::env::split_paths(&path).filter(|bin| bin.ends_with("flutter/bin"));
        let known =
            known.filter_map(|bin| Some(bin.parent()?.to_path_buf())).chain(cx.var("FLUTTER_ROOT").map(PathBuf::from));
        let Some(sdk) = own.into_iter().chain(known).find(|sdk| is_local(sdk) && sdk.is_dir()) else {
            return Some(Vec::new());
        };
        let files = ["src/main/kotlin/FlutterExtension.kt", "src/main/groovy/flutter.groovy", "flutter.gradle"];
        let texts = files.iter().filter_map(|f| self.get(&sdk.join("packages/flutter_tools/gradle").join(f)).ok());
        let found: Vec<String> = texts.flat_map(|text| values(&text, false, Some(name))).collect();
        (!found.is_empty()).then_some(found)
    }
}

/// The name in a value that is no version: `libs.versions.java` in `rootProject.libs.versions.java.get().toInt())`,
/// `compileSdk` in `(findProperty("compileSdk") as String)`.
fn reference(value: &str) -> Option<String> {
    let catalog = value.contains("versions.");
    if !catalog && value.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    // Methods, and the words around them
    let noise =
        ["get", "toInt", "toInteger", "asInt", "as", "String", "Integer", "Int", "rootProject", "project", "ext"];
    let noise = |part: &&str| !noise.contains(part) && !["extra", "providers", "Versions", "Config"].contains(part);
    let words = value.split(|c: char| !c.is_ascii_alphanumeric() && !"._-".contains(c));
    let mut names =
        words.map(|word| word.split('.').filter(noise).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("."));
    let asks = ["findProperty", "property", "gradleProperty", "safeExtGet", "of", "getInteger", "parseInt"];
    names.find(|name| name.starts_with(|c: char| c.is_ascii_alphabetic()) && !asks.contains(&name.as_str()))
}

/// What a file says about a key. JSON and TOML by its path (`tools.node`), everything else by the word before the value.
/// Without a key every line that is no comment.
pub(super) fn values(text: &str, is_toml: bool, wanted: Option<&str>) -> Vec<String> {
    let text = text.trim_start_matches('\u{feff}');
    let Some(wanted) = wanted else {
        let mut lines =
            text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with(['#', '/'])).peekable();
        // `rust-toolchain` without an ending may be written like the one with `.toml`.
        if lines.peek().is_some_and(|line| line.starts_with('[')) {
            return values(text, true, Some("toolchain.channel"));
        }
        return lines.map(str::to_owned).collect();
    };
    let tree = if is_toml {
        toml::from_str::<serde_json::Value>(text).ok()
    } else if text.trim_start().starts_with(['{', '[']) {
        serde_json::from_str(text).ok()
    } else {
        None
    };
    let mut found = Vec::new();
    match tree {
        Some(tree) => reach(&tree, &wanted.split('.').collect::<Vec<_>>(), &mut found),
        // Not JSON after all, or with comments in it
        None => {
            let word = if text.trim_start().starts_with(['{', '[']) || is_toml {
                wanted.rsplit('.').next().unwrap_or(wanted)
            } else {
                wanted
            };
            scan(text, word, &mut found);
        }
    }
    found
}

fn reach(tree: &serde_json::Value, way: &[&str], found: &mut Vec<String>) {
    use serde_json::Value;
    match (tree, way.split_first()) {
        (Value::Array(all), _) => all.iter().for_each(|one| reach(one, way, found)),
        (Value::Object(all), Some((first, rest))) => {
            if let Some(next) = all.get(*first) {
                reach(next, rest, found);
            }
        }
        // In mise options may stand beside the version: `{ version = "3.12", virtualenv = ".venv" }`
        (Value::Object(all), None) => match all.get("version") {
            Some(version) => reach(version, way, found),
            None => all.values().for_each(|one| reach(one, way, found)),
        },
        (Value::String(text), None) => found.push(text.clone()),
        (Value::Number(number), None) => found.push(number.to_string()),
        _ => {}
    }
}

/// `compileSdk = 34`, `compileSdkVersion(34)`, `java=21-tem`, `nodejs 22.1.0`, `project-jdk-name="corretto-17"`. With
/// `kotlin version` only the `version` in lines that also have `kotlin`.
fn scan(text: &str, wanted: &str, found: &mut Vec<String>) {
    let gap = [' ', '\t', '=', ':', '(', '"', '\'', ']'];
    let (about, word) = wanted.rsplit_once(' ').unwrap_or(("", wanted));
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(['#', '/', '*']) || !line.contains(about) {
            continue;
        }
        for (at, _) in line.match_indices(word) {
            let before = line[..at].chars().next_back();
            let rest = &line[at + word.len()..];
            if before.is_some_and(|c| !" \t(<{,;\"'".contains(c)) || !rest.starts_with(gap) {
                continue;
            }
            let value = rest.trim_start_matches(gap);
            let quote = rest[..rest.len() - value.len()].chars().next_back().filter(|c| matches!(c, '"' | '\''));
            let value = quote.map_or(value, |quote| value.split(quote).next().unwrap_or_default());
            found.push(value.trim().to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::test::{folder, plant};

    #[test]
    fn every_way_to_write_a_version_is_found() {
        let all = |text: &str, toml: bool, key: &str| values(text, toml, Some(key));
        assert_eq!(all("[toolchain]\nchannel = \"1.88\"", true, "toolchain.channel"), ["1.88"]);
        assert_eq!(all("[tools]\nnode = [\"20\", \"22\"]\njava.version = 21", true, "tools.node"), ["20", "22"]);
        assert_eq!(all(r#"{"engines":{"node":">=20"}}"#, false, "engines.node"), [">=20"]);
        assert_eq!(all("{ // why\n \"sdk\": { \"version\": \"8.0.100\" } }", false, "sdk.version"), ["8.0.100"]);
        assert_eq!(all("  compileSdk = 34\n  compileSdkVersion(33)", false, "compileSdk"), ["34"]);
        assert_eq!(all("compileSdkVersion(33)", false, "compileSdkVersion"), ["33)"]);
        assert_eq!(all("go 1.24\nrequire golang.org/x/go v1", false, "go"), ["1.24"]);
        assert_eq!(all("# nodejs 18\nnodejs 22.1.0 20.1.0", false, "nodejs"), ["22.1.0 20.1.0"]);
        assert_eq!(all(r#"<c project-jdk-name="corretto-17" x="y" />"#, false, "project-jdk-name"), ["corretto-17"]);
        assert_eq!(all(r"home = C:\Users\A B\3.12", false, "home"), [r"C:\Users\A B\3.12"]);
        assert_eq!(values("# old\n\nv22\n", false, None), ["v22"]);
        let toolchain = "# ours\n[toolchain]\nchannel = \"1.88\"\ncomponents = [\"rustfmt\"]";
        assert_eq!(values(toolchain, false, None), ["1.88"], "`rust-toolchain` may be written in both ways");
        let mise = "[tools]\npython = { version = \"3.12\", virtualenv = \".venv\" }\n\
            node = [{ version = \"20\", postinstall = \"corepack enable\" }, \"22\"]";
        assert_eq!(
            (all(mise, true, "tools.python"), all(mise, true, "tools.node")),
            (vec!["3.12".into()], vec!["20".into(), "22".into()])
        );
        // The version of Kotlin, not the one of the project itself
        let gradle = "version = System.getenv(\"V\")\nplugins {\n  kotlin(\"multiplatform\") version \"2.1.0\"\n  id(\"x\") version \"9\"\n}";
        assert_eq!(all(gradle, false, "kotlin version"), ["2.1.0"]);
    }

    #[test]
    fn a_value_that_names_another_one_is_followed() {
        let (_dir, root) = folder();
        let cx = Context::fake(&[("PATH", ""), ("FLUTTER_ROOT", "")], &[]);
        let all = |file: &str, key: &str| {
            let found = Texts::default().values(&cx, &root.join(file), Some(key));
            found.into_iter().map(|named| named.value.unwrap()).collect::<Vec<_>>()
        };
        plant(&root, "app/.git/HEAD", "x");
        plant(
            &root,
            "app/gradle/libs.versions.toml",
            "[versions]\nandroid-compileSdk = \"34\"\njava = { strictly = \"17\" }",
        );
        plant(&root, "app/build.gradle", "ext {\n  compileSdkVersion = 33\n  ndkVersion = rootProject.ndkVer\n}");
        plant(&root, "app/gradle.properties", "ndkVer=27.1.0\nmySdk=35");
        let kotlin = "compileSdk = libs.versions.android.compileSdk.get().toInt()\n\
            JavaLanguageVersion.of(rootProject.libs.versions.java.get().toInt())\nminSdk = (findProperty(\"mySdk\") as String).toInt()";
        plant(&root, "app/a/build.gradle.kts", kotlin);
        plant(
            &root,
            "app/b/build.gradle",
            "compileSdkVersion rootProject.ext.compileSdkVersion\nndkVersion rootProject.ext.ndkVersion",
        );
        assert_eq!(all("app/a/build.gradle.kts", "compileSdk"), ["34"]);
        assert_eq!(all("app/a/build.gradle.kts", "JavaLanguageVersion.of"), ["17"]);
        assert_eq!(all("app/a/build.gradle.kts", "minSdk"), ["35"]);
        assert_eq!(all("app/b/build.gradle", "compileSdkVersion"), ["33"]);
        assert_eq!(all("app/b/build.gradle", "ndkVersion"), ["27.1.0"]);
        plant(
            &root,
            "app/k/build.gradle",
            "ext.kotlin_version = '1.9.20'\nclasspath \"org.jetbrains.kotlin:kotlin-gradle-plugin:$kotlin_version\"",
        );
        assert_eq!(all("app/k/build.gradle", "org.jetbrains.kotlin:kotlin-gradle-plugin"), ["1.9.20"]);
        plant(&root, "app/c/build.gradle", "compileSdk = whoKnows.this");
        assert_eq!(all("app/c/build.gradle", "compileSdk"), ["whoKnows.this"], "leads nowhere");

        plant(&root, "app/f/build.gradle", "compileSdkVersion = flutter.compileSdkVersion");
        assert!(all("app/f/build.gradle", "compileSdkVersion").is_empty(), "no Flutter here, nothing is needed");
        let sdk = root.join("flutter");
        plant(
            &sdk,
            "packages/flutter_tools/gradle/src/main/kotlin/FlutterExtension.kt",
            "    val compileSdkVersion: Int = 36",
        );
        let escaped = sdk.display().to_string().replace('\\', "\\\\").replace(':', "\\:");
        plant(&root, "app/f/local.properties", &format!("flutter.sdk={escaped}"));
        assert_eq!(all("app/f/build.gradle", "compileSdkVersion"), ["Int = 36"]);
    }
}
