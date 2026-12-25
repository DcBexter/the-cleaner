//! Texts for people, in German and English. `t(de, en)` sets both, the interface picks one.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    pub de: String,
    pub en: String,
}

impl Text {
    /// The text in the wanted language. When one is missing the other is used, so no line is ever empty.
    pub fn get(&self, german: bool) -> &str {
        let (first, second) = if german { (&self.de, &self.en) } else { (&self.en, &self.de) };
        if first.is_empty() { second } else { first }
    }

    /// A name that is the same in both languages, such as "7-Zip".
    pub fn same(name: impl Into<String>) -> Self {
        let de = name.into();
        Self { en: de.clone(), de }
    }
}

/// Both versions of a text.
pub fn t(de: &str, en: &str) -> Text {
    Text { de: de.to_owned(), en: en.to_owned() }
}

/// The honest answer of everything that has a contract but no code yet. Gone once every area is done.
pub(crate) fn not_built() -> Text {
    t("Noch nicht eingebaut", "Not built yet")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_language_and_falls_back() {
        let both = t("Cache", "cache");
        assert_eq!(both.get(true), "Cache");
        assert_eq!(both.get(false), "cache");
        let only_german = Text { de: "Nur Deutsch".into(), en: String::new() };
        assert_eq!(only_german.get(false), "Nur Deutsch");
        assert_eq!(Text::same("7-Zip").get(false), "7-Zip");
    }
}
