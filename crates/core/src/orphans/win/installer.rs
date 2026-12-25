//! Packages in `%WinDir%\Installer` that no installed program refers to any more. Windows keeps a copy of every
//! package there to repair and to remove the program later, and sometimes forgets to clear it away.

use super::Computer;
use super::key::{Key, text_of};
use crate::context::{Context, is_elevated};
use crate::finding::{Area, FileSet, Finding, Part, Risk, Way};
use crate::orphans::command::Probe;
use crate::text::t;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, ERROR_UNKNOWN_PROPERTY};
use windows::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLPROPERTY_LOCALPACKAGE, MSIINSTALLCONTEXT, MSIINSTALLCONTEXT_ALL, MSIINSTALLCONTEXT_MACHINE,
    MSIPATCHSTATE_ALL, MsiEnumPatchesExW, MsiEnumProductsExW, MsiGetPatchInfoExW, MsiGetProductInfoExW,
};
use windows::core::{PCWSTR, PWSTR, w};

/// An installation puts its package there first and registers it at the end.
const DAYS: u32 = 7;

pub fn find(cx: &Context, computer: &Computer, found: &(dyn Fn(Finding) + Sync)) {
    let Some(root) = computer.probe(true).var("SystemRoot") else { return };
    let folder = Path::new(&root).join("Installer");
    let packages = packages(&folder);
    // Nobody but Windows Installer knows for certain, and it only tells administrators about all users. Without those
    // rights the registry says what there will be to do; the helper then asks again and decides on its own.
    let Some(used) = registered().and_then(|mut used| {
        if is_elevated() {
            used.extend(told_by_windows()?);
        }
        Some(used)
    }) else {
        return;
    };
    let orphans: Vec<_> = packages.into_iter().filter(|package| !used.contains(&package.name.to_lowercase())).collect();
    if orphans.is_empty() {
        return;
    }
    let only = orphans.iter().map(|package| package.name.clone()).collect();
    let set = FileSet { only, deep: false, older_than_days: Some(DAYS), ..FileSet::all(folder.clone(), Way::Bin) };
    let finding = Finding::of_files(
        cx,
        "orphan:installer",
        Area::Orphans,
        Risk::Touchy,
        t("Installationsdateien ohne Programm", "Installer files without a program"),
        t(
            "Pakete, die Windows zum Reparieren und Entfernen von Programmen aufhebt. Auf diese verweist kein Programm mehr.",
            "Packages Windows keeps to repair and remove programs. No program refers to these any more.",
        ),
        t("Sie liegen dann im Papierkorb.", "They are in the recycle bin then."),
        vec![set],
    );
    if let Some(finding) = finding {
        let parts =
            orphans.iter().map(|package| Part::new(folder.join(&package.name).display().to_string(), package.bytes));
        let (bytes, count, parts) = (finding.bytes, finding.count, parts.collect());
        found(finding.measured(bytes, count, parts));
    }
}

struct Package {
    name: String,
    bytes: u64,
}

/// The packages and patches in the folder that are old enough. A copied file may carry an old date of change, so the
/// day it was created counts too.
fn packages(folder: &Path) -> Vec<Package> {
    let old = |time: std::io::Result<SystemTime>| {
        let age = time.ok().and_then(|time| time.elapsed().ok());
        age.is_some_and(|age| age > Duration::from_secs(u64::from(DAYS) * 24 * 60 * 60))
    };
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let package = |entry: fs::DirEntry| {
        let name = entry.file_name().into_string().ok()?;
        let lower = name.to_lowercase();
        let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
        let fits = (lower.ends_with(".msi") || lower.ends_with(".msp")) && old(meta.modified()) && old(meta.created());
        fits.then_some(Package { name, bytes: meta.len() })
    };
    entries.filter_map(package).collect()
}

