//! Pictures of the view as text. A test draws one and compares it with the file here. When it should look different now:
//! `CLEANER_PICTURES=new cargo test --bin the-cleaner-cli pictures`, and look at what git says has changed.
//!
//! This lies outside of `src` because it writes files, and there only the core may do that.

use std::path::Path;

/// The sample data has paths as this system writes them, so they are taken for those of Windows. Then lines have other
/// lengths, that is why spaces count only between words.
fn plain(picture: &str) -> Vec<String> {
    let word = |word: &str| {
        if word.contains("/home/alex") {
            word.replace("/home/alex", r"C:\Users\Alex").replace('/', r"\")
        } else {
            word.to_owned()
        }
    };
    picture.lines().map(|line| line.split_whitespace().map(word).collect::<Vec<_>>().join(" ")).collect()
}

/// For the tests in `src`.
pub fn write(file: &Path, text: &str) {
    std::fs::write(file, text).unwrap();
}

pub fn check(name: &str, picture: &str) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pictures").join(name).with_extension("txt");
    if std::env::var_os("CLEANER_PICTURES").is_some_and(|value| value == "new") {
        std::fs::write(&file, picture).unwrap();
    }
    let known = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(plain(&known) == plain(picture), "{name} looks different now:\n{picture}\nbefore:\n{known}");
}
