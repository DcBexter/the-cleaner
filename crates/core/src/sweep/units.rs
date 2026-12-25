//! systemd units, of the user or of the system, through `systemctl`.
// ponytail: `enable` and `disable` also take the units along that the unit names under `Also=`, and set the links from
// its [Install] section. Someone who had set other links by hand gets the usual ones back. To keep every single link,
// save them from /etc/systemd before.

use crate::finding::wildcard;
use crate::run::{self, Limits};
use crate::sweep::failed;
use crate::text::{Text, t};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// What a computer needs to start, to sign in, to be safe and to be reached. Never switched off. Without the ending.
const NEVER: &[&str] = &[
    "dbus*",
    "polkit*",
    "systemd-*",
    "networkmanager",
    "networkd-dispatcher",
    "networking",
    "netplan*",
    "wpa_supplicant*",
    "iwd",
    "dhcpcd*",
    "connman",
    "ssh",
    "sshd*",
    "firewalld",
    "ufw",
    "nftables",
    "iptables",
    "ip6tables",
    "apparmor",
    "auditd",
    "selinux-*",
    "gdm*",
    "sddm",
    "lightdm",
    "lxdm",
    "ly",
    "greetd",
    "display-manager",
    "getty@*",
    "serial-getty@*",
    "autovt@*",
    "accounts-daemon",
    "cron",
    "crond",
    "cronie",
    "chrony*",
    "ntpd",
    "ntpsec",
    "fstrim",
    "lvm2-*",
    "multipathd",
    "iscsi*",
    "mdmonitor*",
    "dkms",
    "qemu-guest-agent",
    "vmtoolsd",
    "open-vm-tools",
    "walinuxagent",
    "waagent",
    "unattended-upgrades",
    "apt-daily*",
    "dnf-automatic*",
    "dnf5-automatic*",
    "pipewire*",
    "wireplumber",
    "pulseaudio",
];
/// Listed above by their beginning, but they only wait or collect
const OPTIONAL: &[&str] = &["systemd-networkd-wait-online", "systemd-coredumpd"];

/// May this unit be switched? What is off may always go on.
fn may(name: &str, on: bool) -> bool {
    let plain = !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || ":_.\\@-".contains(c));
    let Some((stem, "service" | "socket" | "timer" | "path")) = name.rsplit_once('.') else { return false };
    let is = |list: &[&str]| list.iter().any(|pattern| wildcard(pattern, stem));
    plain && !stem.is_empty() && (on || !is(NEVER) || is(OPTIONAL))
}

fn systemctl(user: bool, args: &[&str]) -> Result<String, Text> {
    let program = ["/usr/bin/systemctl", "/bin/systemctl"].iter().map(Path::new).find(|path| path.is_file());
    let program = program.ok_or_else(|| t("Hier läuft kein systemd", "There is no systemd here"))?;
    let scope = if user { "--user" } else { "--system" };
    let args: Vec<&str> = [scope, "--no-ask-password", "--quiet"].iter().chain(args).copied().collect();
    let limits = Limits { timeout: Duration::from_secs(60), max_output: 64 * 1024 };
    let out = run::run(program, &args, limits, &AtomicBool::new(false)).map_err(|e| failed(&e))?;
    if !out.success() {
        return Err(t("systemctl meldete einen Fehler", "systemctl reported an error"));
    }
    Ok(out.stdout)
}

/// Only what is simply on or off. Units without an [Install] section, generated, masked and linked ones have no such
/// state, and switching them would do something else.
pub(super) fn is_on(name: &str, user: bool) -> Result<bool, Text> {
    if !may(name, true) {
        return Err(refused(name));
    }
    let shown = systemctl(user, &["show", "--property=UnitFileState,Names", "--", name])?;
    let field = |field: &str| shown.lines().find_map(|line| line.strip_prefix(field)?.strip_prefix('='));
    // An alias must not get past the list: display-manager.service is the one that is running.
    if field("Names").unwrap_or_default().split_whitespace().any(|other| !may(other, false)) && may(name, false) {
        return Err(refused(name));
    }
    match field("UnitFileState") {
        Some("enabled") => Ok(true),
        Some("disabled") => Ok(false),
        _ => Err(t(&format!("{name} lässt sich nicht schalten"), &format!("{name} cannot be switched"))),
    }
}

fn refused(name: &str) -> Text {
    t(&format!("{name} bleibt, wie es ist"), &format!("{name} stays as it is"))
}

/// From the next start on, what runs now keeps running.
pub(super) fn switch(name: &str, user: bool, on: bool) -> Result<(), Text> {
    if !may(name, on) {
        return Err(refused(name));
    }
    systemctl(user, &[if on { "enable" } else { "disable" }, "--", name])?;
    if is_on(name, user)? != on {
        return Err(t(&format!("{name} blieb, wie es war"), &format!("{name} stayed as it was")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needed_units_and_odd_names_are_refused() {
        assert!(may("cups.service", false) && may("docker.socket", false) && may("app@one.timer", false));
        assert!(may("systemd-networkd-wait-online.service", false));
        for needed in ["sshd.service", "ssh.socket", "NetworkManager.service", "getty@tty1.service", "gdm3.service"] {
            assert!(!may(needed, false) && may(needed, true), "{needed}");
        }
        for odd in
            ["", ".service", "--now.service", "a b.service", "../a.service", "local-fs.target", "a.mount", "cups"]
        {
            assert!(!may(odd, true), "{odd}");
        }
    }
}
