//! Removes apps from the Store, through the system and for the current user only: others keep the app.

use super::tasks::com;
use super::{Outcome, failed};
use crate::text::Text;
use windows::Management::Deployment::PackageManager;
use windows::core::HSTRING;

/// `name` is the full name of the package, `bytes` what the finding announced.
pub(super) fn remove(name: &str, bytes: u64) -> Outcome {
    match by_the_system(name) {
        Ok(()) => Outcome { bytes, count: 1, ..Outcome::default() },
        Err(why) => Outcome::stuck(why),
    }
}

fn by_the_system(name: &str) -> Result<(), Text> {
    com();
    let result = PackageManager::new()
        .and_then(|manager| manager.RemovePackageAsync(&HSTRING::from(name)))
        .and_then(|removal| removal.join())
        .map_err(|e| failed(&e.message()))?;
    match result.ExtendedErrorCode() {
        Ok(code) if code.is_err() => Err(failed(&code.message())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_is_not_there_is_reported() {
        let outcome = remove("The.Cleaner.Test_1.0.0.0_x64__0000000000000", 7);
        assert!((outcome.count, outcome.bytes) == (0, 0) && outcome.open.is_some());
    }
}
