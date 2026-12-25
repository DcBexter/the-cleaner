//! Loads the winapp2 list for the window and the terminal. Both call the same: [`rules_if_due`] on their own at most
//! once a day, [`rules`] when somebody asks for it. Both take a moment, so call them from a thread.
//!
//! First one small question to GitHub: which change was the last one to the list? Only when that is not the one we
//! know, the list itself is loaded, and exactly in that state. An unchanged list costs a few KB.

use cleaner_core::journal::now;
use cleaner_core::rules::store::{self, Changes, Refused};
use cleaner_core::text::{Text, t};
use rust_bausteine::update::{self, Program};

const LAST_CHANGE: &str =
    "https://api.github.com/repos/MoscaDotTo/Winapp2/commits?path=Non-CCleaner/Winapp2.ini&per_page=1";

/// What came of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// We have the newest list.
    Unchanged,
    Updated(Changes),
    /// What was loaded is no good, the old list stays.
    Refused(Refused),
    /// GitHub could not be reached. The text comes from the update block, in the language of the program.
    Failed(String),
}

impl Outcome {
    /// One sentence for people.
    pub fn text(&self) -> Text {
        match self {
            Self::Unchanged => t("Die Regeln sind auf dem neuesten Stand.", "The rules are up to date."),
            Self::Updated(Changes { new, changed }) => t(
                &format!("Regeln aktualisiert: {new} neue, {changed} geänderte."),
                &format!("Rules updated: {new} new, {changed} changed."),
            ),
            Self::Refused(Refused::Write | Refused::NoFolder) => t(
                "Die neuen Regeln ließen sich nicht speichern. Die bisherigen gelten weiter.",
                "The new rules could not be saved. The ones from before still count.",
            ),
            Self::Refused(Refused::Older { .. }) => t(
                "Im Internet liegt gerade eine ältere Liste. Die bisherigen Regeln gelten weiter.",
                "There is an older list on the internet right now. The rules from before still count.",
            ),
            Self::Refused(_) => t(
                "Die geladene Liste ist unvollständig. Die bisherigen Regeln gelten weiter.",
                "The list that was loaded is not complete. The rules from before still count.",
            ),
            Self::Failed(why) => Text::same(why),
        }
    }
}

/// Looks for a newer list and puts it in place.
pub fn rules(program: &Program) -> Outcome {
    let seen = store::info().etag;
    look(seen.as_deref(), |url| update::download(program, url, 2), store::install, || store::unchanged().is_ok())
}

/// The same, but only when `wanted` in the settings and when the last look was more than a day ago. Without a
/// connection it also waits a day: at most one try a day.
pub fn rules_if_due(program: &Program, wanted: bool) -> Option<Outcome> {
    if !wanted || !store::due(now()) {
        return None;
    }
    let outcome = rules(program);
    if matches!(outcome, Outcome::Failed(_)) {
        let _ = store::unchanged();
    }
    Some(outcome)
}

fn look(
    seen: Option<&str>,
    load: impl Fn(&str) -> Result<Vec<u8>, String>,
    install: impl FnOnce(&[u8], Option<&str>) -> Result<Changes, Refused>,
    unchanged: impl FnOnce() -> bool,
) -> Outcome {
    let last = match load(LAST_CHANGE) {
        Ok(answer) => answer,
        Err(why) => return Outcome::Failed(why),
    };
    let last: serde_json::Value = serde_json::from_slice(&last).unwrap_or_default();
    // It becomes part of an address, so nothing but such a number gets there.
    let Some(id) = last[0]["sha"].as_str().filter(|id| id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        let why = "GitHub: unexpected answer for the winapp2 list";
        return Outcome::Failed(why.to_owned());
    };
    if seen == Some(id) {
        unchanged();
        return Outcome::Unchanged;
    }
    // The list as of this change. The address with "master" can lag behind for some minutes, and then we would take the
    // old list for the new one until the next change.
    let url = format!("https://raw.githubusercontent.com/MoscaDotTo/Winapp2/{id}/Non-CCleaner/Winapp2.ini");
    match load(&url).map(|list| install(&list, Some(id))) {
        Ok(Ok(changes)) if changes == Changes::default() => Outcome::Unchanged,
        Ok(Ok(changes)) => Outcome::Updated(changes),
        Ok(Err(why)) => Outcome::Refused(why),
        Err(why) => Outcome::Failed(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const ID: &str = "0123456789abcdef0123456789abcdef01234567";

    /// What comes out, and which addresses were asked.
    fn run(seen: Option<&str>, answer: &str, installed: Result<Changes, Refused>) -> (Outcome, Vec<String>) {
        let asked = RefCell::new(Vec::new());
        let load = |url: &str| {
            asked.borrow_mut().push(url.to_owned());
            if answer.is_empty() { Err("offline".to_owned()) } else { Ok(answer.as_bytes().to_vec()) }
        };
        let outcome = look(
            seen,
            load,
            |_, etag| {
                assert_eq!(etag, Some(ID));
                installed
            },
            || true,
        );
        (outcome, asked.into_inner())
    }

    #[test]
    fn an_unchanged_list_costs_one_small_question() {
        let answer = format!(r#"[{{"sha":"{ID}"}}]"#);
        let some = Changes { new: 2, changed: 1 };
        assert_eq!(run(Some(ID), &answer, Ok(some)), (Outcome::Unchanged, vec![LAST_CHANGE.to_owned()]));
        for seen in [None, Some("another")] {
            let (outcome, asked) = run(seen, &answer, Ok(some));
            assert_eq!(outcome, Outcome::Updated(some));
            assert!(asked.len() == 2 && asked[1].contains(&format!("/{ID}/")), "{asked:?}");
        }
        assert_eq!(run(None, &answer, Ok(Changes::default())).0, Outcome::Unchanged);
        assert_eq!(run(None, &answer, Err(Refused::NoVersion)).0, Outcome::Refused(Refused::NoVersion));
    }

    #[test]
    fn a_strange_answer_never_becomes_an_address() {
        assert_eq!(run(None, "", Ok(Changes::default())).0, Outcome::Failed("offline".into()));
        for answer in ["{}", "[]", "<html>", r#"[{"sha":"../../other"}]"#, r#"[{"sha":"abc"}]"#] {
            let (outcome, asked) = run(None, answer, Ok(Changes::default()));
            assert!(matches!(outcome, Outcome::Failed(_)) && asked.len() == 1, "{answer}");
        }
    }

    #[test]
    fn every_outcome_has_a_sentence_in_both_languages() {
        let older = Refused::Older { have: 2, offered: 1 };
        for outcome in [
            Outcome::Unchanged,
            Outcome::Updated(Changes { new: 12, changed: 3 }),
            Outcome::Refused(Refused::Write),
            Outcome::Refused(older),
            Outcome::Refused(Refused::NotText),
            Outcome::Failed("x".into()),
        ] {
            assert!(!outcome.text().de.is_empty() && !outcome.text().en.is_empty());
        }
    }
}
