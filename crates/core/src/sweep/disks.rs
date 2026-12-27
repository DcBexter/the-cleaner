//! Makes the file of a virtual disk (WSL, Docker) smaller. Windows itself does it (`CompactVirtualDisk`, the same as
//! "compact vdisk" of diskpart), and needs no administrator rights for it. Nothing inside is deleted.

use super::{Outcome, failed};
use crate::progress::Progress;
use crate::text::t;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, HANDLE, WIN32_ERROR,
};
use windows::Win32::Storage::Vhd::{
    COMPACT_VIRTUAL_DISK_FLAG_NONE, CompactVirtualDisk, GetVirtualDiskOperationProgress, OPEN_VIRTUAL_DISK_FLAG_NONE,
    OpenVirtualDisk, VIRTUAL_DISK_ACCESS_METAOPS, VIRTUAL_DISK_PROGRESS, VIRTUAL_STORAGE_TYPE,
    VIRTUAL_STORAGE_TYPE_DEVICE_VHDX, VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
};
use windows::Win32::System::IO::{CancelIoEx, OVERLAPPED};
use windows::core::HSTRING;

struct Open(HANDLE);

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: the handle comes from OpenVirtualDisk and is closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub(super) fn shrink(path: &Path, progress: &Progress) -> Outcome {
    match compact(path, progress) {
        Ok(bytes) => Outcome { bytes, count: 1, ..Outcome::default() },
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => Outcome::stuck(t(
            "WSL oder Docker benutzt die Festplatte noch. Beenden Sie Docker, geben Sie im Terminal „wsl --shutdown“ ein, \
             und räumen Sie dann noch einmal auf",
            "WSL or Docker still uses the disk. Quit Docker, type “wsl --shutdown” in the terminal, and then clean up \
             again",
        )),
        Err(e) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED.0 as i32) => {
            Outcome::stuck(t("Abgebrochen, die Daten sind unverändert", "Cancelled, the data is unchanged"))
        }
        Err(e) => Outcome::stuck(failed(&e)),
    }
}

/// How much smaller the file is afterwards.
fn compact(path: &Path, progress: &Progress) -> io::Result<u64> {
    // With administrator rights no link may lead to another file.
    let real = fs::canonicalize(path)?;
    if !fs::symlink_metadata(path)?.is_file() || !crate::places::same(path, &real) {
        return Err(io::Error::other("not a plain file"));
    }
    let before = fs::metadata(path)?.len();
    let done = |code: WIN32_ERROR| {
        if code == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(code.0 as i32)) }
    };
    let kind = VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    };
    let mut handle = HANDLE::default();
    // SAFETY: all pointers are valid during the call, the text ends with zero.
    done(unsafe {
        OpenVirtualDisk(
            &kind,
            &HSTRING::from(path),
            VIRTUAL_DISK_ACCESS_METAOPS,
            OPEN_VIRTUAL_DISK_FLAG_NONE,
            None,
            &mut handle,
        )
    })?;
    let disk = Open(handle);
    // Windows writes to it until the work is done, so nobody but Windows holds it meanwhile.
    let work = Box::into_raw(Box::new(OVERLAPPED::default()));
    // SAFETY: the handle is open, and `work` stays valid until it is given back below.
    let started = unsafe { CompactVirtualDisk(disk.0, COMPACT_VIRTUAL_DISK_FLAG_NONE, None, Some(work)) };
    let ended = if started == ERROR_IO_PENDING { wait(&disk, work, progress)? } else { started };
    // SAFETY: made by `into_raw` above. Windows has said that the work is over, so this is the only pointer left.
    drop(unsafe { Box::from_raw(work) });
    done(ended)?;
    drop(disk);
    Ok(before.saturating_sub(fs::metadata(path)?.len()))
}

