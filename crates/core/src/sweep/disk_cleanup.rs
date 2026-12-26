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
        work.join().unwrap_or_else(|_| {
            Outcome::stuck(crate::text::t(
                "Windows konnte das nicht aufräumen. Starten Sie den Computer neu, und räumen Sie dann noch einmal auf",
                "Windows could not clean this up. Restart the computer, and then clean up again",
            ))
        })
    })
}

#[cfg(windows)]
mod win {
    use super::Outcome;
    use crate::key::{Key, wide};
    use crate::progress::Progress;
    use crate::sweep::failed;
    use crate::system;
    use crate::text::{Text, t};
    use windows::Win32::Foundation::E_ABORT;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, CLSIDFromString, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    #[cfg(test)]
    use windows::Win32::UI::LegacyWindowsEnvironmentFeatures::IEmptyVolumeCache_Impl;
    use windows::Win32::UI::LegacyWindowsEnvironmentFeatures::{
        EMPTY_VOLUME_CACHE_FLAGS, IEmptyVolumeCache, IEmptyVolumeCache2, IEmptyVolumeCacheCallBack,
        IEmptyVolumeCacheCallBack_Impl,
    };
    use windows::core::{Interface, PCWSTR, PWSTR, Result, implement};

    const PARTS: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches";

    pub(super) fn run(parts: &[&'static str], progress: &Progress) -> Outcome {
        // SAFETY: nothing is passed, the thread is ours and ends after this.
        if let Err(e) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
            return Outcome::stuck(failed(&e));
        }
        let mut done = Outcome::default();
        for part in parts {
            if progress.cancelled() {
                done.open = Some(cancelled());
                break;
            }
            match clean(part, progress) {
                Ok(Cleaned { freed, open }) => {
                    done.bytes += freed;
                    done.count += u64::from(freed > 0);
                    done.open = open.or(done.open);
                }
                Err(e) => done.open = Some(failed(&e)),
            }
        }
        if done.count == 0 && done.open.is_none() {
            done.open = Some(t("Windows gibt davon nichts frei", "Windows does not release any of it"));
        }
        // SAFETY: belongs to the start above. Everything made with it is gone, errors too: `clean` and the text of its error are done.
        unsafe { CoUninitialize() };
        done
    }

    fn cancelled() -> Text {
        t("Abgebrochen", "Cancelled")
    }

    /// What came of one part.
    #[derive(Debug, Default, PartialEq)]
    struct Cleaned {
        freed: u64,
        open: Option<Text>,
    }

    /// A part this Windows does not have holds nothing.
    fn clean(name: &str, progress: &Progress) -> Result<Cleaned> {
        let Some(key) = Key::open(&format!("{PARTS}\\{name}")) else { return Ok(Cleaned::default()) };
        let Some(id) = key.text("") else { return Ok(Cleaned::default()) };
        // A part remembers what it found, so a new one has to look again.
        empty(&|| open(&key, name, &id), progress)
    }

    fn empty(open: &dyn Fn() -> Result<Option<IEmptyVolumeCache>>, progress: &Progress) -> Result<Cleaned> {
        let watcher: IEmptyVolumeCacheCallBack = Watcher(progress).into();
        let Some(part) = open()? else { return Ok(Cleaned::default()) };
        let mut before = 0;
        // SAFETY: `before` is valid memory for the result, `watcher` lives until the end.
        let purged = unsafe {
            match part.GetSpaceUsed(&mut before, &watcher) {
                // Our own no comes back as an error.
                Err(_) if progress.cancelled() => return Ok(Cleaned { freed: 0, open: Some(cancelled()) }),
                Err(e) => return Err(e),
                Ok(()) if before == 0 => return Ok(Cleaned::default()),
                Ok(()) => {}
            }
            let purged = part.Purge(before, &watcher);
            let _ = part.Deactivate();
            purged
        };
        // Also after a failure or in the middle: what is gone by then is gone, and has to be in the report. Looking
        // again is not cancelled.
        let calm = Progress::new();
        let watcher: IEmptyVolumeCacheCallBack = Watcher(&calm).into();
        let mut after = 0;
        let looked = match open() {
            // SAFETY: as above.
            Ok(Some(part)) => unsafe { part.GetSpaceUsed(&mut after, &watcher) },
            other => other.map(|_| ()),
        };
        // Without an answer nothing is claimed.
        let after = if looked.is_ok() { after } else { before };
        let freed = before.saturating_sub(after);
        let open = match purged {
            // Some keep the log they are writing, that is no failure.
            _ if after <= before / 10 => None,
            _ if progress.cancelled() && freed > 0 => {
                Some(t("Abgebrochen, ein Teil ist schon weg", "Cancelled, a part is already gone"))
            }
            _ if progress.cancelled() => Some(cancelled()),
            Ok(()) => Some(t(
                "Einen Teil davon braucht Windows noch und hat ihn behalten. Zu tun ist nichts",
                "Windows still needs a part of it and has kept that. There is nothing to do",
            )),
            Err(e) => Some(failed(&e)),
        };
        Ok(Cleaned { freed, open })
    }

