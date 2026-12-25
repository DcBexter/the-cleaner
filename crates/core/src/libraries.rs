//! Where Windows may take libraries (DLLs) from.

/// Only from Windows itself. Otherwise one that lies beside the program, as in the folder for downloads, would run along,
/// in the helper even with administrator rights. Call it first in `main`; `build.rs` does the same for those that are
/// loaded before. On Linux the system decides alone.
pub fn only_from_the_system() {
    #[cfg(windows)]
    {
        use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
        use windows::Win32::System::Threading::{ProcessImageLoadPolicy, SetProcessMitigationPolicy};
        // PreferSystem32Images, also for the libraries that other libraries bring along
        let prefer = 4u32;
        // SAFETY: one takes only a number, the other a number with its size. Should one fail, the other still counts, and
        // packaging/pruefen.ps1 finds out.
        unsafe {
            let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
            let _ =
                SetProcessMitigationPolicy(ProcessImageLoadPolicy, (&raw const prefer).cast(), size_of_val(&prefer));
        }
    }
}
