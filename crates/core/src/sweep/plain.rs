//! Messages of the system and of other programs in words that say what to do. The rest is shown as it came.

use crate::text::{Text, t};

/// The numbers of the errors differ.
const WINDOWS: bool = cfg!(windows);

/// What such a message comes down to, when it is one of those that keep coming.
pub(super) fn known(said: &str) -> Option<Text> {
    let said = said.to_lowercase();
    let any = |marks: &[&str]| marks.iter().any(|mark| said.contains(mark));
    let ours = |windows: &[&str], linux: &[&str]| any(if WINDOWS { windows } else { linux });
    let docker = any(&["failed to connect to the docker api", "cannot connect to the docker daemon"])
        || (any(&["docker"]) && any(&["error during connect"]));
    Some(if docker {
        t(
            "Docker läuft nicht. Starten Sie Docker, warten Sie, bis es bereit ist, und räumen Sie dann noch einmal auf",
            "Docker is not running. Start Docker, wait until it is ready, and then clean up again",
        )
    } else if any(&["cannot connect to podman", "unable to connect to podman"]) {
        t(
            "Podman läuft nicht. Geben Sie im Terminal „podman machine start“ ein, und räumen Sie dann noch einmal auf",
            "Podman is not running. Type “podman machine start” in the terminal, and then clean up again",
        )
    } else if any(&["image is being used by", "image is in use by", "volume is in use", "volume is being used"]) {
        t(
            "Ein Container benutzt es inzwischen. Entfernen Sie erst den Container, wenn Sie ihn nicht mehr brauchen",
            "A container uses it by now. Remove the container first if you do not need it any more",
        )
    } else if any(&["could not get lock", "unable to acquire the dpkg", "unable to lock database"]) {
        t(
            "Gerade wird schon etwas installiert oder aktualisiert. Warten Sie, bis das fertig ist, und räumen Sie dann \
             noch einmal auf",
            "Something is being installed or updated right now. Wait until that is done, and then clean up again",
        )
    } else if any(&["no space left on device"]) || ours(&["os error 112)", "0x80070070"], &["os error 28)"]) {
        t(
            "Das Laufwerk ist voll. Machen Sie zuerst anderswo etwas Platz, zum Beispiel im Papierkorb",
            "The drive is full. Make some room elsewhere first, for example in the recycle bin",
        )
    } else if ours(&["os error 32)", "os error 33)", "0x80070020", "0x80070021"], &["os error 16)", "os error 26)"]) {
        in_use()
    } else if any(&["permission denied", "access is denied", "zugriff verweigert"])
        || ours(&["os error 5)", "0x80070005"], &["os error 1)", "os error 13)"])
    {
        denied()
    } else if ours(&["os error 2)", "os error 3)", "0x80070002", "0x80070003"], &["os error 2)"]) {
        t("Das gibt es nicht mehr. Suchen Sie noch einmal", "This is not there any more. Search again")
    } else {
        return None;
    })
}

pub(super) fn in_use() -> Text {
    t(
        "Noch in Benutzung. Schließen Sie das Programm dazu, oder starten Sie den Computer neu, und räumen Sie dann noch \
         einmal auf",
        "Still in use. Close the program it belongs to, or restart the computer, and then clean up again",
    )
}

pub(super) fn denied() -> Text {
    t(
        "Dafür fehlt die Berechtigung. Meist gehört es dem System oder einem anderen Benutzer und darf bleiben",
        "The permission for this is missing. Mostly it belongs to the system or to another user and may stay",
    )
}

/// A program is open that a finding belongs to.
pub(super) fn runs(name: &str) -> Text {
    if name == "WSL" {
        return t(
            "WSL läuft noch. Schließen Sie, was darin offen ist, geben Sie im Terminal „wsl --shutdown“ ein, und räumen \
             Sie dann noch einmal auf",
            "WSL is still running. Close what is open in it, type “wsl --shutdown” in the terminal, and then clean up \
             again",
        );
    }
    t(
        &format!("{name} läuft noch. Schließen Sie es, und räumen Sie dann noch einmal auf"),
        &format!("{name} is still running. Close it, and then clean up again"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_that_keeps_coming_says_what_to_do() {
        let starts = |said: &str, with: &str| {
            let text = known(said).unwrap_or_else(|| panic!("{said}"));
            assert!(text.en.starts_with(with), "{said}: {}", text.en);
        };
        let pipe =
            "npipe:////./pipe/dockerDesktopLinuxEngine; check if the path is correct and if the daemon is running";
        let gone = "The system cannot find the file specified.";
        starts(&format!("ERROR: failed to connect to the docker API at {pipe}: {gone}"), "Docker is not running");
        starts("Cannot connect to the Docker daemon at unix:///var/run/docker.sock.", "Docker is not running");
        starts(
            "conflict: unable to delete 1a (must be forced) - image is being used by stopped container 2b",
            "A container",
        );
        starts(
            "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 7 (apt)",
            "Something is being",
        );
        let code =
            |windows, linux| std::io::Error::from_raw_os_error(if WINDOWS { windows } else { linux }).to_string();
        starts(&code(5, 13), "The permission");
        starts(&code(32, 16), "Still in use");
        starts(&code(112, 28), "The drive is full");
        starts(&code(2, 2), "This is not there");
        assert_eq!(known("something else (os error 5000)"), None);
    }
}