/// The names of all packages the registry names, for all users. `None` when a part of it cannot be read.
fn registered() -> Option<HashSet<String>> {
    let users = Key::open(r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData")?;
    let mut used = HashSet::new();
    let mut add = |list: &Key, inner: &str| -> Option<()> {
        for name in list.all_names()? {
            let Some(entry) = list.try_child(&format!("{name}{inner}")).ok()? else { continue };
            if let Some(package) = entry.try_value("LocalPackage").ok()? {
                used.insert(file_name(&text_of(&package)?));
            }
        }
        Some(())
    };
    for user in users.all_names()? {
        let user = users.try_child(&user).ok()??;
        if let Some(products) = user.try_child("Products").ok()? {
            add(&products, r"\InstallProperties")?;
        }
        if let Some(patches) = user.try_child("Patches").ok()? {
            add(&patches, "")?;
        }
    }
    // Not a single one: then something is wrong with the list and not with the files.
    (!used.is_empty()).then_some(used)
}

/// The same from Windows Installer itself. `None` as soon as it does not answer a question.
fn told_by_windows() -> Option<HashSet<String>> {
    const EVERYONE: PCWSTR = w!("S-1-1-0");
    let mut used = HashSet::new();
    for index in 0.. {
        let (mut product, mut context) = ([0u16; 39], MSIINSTALLCONTEXT::default());
        let (mut user, mut len) = ([0u16; 256], 256);
        // SAFETY: the buffers have the lengths Windows asks for or is told.
        let rc = unsafe {
            MsiEnumProductsExW(
                None,
                EVERYONE,
                MSIINSTALLCONTEXT_ALL.0 as u32,
                index,
                Some(&mut product),
                Some(&mut context),
                Some(PWSTR(user.as_mut_ptr())),
                Some(&mut len),
            )
        };
        if rc == ERROR_NO_MORE_ITEMS.0 {
            break;
        }
        if rc != ERROR_SUCCESS.0 {
            return None;
        }
        let user = user_of(&user, context);
        // SAFETY: all texts end with zero, `value` and `len` come from `property`.
        used.extend(property(|value, len| unsafe {
            MsiGetProductInfoExW(
                PCWSTR(product.as_ptr()),
                user,
                context,
                INSTALLPROPERTY_LOCALPACKAGE,
                Some(value),
                Some(len),
            )
        })?);
    }
    for index in 0.. {
        let (mut patch, mut product) = ([0u16; 39], [0u16; 39]);
        let (mut user, mut len, mut context) = ([0u16; 256], 256, MSIINSTALLCONTEXT::default());
        // SAFETY: as above.
        let rc = unsafe {
            MsiEnumPatchesExW(
                None,
                EVERYONE,
                MSIINSTALLCONTEXT_ALL.0 as u32,
                MSIPATCHSTATE_ALL.0 as u32,
                index,
                Some(&mut patch),
                Some(&mut product),
                Some(&mut context),
                Some(PWSTR(user.as_mut_ptr())),
                Some(&mut len),
            )
        };
        if rc == ERROR_NO_MORE_ITEMS.0 {
            break;
        }
        if rc != ERROR_SUCCESS.0 {
            return None;
        }
        let user = user_of(&user, context);
        // SAFETY: as above.
        used.extend(property(|value, len| unsafe {
            MsiGetPatchInfoExW(
                PCWSTR(patch.as_ptr()),
                PCWSTR(product.as_ptr()),
                user,
                context,
                INSTALLPROPERTY_LOCALPACKAGE,
                Some(value),
                Some(len),
            )
        })?);
    }
    Some(used)
}

/// A program of the computer belongs to no user, and Windows Installer wants to hear exactly that.
fn user_of(user: &[u16], context: MSIINSTALLCONTEXT) -> PCWSTR {
    if context == MSIINSTALLCONTEXT_MACHINE { PCWSTR::null() } else { PCWSTR(user.as_ptr()) }
}

/// Asks for one property. `Some(None)` when there is no package, `None` when there is no answer.
fn property(ask: impl Fn(PWSTR, *mut u32) -> u32) -> Option<Option<String>> {
    let mut value = vec![0u16; 1024];
    let mut len = value.len() as u32;
    let rc = ask(PWSTR(value.as_mut_ptr()), &mut len);
    if rc == ERROR_UNKNOWN_PROPERTY.0 {
        return Some(None);
    }
    if rc != ERROR_SUCCESS.0 {
        return None;
    }
    let path = String::from_utf16_lossy(value.get(..len as usize)?);
    Some((!path.is_empty()).then(|| file_name(&path)))
}

/// Only the name counts. Then it does not matter how the folder is written, and a package that lies elsewhere at most
/// keeps one of the same name here.
fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_is_known_by_its_name() {
        assert_eq!(file_name(r"C:\WINDOWS\Installer\1A2B.msi"), "1a2b.msi");
        assert_eq!(file_name("1a2b.MSP"), "1a2b.msp");
    }

    /// Every answer has to count, or nothing does.
    #[test]
    fn a_property_without_an_answer_ends_it() {
        assert_eq!(property(|_, _| ERROR_UNKNOWN_PROPERTY.0), Some(None));
        assert_eq!(property(|_, _| 5), None);
        let path = "C:\\x\\A.msi".encode_utf16().collect::<Vec<_>>();
        let answer = |value: PWSTR, len: *mut u32| {
            // SAFETY: `property` has room for a thousand characters.
            unsafe {
                value.0.copy_from_nonoverlapping(path.as_ptr(), path.len());
                *len = path.len() as u32;
            }
            0
        };
        assert_eq!(property(answer), Some(Some("a.msi".into())));
    }

    /// Both lists must name the same packages. Only administrators are told about all users.
    #[test]
    fn system_windows_installer_and_the_registry_agree() {
        if std::env::var_os("CLEANER_SYSTEM_TESTS").is_none() {
            return;
        }
        let told = told_by_windows().expect("a complete list");
        let registered = registered().expect("a readable registry");
        let missing: Vec<_> = told.difference(&registered).collect();
        assert!(!told.is_empty() && missing.is_empty(), "only Windows Installer knows {missing:?}");
    }
}
