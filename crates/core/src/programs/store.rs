//! Apps from the Microsoft Store and other packages of the same kind, only those of this user.

use super::{Kind, Program, known, windows as setups};
use crate::key::Key;
use crate::sweep::tasks::com;
use std::path::PathBuf;
use std::thread;
use windows::ApplicationModel::{Package, PackageSignatureKind};
use windows::Management::Deployment::{PackageManager, PackageTypes};
use windows::core::{HSTRING, Result};

/// Asking for the name of an app takes the longest. So a few threads share the work.
const THREADS: usize = 8;

fn packages() -> Result<Vec<Package>> {
    com();
    // The empty text means the current user. Frameworks, languages and other parts are left out by the system.
    let all =
        PackageManager::new()?.FindPackagesByUserSecurityIdWithPackageTypes(&HSTRING::new(), PackageTypes::Main)?;
    Ok(all.into_iter().collect())
}

/// Says whether that was all of them.
pub(super) fn list(found: &(dyn Fn(Program) + Sync)) -> bool {
    let Ok(packages) = packages() else { return false };
    let all = |part: &[Package]| {
        let mut complete = true;
        for package in part {
            match read(package) {
                Ok(program) => program.into_iter().for_each(found),
                Err(_) => complete = false,
            }
        }
        complete
    };
    thread::scope(|scope| {
        let parts = packages.chunks(packages.len().div_ceil(THREADS).max(1));
        let parts: Vec<_> = parts.map(|part| scope.spawn(move || all(part))).collect();
        parts.into_iter().all(|part| part.join().unwrap_or(false))
    })
}

pub(super) fn find(id: &str) -> Option<Program> {
    read(&package(id)?).ok()?
}

/// Is this a Linux of its own (WSL)? Its files are data of the app.
pub(super) fn is_linux(id: &str) -> bool {
    const INSTALLED: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss";
    let Some((family, all)) = id.strip_prefix("program:store:").zip(Key::open(INSTALLED)) else { return false };
    let is_it = |entry: Key| entry.text("PackageFamilyName").is_some_and(|name| name.eq_ignore_ascii_case(family));
    all.names().iter().any(|name| all.child(name).is_some_and(is_it))
}

/// The full name of its package
pub(super) fn full_name(id: &str) -> Option<String> {
    Some(package(id)?.Id().ok()?.FullName().ok()?.to_string())
}

fn package(id: &str) -> Option<Package> {
    let family = id.strip_prefix("program:store:")?;
    let is_it = |package: &Package| package.Id().and_then(|id| id.FamilyName()).is_ok_and(|name| name == family);
    packages().ok()?.into_iter().find(is_it)
}

/// `None` for parts of Windows itself, which it does not let go, and for packages that only belong to a program with an
/// uninstaller of its own.
fn read(package: &Package) -> Result<Option<Program>> {
    let signature = package.SignatureKind()?;
    if signature == PackageSignatureKind::System || package.EffectiveExternalPath().is_ok_and(|path| !path.is_empty()) {
        return Ok(None);
    }
    let text = |text: Result<HSTRING>| text.ok().map(|text| text.to_string()).filter(|text| !text.trim().is_empty());
    let id = package.Id()?;
    let name = id.Name()?.to_string();
    let title = text(package.DisplayName()).unwrap_or_else(|| name.clone());
    if signature == PackageSignatureKind::None && setups::is_web_app(&title) {
        return Ok(None);
    }
    Ok(Some(Program {
        id: format!("program:store:{}", id.FamilyName()?),
        kind: Kind::Store,
        title,
        publisher: text(package.PublisherDisplayName()),
        version: id.Version().ok().map(|v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision)),
        bytes: None,
        // 100 nanoseconds since 1601
        installed: package.InstalledDate().ok().map(|date| date.UniversalTime / 10_000_000 - 11_644_473_600),
        folder: text(package.InstalledPath()).map(PathBuf::from),
        preinstalled: known::came_along(Kind::Store, &name),
        needed: known::needed(Kind::Store, &name),
        admin: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::{Limits, run};
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    /// The apps are read on threads that never start COM themselves. When the last thread that did ends it, the libraries
    /// under them must stay, or the whole program ends. It only shows the first time a process asks, so one of its own
    /// does.
    #[test]
    fn the_apps_are_read_to_the_end_when_others_end_com() {
        let limits = Limits { timeout: Duration::from_secs(60), max_output: 1 << 16 };
        let args = ["--ignored", "--exact", "programs::store::tests::others_end_com"];
        let out = run(&std::env::current_exe().unwrap(), &args, limits, &AtomicBool::new(false)).unwrap();
        assert!(out.success() && out.stdout.contains("1 passed"), "{:?}", out.code);
    }

    #[test]
    #[ignore = "started by the test above, alone"]
    fn others_end_com() {
        // SAFETY: nothing is passed.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.unwrap();
        let apps = thread::spawn(packages).join().unwrap().unwrap();
        // SAFETY: belongs to the start above, on the same thread.
        unsafe { CoUninitialize() };
        apps.iter().for_each(|app| _ = read(app));
    }
}