    /// `None` when the part says it has nothing to do here.
    fn open(key: &Key, name: &str, id: &str) -> Result<Option<IEmptyVolumeCache>> {
        let (id, name) = (wide(id), wide(name));
        let drive = wide(&format!("{}\\", system::drive()));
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

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::{AtomicU64, Ordering};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Registry::HKEY;
        use windows::core::Ref;

        /// A part that deletes in four steps and asks in between, as those of Windows do.
        #[implement(IEmptyVolumeCache)]
        struct Fake {
            left: *const AtomicU64,
            user: *const Progress,
        }

        impl IEmptyVolumeCache_Impl for Fake_Impl {
            fn Initialize(
                &self,
                _: HKEY,
                _: &PCWSTR,
                _: *mut PWSTR,
                _: *mut PWSTR,
                _: *mut EMPTY_VOLUME_CACHE_FLAGS,
            ) -> Result<()> {
                Ok(())
            }

            fn GetSpaceUsed(&self, used: *mut u64, watcher: Ref<IEmptyVolumeCacheCallBack>) -> Result<()> {
                // SAFETY: the test holds the number longer than the part, `used` is valid memory for the result.
                unsafe {
                    watcher.unwrap().ScanProgress(0, 0, PCWSTR::null())?;
                    *used = (*self.left).load(Ordering::Relaxed);
                }
                Ok(())
            }

            fn Purge(&self, bytes: u64, watcher: Ref<IEmptyVolumeCacheCallBack>) -> Result<()> {
                for _ in 0..4 {
                    // SAFETY: the test holds both longer than the part.
                    unsafe {
                        watcher.unwrap().PurgeProgress(0, bytes, 0, PCWSTR::null())?;
                        (*self.left).fetch_sub(bytes / 4, Ordering::Relaxed);
                        self.user.as_ref().inspect(|user| user.cancel());
                    }
                }
                Ok(())
            }

            fn ShowProperties(&self, _: HWND) -> Result<()> {
                Ok(())
            }

            fn Deactivate(&self) -> Result<EMPTY_VOLUME_CACHE_FLAGS> {
                Ok(EMPTY_VOLUME_CACHE_FLAGS(0))
            }
        }

        /// The way back to the old Windows is gone with the first files, so nobody may read that nothing happened.
        #[test]
        fn what_is_gone_before_cancelling_is_in_the_report() {
            let (left, progress) = (AtomicU64::new(400), Progress::new());
            let run = |user: *const Progress| {
                empty(&|| Ok((left.load(Ordering::Relaxed) > 0).then(|| Fake { left: &left, user }.into())), &progress)
            };
            let cancelled = run(&progress).unwrap();
            assert_eq!(
                (cancelled.freed, cancelled.open.unwrap().en.as_str()),
                (100, "Cancelled, a part is already gone")
            );
            // Already while Windows measures: nothing is gone, and it is no failure of Windows.
            let nothing = Cleaned { freed: 0, open: Some(t("Abgebrochen", "Cancelled")) };
            assert_eq!(run(std::ptr::null()), Ok(nothing));
            let progress = Progress::new();
            let part = Fake { left: &left, user: std::ptr::null() };
            let part: IEmptyVolumeCache = part.into();
            let all = empty(&|| Ok((left.load(Ordering::Relaxed) > 0).then(|| part.clone())), &progress).unwrap();
            assert_eq!(all, Cleaned { freed: 300, open: None });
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
        for name in Key::open(PARTS).unwrap().names() {
            let key = Key::open(&format!("{PARTS}\\{name}")).unwrap();
            let id = key.text("").unwrap_or_default();
            let mut bytes = 0;
            let asked = open(&key, &name, &id).map(|part| {
                // SAFETY: `bytes` is valid memory for the result, `watcher` lives until the end.
                part.map(|part| unsafe { part.GetSpaceUsed(&mut bytes, &watcher) })
            });
            println!("{name}: {asked:?} {bytes}");
        }
    }
}
