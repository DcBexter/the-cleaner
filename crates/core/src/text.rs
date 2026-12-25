//! Texte für Menschen, in Deutsch und Englisch. `t(de, en)` legt beide fest, die Wahl trifft die Oberfläche.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    pub de: String,
    pub en: String,
}

impl Text {
    /// Der Text in der gewünschten Sprache. Ohne Angabe gilt Englisch, damit nie eine leere Zeile erscheint.
    pub fn get(&self, german: bool) -> &str {
        let (first, second) = if german { (&self.de, &self.en) } else { (&self.en, &self.de) };
        if first.is_empty() { second } else { first }
    }
}

/// Beide Fassungen eines Textes.
pub fn t(de: &str, en: &str) -> Text {
    Text { de: de.to_owned(), en: en.to_owned() }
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
    }
}
