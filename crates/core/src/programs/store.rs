//! Apps from the Microsoft Store and other packages of the same kind, only those of this user.

use super::{Kind, Program, known};
use crate::finding::Uninstaller;
use std::path::PathBuf;
use std::thread;
use windows::ApplicationModel::{Package, PackageSignatureKind};
use windows::Management::Deployment::{PackageManager, PackageTypes};
use windows::core::{HSTRING, Result};

/// Asking for the name of an app takes the longest. So a few threads share the work.
const THREADS: usize = 8;

fn packages() -> Vec<Package> {
    // The empty text means the current user. Frameworks, languages and other parts are left out by the system.
    let all = PackageManager::new()
        .and_then(|manager| manager.FindPackagesByUserSecurityIdWithPackageTypes(&HSTRING::new(), PackageTypes::Main));
    all.map(|all| all.into_iter().collect()).unwrap_or_default()
}

pub(super) fn list(found: &(dyn Fn(Program) + Sync)) {
    let packages = packages();
    thread::scope(|scope| {
        for part in packages.chunks(packages.len().div_ceil(THREADS).max(1)) {
            scope.spawn(move || part.iter().filter_map(read).for_each(found));
        }
    });
}

pub(super) fn find(id: &str) -> Option<Program> {
    read(&package(id)?)
}

pub(super) fn uninstaller(id: &str) -> Option<Uninstaller> {
    Some(Uninstaller::Store(package(id)?.Id().ok()?.FullName().ok()?.to_string()))
}

fn package(id: &str) -> Option<Package> {
    let family = id.strip_prefix("program:store:")?;
    let is_it = |package: &Package| package.Id().and_then(|id| id.FamilyName()).is_ok_and(|name| name == family);
    packages().into_iter().find(is_it)
}

/// `None` for parts of Windows itself, which it does not let go, and for packages that only belong to a program with an
/// uninstaller of its own.
fn read(package: &Package) -> Option<Program> {
    if package.SignatureKind().ok()? == PackageSignatureKind::System
        || package.EffectiveExternalPath().is_ok_and(|path| !path.is_empty())
    {
        return None;
    }
    let text = |text: Result<HSTRING>| text.ok().map(|text| text.to_string()).filter(|text| !text.trim().is_empty());
    let id = package.Id().ok()?;
    let name = text(id.Name())?;
    Some(Program {
        id: format!("program:store:{}", text(id.FamilyName())?),
        kind: Kind::Store,
        title: text(package.DisplayName()).unwrap_or_else(|| name.clone()),
        publisher: text(package.PublisherDisplayName()),
        version: id.Version().ok().map(|v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision)),
        bytes: None,
        // 100 nanoseconds since 1601
        installed: package.InstalledDate().ok().map(|date| date.UniversalTime / 10_000_000 - 11_644_473_600),
        folder: text(package.InstalledPath()).map(PathBuf::from),
        preinstalled: known::without(Kind::Store, &name).is_some(),
        needed: known::needed(Kind::Store, &name),
        admin: false,
    })
}
