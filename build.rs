//! Puts icon and name into the Windows programs, so that Explorer, the shortcuts and the question for administrator
//! rights show them, and says where their DLLs come from.
fn main() {
    println!("cargo:rerun-if-changed=packaging/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("packaging/icon.ico")
        .set("ProductName", "The Cleaner")
        .set("FileDescription", "The Cleaner")
        .compile()
        .expect("icon");
    // Only from System32. Otherwise Windows looks beside the program first, and in the downloads folder anybody could
    // have put something there.
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        // Some of these bring along others, which Windows would still look for beside the program before `main`. So all
        // that do not belong to its core (KnownDLLs) come when they are needed. Not every program needs each of them.
        let later = "crypt32 dwmapi dwrite dxgi msi opengl32 powrprof propsys psapi uiautomationcore userenv uxtheme version \
                     virtdisk";
        for library in later.split(' ') {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}.dll");
        }
        println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
