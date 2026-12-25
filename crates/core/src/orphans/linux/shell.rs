//! What a shell knows: links to commands, and lines that add a folder to PATH.

use super::host::{Host, Presence};
use super::{Hit, Kind};
use crate::finding::Change;

pub(super) fn commands(host: &Host) -> Vec<Hit> {
    let mine = host.home().map(|home| (format!("{home}/.local/bin"), false));
    let folders = mine.into_iter().chain([("/usr/local/bin".to_owned(), true)]);
    let mut hits = Vec::new();
    for (folder, computer) in folders {
        for link in host.list(&folder).unwrap_or_default().into_iter().filter(|entry| entry.is_link) {
            let path = format!("{folder}/{}", link.name);
            let (Presence::Missing, place) = host.find(&path) else { continue };
            let label = format!("{} -> {}", link.name, host.link(&path).unwrap_or_default());
            let Some(change) = host.away(&path, computer, &[place], &[]) else { continue };
            let files = Vec::from_iter(computer.then_some(path));
            hits.push(Hit { kind: Kind::Commands, label, change: Some(change), admin: computer, files });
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
    let parts = host.list(&format!("{config}/fish/conf.d")).unwrap_or_default().into_iter();
    let parts = parts.filter(|file| file.name.ends_with(".fish"));
    files.extend(parts.map(|file| (format!("{config}/fish/conf.d/{}", file.name), Shell::Fish)));
    files.into_iter().filter_map(|(path, shell)| in_file(host, home, &path, shell)).collect()
}

fn in_file(host: &Host, home: &str, path: &str, shell: Shell) -> Option<Hit> {
    let text = host.read_plain(path)?;
    let (mut folders, mut places) = (Vec::new(), Vec::new());
    let mut after = String::new();
    for (line, alone) in lines(&text, shell)? {
        let folder = alone.then(|| folder(line.trim_end(), shell, home)).flatten();
        match folder.map(|folder| (host.find(&folder), folder)) {
            Some(((Presence::Missing, place), folder)) => {
                folders.push(folder);
                places.push(place);
            }
            _ => after.push_str(line),
        }
    }
    if folders.is_empty() {
        return None;
    }
    let label = format!("{}: {}", host.short(path), folders.join(", "));
    let change = host.still(Change::WriteText { path: host.at(path), before: Some(text), after }, &places, &[])?;
    Some(Hit { kind: Kind::Path, label, change: Some(change), admin: false, files: Vec::new() })
}

/// Every line, and whether it stands alone: not in a block, not in a text that goes over several lines, not the rest
/// of the line before. Taking a line out of an `if` could leave it empty, and then the shell stops with an error.
/// `None` when the blocks do not add up at the end: then we did not understand the file and leave it alone.
fn lines(text: &str, shell: Shell) -> Option<Vec<(&str, bool)>> {
    let mut all = Vec::new();
    let mut blocks = Blocks { fish: shell == Shell::Fish, ..Blocks::default() };
    let mut until: Option<String> = None;
    for line in text.split_inclusive('\n') {
        let plain = line.trim();
        if let Some(end) = &until {
            if plain == end {
                until = None;
            }
            all.push((line, false));
            continue;
        }
        let quoted = blocks.quote.is_some();
        let alone = blocks.open.is_empty()
            && !quoted
            && !blocks.goes_on
            && !blocks.joined
            && !line.starts_with(char::is_whitespace);
        all.push((line, alone));
        blocks.read(line.trim_end_matches(['\r', '\n']))?;
        if shell != Shell::Fish && !quoted && !plain.starts_with('#') {
            until = here_document(plain);
        }
    }
    (blocks.open.is_empty() && blocks.quote.is_none() && until.is_none()).then_some(all)
}

/// What is open at a place in a script
#[derive(Default)]
struct Blocks {
    /// `f` ends with `fi`, `d` with `done`, `c` with `esac`, `e` with `end`, brackets with their other half.
    open: Vec<char>,
    quote: Option<char>,
    /// The last command waits for another one: `&&`, `||` or `|`. Comments and empty lines may come before that.
    goes_on: bool,
    /// A `\` at the end takes the next line along, whatever that is.
    joined: bool,
    fish: bool,
}

impl Blocks {
    /// `None` when something ends that is not open.
    // ponytail: no whole shell grammar. Quotes inside of `$(…)` inside of quotes are taken one after the other. What
    // does not add up at the end only costs the findings of this file.
    fn read(&mut self, line: &str) -> Option<()> {
        // Only the first word of a command opens or ends something.
        let mut first = true;
        let mut word = String::new();
        let mut chars = line.chars();
        let mut before = ' ';
        self.joined = false;
        while let Some(c) = chars.next() {
            if !c.is_whitespace() && c != '\\' && !(c == '#' && word.is_empty() && self.quote.is_none()) {
                self.goes_on = self.quote.is_none() && (c == '|' || (c == '&' && matches!(before, '&' | '|')));
            }
            before = c;
            match (self.quote, c) {
                (Some(quote), c) if c == quote => self.quote = None,
                // In single quotes `\` is a letter, except for fish.
                (quote, '\\') if quote != Some('\'') || self.fish => {
                    self.joined = chars.next().is_none();
                    word.push('\\');
                }
                (Some(_), _) => {}
                (None, '"' | '\'' | '`') if c != '`' || !self.fish => {
                    self.quote = Some(c);
                    word.push(c);
                }
                (None, '#') if word.is_empty() => break,
                (None, c) if c.is_whitespace() => first = self.word(&mut word, first)?,
                (None, ';' | '&' | '|') => {
                    self.word(&mut word, first)?;
                    first = true;
                }
                (None, '(') => {
                    self.word(&mut word, first)?;
                    self.open.push(')');
                    first = true;
                }
                (None, ')') => {
                    self.word(&mut word, first)?;
                    // In a `case` it stands behind a pattern without another half.
                    if self.open.last() != Some(&'c') {
                        self.close(')')?;
                    }
                    first = true;
                }
                (None, c) => word.push(c),
            }
        }
        self.word(&mut word, first).map(|_| ())
    }

    fn close(&mut self, end: char) -> Option<()> {
        (self.open.pop()? == end).then_some(())
    }

    /// Takes a word. Returns whether the next one is the first of a command.
    fn word(&mut self, word: &mut String, first: bool) -> Option<bool> {
        let word = std::mem::take(word);
        match (self.fish, word.as_str()) {
            (_, "") => return Some(first),
            (false, "{") => self.open.push('}'),
            (false, "}") => self.close('}')?,
            _ if !first => return Some(false),
            (true, "if" | "while") => self.open.push('e'),
            (true, "for" | "switch" | "function" | "begin") => {
                self.open.push('e');
                return Some(word == "begin");
            }
            (true, "end") => self.close('e')?,
            (true, "and" | "or" | "not" | "!") => {}
            (false, "if") => self.open.push('f'),
            (false, "while" | "until") => self.open.push('d'),
            (false, "for" | "select") => {
                self.open.push('d');
                return Some(false);
            }
            (false, "case") => {
                self.open.push('c');
                return Some(false);
            }
            (false, "fi") => self.close('f')?,
            (false, "done") => self.close('d')?,
            (false, "esac") => self.close('c')?,
            (false, "then" | "else" | "elif" | "do" | "!" | "time") => {}
            _ => return Some(false),
        }
        Some(true)
    }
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
    // In quotes `~` is only a letter.
    let plain =
        |(folder, quoted): (&str, bool)| (if quoted { folder.replace('~', "\0") } else { folder.into() }, quoted);
    let (folder, quoted) = match shell {
        Shell::Fish => fish(line).and_then(unquote).map(plain),
        _ => list(line)
            .map(|folder| (folder, true))
            .or_else(|| array(line).filter(|_| shell == Shell::Zsh).and_then(unquote).map(plain)),
    }?;
    let rest = ["$HOME", "${HOME}"].iter().find_map(|name| folder.strip_prefix(name));
    let rest = rest.or_else(|| folder.strip_prefix('~'));
    let path = match rest {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        Some(_) => return None,
        None => folder,
    };
    let odd = |c: char| "\0$`\\\"'*?[]{}();&|<>#!:~".contains(c) || (c.is_whitespace() && !quoted);
    (path.starts_with('/') && !path.contains(odd)).then_some(path)
}

/// The first word of a shell without its quotes, and what comes after it. A `$` or `~` that means nothing in its quotes
/// comes back as `\0`, which no path has.
fn word(text: &str) -> Option<(String, &str)> {
    let mut word = String::new();
    let mut quote = None;
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, c) if c.is_whitespace() || c == ';' => return Some((word, &text[at..])),
            (Some('\''), '$') | (Some(_), '~') => word.push('\0'),
            (_, c) => word.push(c),
        }
    }
    quote.is_none().then_some((word, ""))
}