/// Waits for the end and says how it went. An error means that Windows no longer tells about the work. It may go on then, so
/// `work` must never be given back: these few bytes stay behind.
fn wait(disk: &Open, work: *mut OVERLAPPED, progress: &Progress) -> io::Result<WIN32_ERROR> {
    loop {
        let mut state = VIRTUAL_DISK_PROGRESS::default();
        // SAFETY: handle and `work` belong to the running work, `state` is valid memory for the answer.
        let asked = unsafe { GetVirtualDiskOperationProgress(disk.0, work, &mut state) };
        if asked == ERROR_SUCCESS && state.OperationStatus != ERROR_IO_PENDING.0 {
            return Ok(WIN32_ERROR(state.OperationStatus));
        }
        if asked != ERROR_SUCCESS || progress.flag().load(Ordering::Relaxed) {
            // SAFETY: as above. The loop goes on until Windows says that it has stopped.
            let _ = unsafe { CancelIoEx(disk.0, Some(work)) };
        }
        if asked != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(asked.0 as i32));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use windows::Win32::Storage::Vhd::{
        CREATE_VIRTUAL_DISK_FLAG_NONE, CREATE_VIRTUAL_DISK_PARAMETERS, CREATE_VIRTUAL_DISK_PARAMETERS_0,
        CREATE_VIRTUAL_DISK_PARAMETERS_0_1, CREATE_VIRTUAL_DISK_VERSION_2, CreateVirtualDisk, VIRTUAL_DISK_ACCESS_NONE,
    };

    const MB: u64 = 1024 * 1024;

    /// A real, empty disk with room for 64 MB, made by Windows.
    fn create(path: &Path) {
        let kind = VIRTUAL_STORAGE_TYPE {
            DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
            VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
        };
        let size = CREATE_VIRTUAL_DISK_PARAMETERS_0_1 {
            MaximumSize: 64 * MB,
            BlockSizeInBytes: MB as u32,
            SectorSizeInBytes: 512,
            ..Default::default()
        };
        let wanted = CREATE_VIRTUAL_DISK_PARAMETERS {
            Version: CREATE_VIRTUAL_DISK_VERSION_2,
            Anonymous: CREATE_VIRTUAL_DISK_PARAMETERS_0 { Version2: size },
        };
        let mut handle = HANDLE::default();
        // SAFETY: all pointers are valid during the call, the text ends with zero.
        let made = unsafe {
            CreateVirtualDisk(
                &kind,
                &HSTRING::from(path),
                VIRTUAL_DISK_ACCESS_NONE,
                None,
                CREATE_VIRTUAL_DISK_FLAG_NONE,
                0,
                &wanted,
                None,
                &mut handle,
            )
        };
        assert_eq!(made, ERROR_SUCCESS);
        drop(Open(handle));
    }

    /// Gives `count` blocks a place at the end of the file and marks them as given back, as WSL leaves them behind.
    fn leave_empty_blocks(path: &PathBuf, count: u64) {
        let mut file = fs::read(path).unwrap();
        let regions = &file[192 * 1024..];
        let table = (0..2).map(|n| &regions[16 + 32 * n..48 + 32 * n]).find(|entry| entry[0] == 0x66).unwrap();
        let table = u64::from_le_bytes(table[16..24].try_into().unwrap()) as usize;
        let end = (file.len() as u64).div_ceil(MB);
        for n in 0..count {
            let entry = ((end + n) << 20) | 3;
            file[table + 8 * n as usize..][..8].copy_from_slice(&entry.to_le_bytes());
        }
        file.resize(((end + count) * MB) as usize, 7);
        fs::write(path, file).unwrap();
    }

    #[test]
    fn a_disk_gets_smaller_and_says_by_how_much() {
        let dir = tempfile::tempdir().unwrap();
        let path = fs::canonicalize(dir.path()).unwrap().join("disk.vhdx");
        let path = PathBuf::from(path.to_str().unwrap().trim_start_matches(r"\\?\"));
        create(&path);
        leave_empty_blocks(&path, 40);
        let before = fs::metadata(&path).unwrap().len();
        let outcome = shrink(&path, &Progress::new());
        assert_eq!(outcome.open, None);
        assert!(outcome.bytes >= 39 * MB, "{} of {before}", outcome.bytes);
        assert_eq!(fs::metadata(&path).unwrap().len(), before - outcome.bytes);
    }

    #[test]
    fn when_windows_no_longer_tells_the_memory_is_not_given_back() {
        // A handle that is no disk: the very first question fails.
        let file = Open(HANDLE::default());
        let work = Box::into_raw(Box::new(OVERLAPPED::default()));
        assert!(wait(&file, work, &Progress::new()).is_err());
        // SAFETY: still valid, nobody freed it. There never was any work, so it can go now.
        drop(unsafe { Box::from_raw(work) });
    }

    #[test]
    fn what_is_no_disk_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.vhdx");
        fs::write(&path, "my notes").unwrap();
        assert!(shrink(&path, &Progress::new()).open.is_some());
        assert!(shrink(&dir.path().join("missing"), &Progress::new()).open.is_some());
        assert_eq!(fs::read(&path).unwrap(), b"my notes");
    }
}
