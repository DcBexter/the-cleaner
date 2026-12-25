//! Folders that are write protected against their own user. Go does that to everything in its module cache, and on Linux
//! nothing in such a folder can be deleted or moved, whatever the rights of the files are.

use crate::context;
use crate::finding::FileSet;
use crate::places;
use rust_bausteine::files::{self, Entry, Go};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

/// Lets the user write to all folders of a set that goes as a whole. Links are not followed.
pub(super) fn folders(set: &FileSet) {
    // With administrator rights nobody is stopped, and somebody else may exchange a folder for a link meanwhile.
    if !set.whole || context::is_elevated() || places::now().guard(set.clone()).is_none() {
        return;
    }
    let unlock = |folder: &Path| {
        // SAFETY: geteuid takes nothing and cannot fail.
        let user = unsafe { libc::geteuid() };
        if let Ok(meta) = fs::symlink_metadata(folder)
            && meta.is_dir()
            && meta.uid() == user
            && meta.mode() & 0o700 != 0o700
        {
            let _ = fs::set_permissions(folder, fs::Permissions::from_mode(meta.mode() | 0o700));
        }
    };
    unlock(&set.folder);
    // A folder is reported before it is entered.
    files::walk(&set.folder, &|entry: &Entry| {
        if entry.is_folder && !entry.is_link {
            unlock(&entry.folder.join(entry.name));
        }
        Go::Into
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Way;

    #[test]
    fn a_locked_folder_can_be_deleted_afterwards() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("toolchain");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("bin/go"), "x").unwrap();
        for folder in [root.join("bin"), root.clone()] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
        }
        if !context::is_elevated() {
            assert!(fs::remove_file(root.join("bin/go")).is_err());
        }
        folders(&FileSet { whole: true, ..FileSet::all(root.clone(), Way::ForGood) });
        assert!(context::is_elevated() || fs::remove_file(root.join("bin/go")).is_ok());
    }
}