/// The text in double quotes, or the text itself when there are none.
fn unquote(text: &str) -> Option<(&str, bool)> {
    match text.strip_prefix('"') {
        Some(inner) => Some((inner.strip_suffix('"')?, true)),
        None => Some((text, false)),
    }
}

/// `export PATH="$PATH:/opt/x/bin"` and its relatives
fn list(line: &str) -> Option<String> {
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    let (added, value) = match line.strip_prefix("PATH+=") {
        Some(value) => (true, value),
        None => (false, line.strip_prefix("PATH=")?),
    };
    let (value, rest) = word(value)?;
    // A comment goes along, and so does `; export PATH`: it says nothing new, PATH is exported already.
    let rest = match rest.trim().strip_prefix(';') {
        Some(more) => more.trim_start().strip_prefix("export PATH")?,
        None => rest,
    };
    if !rest.trim().is_empty() && !rest.trim().starts_with('#') {
        return None;
    }
    let (front, back) = value.split_once(':')?;
    let is_path = |part: &str| matches!(part, "$PATH" | "${PATH}");
    match (is_path(front), is_path(back)) {
        _ if added => front.is_empty().then(|| back.to_owned()),
        (true, false) => Some(back.to_owned()),
        (false, true) => Some(front.to_owned()),
        _ => None,
    }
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
            "export PATH=\"/opt/x\":$PATH",
            "export PATH='/opt/x':$PATH",
            "export PATH=/opt/x:\"$PATH\"",
            "export PATH=\"$PATH:/opt/x\" # why",
            "PATH=$PATH:/opt/x; export PATH",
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
            "PATH=$PATH:/opt/x; export PATHS",
            "PATH=$PATH:/opt/x; ls",
            "PATH=$PATH:/opt/x ls",
            "PATH=$PATH:/opt/x && echo",
            "PATH=$PATH:'$HOME/x'",
            "PATH=$PATH:\"~/x\"",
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
            let lines = lines(text, shell).expect(text);
            assert_eq!(lines.iter().map(|(line, _)| *line).collect::<String>(), text, "nothing gets lost");
            lines.into_iter().filter(|(line, alone)| *alone && line.starts_with('X')).count()
        };
        assert_eq!(alone("X\nif a; then\nX\nfi\nX", Shell::Sh), 2);
        assert_eq!(alone("f() {\nX\n}\nX\n", Shell::Sh), 1);
        assert_eq!(alone("if a; then b; fi\nX\n", Shell::Sh), 1);
        assert_eq!(alone("case $- in\n *i*) ;;\n *) return;;\nesac\nX\n", Shell::Sh), 1);
        assert_eq!(alone("[ -d /x ] &&\nX\na \\\nX\n  X\n", Shell::Sh), 0);
        // The other command may come after a comment or an empty line.
        assert_eq!(alone("[ -n \"$X\" ] || # why\nX\na &&\n\n# b\nX\nX\n", Shell::Sh), 1);
        assert_eq!(alone("a || \\\n\nX\na \\\n\nX\na &\nX\nb '|'\nX # c |\nX\n", Shell::Sh), 4);
        assert_eq!(alone("cat <<'END' >x\nX\nEND\nX\n", Shell::Sh), 1);
        assert_eq!(alone("if status\nX\nelse if b\nX\nend\nX\n", Shell::Fish), 1);
        // Taking this line out would leave `then` right before `fi`.
        assert_eq!(alone("[ -d /x ] && if y; then\nX\nfi\nX\n", Shell::Sh), 1);
        assert_eq!(alone("if a; then b; else if c; then\nX\nfi; fi\nX\n", Shell::Sh), 1);
        assert_eq!(alone("alias x='a\nX\nb'\nX # it's\nX\n", Shell::Sh), 2);
        assert_eq!(alone("for a in b c; do\nX\ndone < y\nx=(\nX\n)\n{ a; }\nX\n", Shell::Sh), 1);
        assert_eq!(alone("case $- in *i*) ;; *) return;; esac\nX\n", Shell::Sh), 1);
        let usual = "x=\"$(a \"$1\" | sed -e 's/#//')\" # don't\nPS1='${a:+($a)}\\$ '\nalias b='c '\\''d'\\'' \"$(e)\"'\n\
                     f() { g ${h%/*} $# ${#i} 2>&1; }\n[ -x /j ] && eval \"$(k)\" || l\nX\n";
        assert_eq!(alone(usual, Shell::Sh), 1);
        assert_eq!(alone("function a --on-event b\nX\nend\nif not c; and d\nX\nend\nX\n", Shell::Fish), 1);
        for odd in ["fi\nX\n", "if a; then\nX\n", "X\necho 'a\n", "cat <<END\nX\n", "X\n}\n"] {
            assert!(lines(odd, Shell::Sh).is_none(), "{odd}");
        }
    }
}
