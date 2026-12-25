//! What a shell knows: links to commands, and lines that add a folder to PATH.

use super::host::{Host, Presence};
use super::{Hit, Kind};
use crate::finding::Change;

pub(super) fn commands(host: &Host) -> Vec<Hit> {
    let mine = host.home().map(|home| (format!("{home}/.local/bin"), false));
    let folders = mine.into_iter().chain([("/usr/local/bin".to_owned(), true)]);
    let mut hits = Vec::new();
    for (folder, computer) in folders {
        for link in host.list(&folder).into_iter().filter(|entry| entry.is_link) {
            let path = format!("{folder}/{}", link.name);
            if host.look(&path) != Presence::Missing {
                continue;
            }
            let label = format!("{} -> {}", link.name, host.link(&path).unwrap_or_default());
            hits.push(Hit {
                kind: Kind::Commands,
                labels: vec![label],
                change: Some(host.away(&path, computer)),
                admin: computer,
                files: computer.then_some(path).into_iter().collect(),
            });
        }
    }
    hits
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shell {
    Sh,
    Zsh,
    Fish,
}

pub(super) fn path(host: &Host) -> Vec<Hit> {
    let (Some(home), Some(config)) = (host.home(), host.xdg("XDG_CONFIG_HOME", ".config")) else { return Vec::new() };
    let zsh = host.var("ZDOTDIR").filter(|folder| folder.starts_with('/')).unwrap_or_else(|| home.to_owned());
    let mut files: Vec<_> = [".profile", ".bashrc", ".bash_profile", ".bash_login"]
        .map(|name| (format!("{home}/{name}"), Shell::Sh))
        .into_iter()
        .chain([".zshrc", ".zprofile", ".zshenv", ".zlogin"].map(|name| (format!("{zsh}/{name}"), Shell::Zsh)))
        .collect();
    files.push((format!("{config}/fish/config.fish"), Shell::Fish));
    let parts = host.list(&format!("{config}/fish/conf.d")).into_iter().filter(|file| file.name.ends_with(".fish"));
    files.extend(parts.map(|file| (format!("{config}/fish/conf.d/{}", file.name), Shell::Fish)));
    files.into_iter().filter_map(|(path, shell)| in_file(host, home, &path, shell)).collect()
}

fn in_file(host: &Host, home: &str, path: &str, shell: Shell) -> Option<Hit> {
    let text = host.read_plain(path)?;
    let short = path.strip_prefix(home).map_or_else(|| path.to_owned(), |rest| format!("~{rest}"));
    let mut labels = Vec::new();
    let mut after = String::new();
    for (line, alone) in lines(&text, shell) {
        let folder = alone.then(|| folder(line.trim_end(), shell, home)).flatten();
        match folder.filter(|folder| host.look(folder) == Presence::Missing) {
            Some(folder) => labels.push(format!("{short}: {folder}")),
            None => after.push_str(line),
        }
    }
    let change = Change::WriteText { path: host.at(path), before: Some(text), after };
    (!labels.is_empty()).then_some(Hit {
        kind: Kind::Path,
        labels,
        change: Some(change),
        admin: false,
        files: Vec::new(),
    })
}

/// Every line, and whether it stands alone: not in a block, not in a text that goes over several lines, not the rest
/// of the line before. Taking a line out of an `if` could leave it empty, and then the shell stops with an error.
fn lines(text: &str, shell: Shell) -> Vec<(&str, bool)> {
    let (open, close): (&[&str], &[&str]) = match shell {
        Shell::Fish => (&["if", "for", "while", "switch", "function", "begin"], &["end"]),
        _ => (&["if", "for", "while", "until", "case", "select"], &["fi", "done", "esac"]),
    };
    let mut all = Vec::new();
    let mut depth = 0_usize;
    let mut goes_on = false;
    let mut until: Option<String> = None;
    let mut rest = text;
    while !rest.is_empty() {
        let (line, next) = rest.split_at(rest.find('\n').map_or(rest.len(), |end| end + 1));
        rest = next;
        let plain = line.trim();
        if let Some(end) = &until {
            if plain == end {
                until = None;
            }
            all.push((line, false));
            continue;
        }
        if plain.starts_with('#') {
            all.push((line, false));
            continue;
        }
        all.push((line, depth == 0 && !goes_on && !line.starts_with(char::is_whitespace)));
        for part in plain.split(';') {
            let word = part.split_whitespace().next().unwrap_or_default();
            if open.contains(&word) {
                depth += 1;
            } else if close.contains(&word) || word.starts_with(['}', ')']) {
                depth = depth.saturating_sub(1);
            }
        }
        if plain.ends_with(['{', '(']) {
            depth += 1;
        }
        goes_on = ["\\", "&&", "||", "|"].iter().any(|end| plain.ends_with(end));
        if shell != Shell::Fish {
            until = here_document(plain);
        }
    }
    all
}

/// The word that ends the text after `<<`
fn here_document(line: &str) -> Option<String> {
    let (_, after) = line.split_once("<<").filter(|(_, after)| !after.starts_with('<'))?;
    let word = after.trim_start_matches('-').trim_start().split([' ', ';', '|', '>', ')', '&']).next()?;
    let word = word.trim_matches(['"', '\'', '\\']);
    (!word.is_empty()).then(|| word.to_owned())
}

/// The folder, when this line does nothing else than add this one folder to PATH.
fn folder(line: &str, shell: Shell, home: &str) -> Option<String> {
    let folder = match shell {
        Shell::Fish => fish(line),
        _ => list(line).or_else(|| (shell == Shell::Zsh).then(|| array(line))?),
    }?;
    let (folder, quoted) = unquote(folder)?;
    let rest = ["$HOME", "${HOME}"].iter().find_map(|name| folder.strip_prefix(name));
    // In quotes `~` is only a letter, except for fish, and there nobody writes it like this.
    let rest = rest.or_else(|| folder.strip_prefix('~').filter(|_| !quoted));
    let path = match rest {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        Some(_) => return None,
        None => folder.to_owned(),
    };
    let odd = |c: char| "$`\\\"'*?[]{}();&|<>#!:~".contains(c) || (c.is_whitespace() && !quoted);
    (path.starts_with('/') && !path.contains(odd)).then_some(path)
}

/// The text in double quotes, or the text itself when there are none.
fn unquote(text: &str) -> Option<(&str, bool)> {
    match text.strip_prefix('"') {
        Some(inner) => Some((inner.strip_suffix('"')?, true)),
        None => Some((text, false)),
    }
}

/// `export PATH="$PATH:/opt/x/bin"` and its relatives
fn list(line: &str) -> Option<&str> {
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    if let Some(value) = line.strip_prefix("PATH+=") {
        return unquote(value)?.0.strip_prefix(':').filter(|folder| !folder.contains(char::is_whitespace));
    }
    let (value, quoted) = unquote(line.strip_prefix("PATH=")?)?;
    let (front, back) = value.split_once(':')?;
    let is_path = |part: &str| matches!(part, "$PATH" | "${PATH}");
    let folder = match (is_path(front), is_path(back)) {
        (true, false) => back,
        (false, true) => front,
        _ => return None,
    };
    // A space ends the value or belongs to the folder. Not worth finding out.
    (!folder.contains(char::is_whitespace) && !(quoted && folder.starts_with('~'))).then_some(folder)
}

/// `path+=(/opt/x/bin)` and `path=(/opt/x/bin $path)` in zsh
fn array(line: &str) -> Option<&str> {
    let line = line.strip_prefix("export ").unwrap_or(line);
    let inside =
        |start: &str| Some(line.strip_prefix(start)?.strip_suffix(')')?.split_whitespace().collect::<Vec<_>>());
    if let Some(added) = inside("path+=(") {
        return <[&str; 1]>::try_from(added).ok().map(|[folder]| folder);
    }
    beside(&inside("path=(")?, &["$path", "\"$path[@]\""])
}

/// `fish_add_path /opt/x/bin` and `set -gx PATH /opt/x/bin $PATH`
fn fish(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace();
    let command = words.next()?;
    let (flags, words): (Vec<_>, Vec<_>) = words.partition(|word| word.starts_with('-'));
    match (command, words.as_slice()) {
        ("fish_add_path", [folder]) => Some(folder),
        ("set", [name @ ("PATH" | "fish_user_paths"), rest @ ..]) => {
            // Only flags that say where the variable lives. `-e` would delete it.
            let letters: String = flags.iter().map(|flag| &flag[1..]).collect();
            if letters.contains(|c| !"gxUlap".contains(c)) {
                return None;
            }
            match rest {
                [folder] if letters.contains(['a', 'p']) => Some(folder),
                _ => beside(rest, &[if *name == "PATH" { "$PATH" } else { "$fish_user_paths" }]),
            }
        }
        _ => None,
    }
}

/// The one word that stands beside the variable itself
fn beside<'a>(words: &[&'a str], itself: &[&str]) -> Option<&'a str> {
    match words {
        [folder, name] | [name, folder] if itself.contains(name) && !itself.contains(folder) => Some(folder),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_that_only_adds_one_folder_is_understood() {
        let folder = |line: &str, shell| folder(line, shell, "/home/me");
        for line in [
            "export PATH=\"$PATH:/opt/x\"",
            "PATH=/opt/x:$PATH",
            "export PATH=${PATH}:/opt/x",
            "PATH+=:/opt/x",
            "export PATH+=\":/opt/x\"",
        ] {
            assert_eq!(folder(line, Shell::Sh).as_deref(), Some("/opt/x"), "{line}");
        }
        for line in ["export PATH=\"$HOME/x:$PATH\"", "PATH=$PATH:~/x", "PATH=\"$PATH:${HOME}/x\""] {
            assert_eq!(folder(line, Shell::Sh).as_deref(), Some("/home/me/x"), "{line}");
        }
        for line in [
            "PATH=/opt/x",
            "PATH=/opt/x:/opt/y:$PATH",
            "PATH=\"$PATH:~/x\"",
            "PATH=$PATH:$GOPATH/bin",
            "PATH=$PATH:$HOMEBREW/bin",
            "PATH=$PATH:$(go env GOPATH)/bin",
            "PATH=$PATH:/opt/x; export PATH",
            "PATH=$PATH:/opt/x && echo",
            "PATH=$PATH:/opt/x # why",
            "PATH='$PATH:/opt/x'",
            "PATH=$PATH:.",
            "MANPATH=$MANPATH:/opt/x",
            "path+=(/opt/x)",
        ] {
            assert_eq!(folder(line, Shell::Sh), None, "{line}");
        }
        for line in ["path+=(/opt/x)", "path=(/opt/x $path)", "path=($path \"/opt/x\")", "PATH=$PATH:/opt/x"] {
            assert_eq!(folder(line, Shell::Zsh).as_deref(), Some("/opt/x"), "{line}");
        }
        assert_eq!(folder("path=(/opt/x)", Shell::Zsh), None);
        assert_eq!(folder("path+=(/opt/x /opt/y)", Shell::Zsh), None);
        for line in [
            "fish_add_path /opt/x",
            "fish_add_path -g -p \"/opt/x\"",
            "set -gx PATH /opt/x $PATH",
            "set PATH $PATH /opt/x",
            "set -U fish_user_paths /opt/x $fish_user_paths",
            "set -gxa PATH /opt/x",
        ] {
            assert_eq!(folder(line, Shell::Fish).as_deref(), Some("/opt/x"), "{line}");
        }
        for line in
            ["set -gx PATH /opt/x", "set -e PATH /opt/x $PATH", "set -gx PATH /a /b $PATH", "set X /opt/x $PATH"]
        {
            assert_eq!(folder(line, Shell::Fish), None, "{line}");
        }
    }

    #[test]
    fn a_line_in_a_block_does_not_stand_alone() {
        let alone = |text: &str, shell| {
            let lines = lines(text, shell);
            assert_eq!(lines.iter().map(|(line, _)| *line).collect::<String>(), text, "nothing gets lost");
            lines.into_iter().filter(|(line, alone)| *alone && line.starts_with('X')).count()
        };
        assert_eq!(alone("X\nif a; then\nX\nfi\nX", Shell::Sh), 2);
        assert_eq!(alone("f() {\nX\n}\nX\n", Shell::Sh), 1);
        assert_eq!(alone("if a; then b; fi\nX\n", Shell::Sh), 1);
        assert_eq!(alone("case $- in\n *i*) ;;\n *) return;;\nesac\nX\n", Shell::Sh), 1);
        assert_eq!(alone("[ -d /x ] &&\nX\na \\\nX\n  X\n", Shell::Sh), 0);
        assert_eq!(alone("cat <<'END' >x\nX\nEND\nX\n", Shell::Sh), 1);
        assert_eq!(alone("if status\nX\nelse if b\nX\nend\nX\n", Shell::Fish), 1);
    }
}
