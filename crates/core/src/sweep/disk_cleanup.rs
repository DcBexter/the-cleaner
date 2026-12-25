//! Runs parts of the disk cleanup of Windows. Its window (`cleanmgr`) only ends when somebody moves the mouse, so the
//! parts are called directly, through the interface that was made for them: `IEmptyVolumeCache`.

use super::Outcome;
use crate::progress::Progress;

#[cfg(unix)]
pub(super) fn run(_parts: &[&'static str], _progress: &Progress) -> Outcome {
    Outcome::stuck(crate::text::t("Gibt es nur unter Windows", "Only Windows has this"))
}

/// `parts` by their names in the registry, on the drive with Windows.
#[cfg(windows)]
pub(super) fn run(parts: &[&'static str], progress: &Progress) -> Outcome {
    // The parts want a thread of their own kind of COM, whatever the caller uses.
    std::thread::scope(|scope| {
        let work = scope.spawn(|| win::run(parts, progress));
        work.join().unwrap_or_else(|_| Outcome::stuck(crate::text::t("Fehler in Windows", "Error in Windows")))
    })
}

#[cfg(windows)]
mod win {
    use super::Outcome;
    use crate::progress::Progress;
    use crate::sweep::failed;
    use crate::system::reg::{Key, wide};
    use crate::text::t;
    use windows::Win32::Foundation::E_ABORT;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, CLSIDFromString, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::LegacyWindowsEnvironmentFeatures::{
        EMPTY_VOLUME_CACHE_FLAGS, IEmptyVolumeCache, IEmptyVolumeCache2, IEmptyVolumeCacheCallBack,
        IEmptyVolumeCacheCallBack_Impl,
    };
    use windows::core::{Interface, PCWSTR, PWSTR, Result, implement};

    const PARTS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches";

    pub(super) fn run(parts: &[&'static str], progress: &Progress) -> Outcome {
        // SAFETY: nothing is passed, the thread is ours and ends after this.
        if let Err(e) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
            return Outcome::stuck(failed(&e));
        }
        let mut done = Outcome::default();
        for part in parts {
            if progress.cancelled() {
                done.open = Some(t("Abgebrochen", "Cancelled"));
                break;
            }
            match clean(part, progress) {
                Ok((before, after)) => {
                    done.bytes += before.saturating_sub(after);
                    done.count += u64::from(after < before);
                    // Some keep the log they are writing, that is no failure.
                    if after > before / 10 {
                        done.open = Some(t("Windows hat einen Teil davon behalten", "Windows kept a part of it"));
                    }
                }
                Err(e) => done.open = Some(failed(&e)),
            }
        }
        if done.count == 0 && done.open.is_none() {
            done.open = Some(t("Windows gibt davon nichts frei", "Windows does not release any of it"));
        }
        // SAFETY: belongs to the start above. Everything made with it lived inside of `clean`.
        unsafe { CoUninitialize() };
        done
    }

    /// Bytes before and after. A part this Windows does not have holds nothing.
    fn clean(name: &str, progress: &Progress) -> Result<(u64, u64)> {
        let Some(key) = Key::open(&format!("{PARTS}\\{name}")) else { return Ok((0, 0)) };
        let Some(id) = key.text("", "") else { return Ok((0, 0)) };
        let watcher: IEmptyVolumeCacheCallBack = Watcher(progress).into();
        let Some(part) = open(&key, name, &id)? else { return Ok((0, 0)) };
        let (mut before, mut after) = (0, 0);
        // SAFETY: `before` is valid memory for the result, `watcher` lives until the end.
        unsafe {
            part.GetSpaceUsed(&mut before, &watcher)?;
            if before == 0 {
                return Ok((0, 0));
            }
            part.Purge(before, &watcher)?;
            let _ = part.Deactivate();
        }
        // A part remembers what it found, so a new one looks again.
        if let Some(part) = open(&key, name, &id)? {
            // SAFETY: as above.
            unsafe { part.GetSpaceUsed(&mut after, &watcher)? };
        }
        Ok((before, after))
    }

    /// `None` when the part says it has nothing to do here.
    fn open(key: &Key, name: &str, id: &str) -> Result<Option<IEmptyVolumeCache>> {
        let (id, name) = (wide(id), wide(name));
        let drive = wide(&format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned())));
        let mut texts = [PWSTR::null(); 3];
        let mut flags = EMPTY_VOLUME_CACHE_FLAGS(0);
        // SAFETY: all texts end with zero and live during the calls, `texts` and `flags` are valid memory for the
        // results. The part allocates the texts, they are freed below.
        let (part, state) = unsafe {
            let id = CLSIDFromString(PCWSTR(id.as_ptr()))?;
            let part: IEmptyVolumeCache = CoCreateInstance(&id, None, CLSCTX_INPROC_SERVER)?;
            let (volume, name) = (PCWSTR(drive.as_ptr()), PCWSTR(name.as_ptr()));
            let [title, about, button] = &mut texts;
            let state = match part.cast::<IEmptyVolumeCache2>() {
                Ok(new) => (Interface::vtable(&new).InitializeEx)(
                    new.as_raw(),
                    key.raw(),
                    volume,
                    name,
                    title,
                    about,
                    button,
                    &mut flags,
                ),
                Err(_) => {
                    (Interface::vtable(&part).Initialize)(part.as_raw(), key.raw(), volume, title, about, &mut flags)
                }
            };
            texts.iter().for_each(|text| CoTaskMemFree(Some(text.0.cast())));
            (part, state)
        };
        state.ok()?;
        // S_FALSE: nothing to delete
        Ok((state.0 == 0).then_some(part))
    }

    /// Stops the work as soon as the user cancels.
    #[implement(IEmptyVolumeCacheCallBack)]
    struct Watcher(*const Progress);

    impl Watcher {
        fn go_on(&self) -> Result<()> {
            // SAFETY: Windows only calls this while `clean` waits for the part, and `clean` holds the progress.
            if unsafe { (*self.0).cancelled() } { Err(E_ABORT.into()) } else { Ok(()) }
        }
    }

    impl IEmptyVolumeCacheCallBack_Impl for Watcher_Impl {
        fn ScanProgress(&self, _used: u64, _flags: u32, _status: &PCWSTR) -> Result<()> {
            self.go_on()
        }

        fn PurgeProgress(&self, _freed: u64, _to_free: u64, _flags: u32, _status: &PCWSTR) -> Result<()> {
            self.go_on()
        }
    }

    /// What each part says it would free, on a computer that is thrown away.
    #[cfg(test)]
    #[test]
    #[ignore = "asks parts of Windows"]
    fn show_the_parts() {
        // SAFETY: nothing is passed, the thread belongs to this test.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        let progress = Progress::new();
        let watcher: IEmptyVolumeCacheCallBack = Watcher(&progress).into();
        for name in Key::open(PARTS).unwrap().subkeys() {
            let key = Key::open(&format!("{PARTS}\\{name}")).unwrap();
            let id = key.text("", "").unwrap_or_default();
            let mut bytes = 0;
            let asked = open(&key, &name, &id).map(|part| {
                // SAFETY: `bytes` is valid memory for the result, `watcher` lives until the end.
                part.map(|part| unsafe { part.GetSpaceUsed(&mut bytes, &watcher) })
            });
            println!("{name}: {asked:?} {bytes}");
        }
    }
}
