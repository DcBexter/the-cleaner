//! Puts the icon into the Windows program, so that Explorer and the shortcuts show it, and says where its DLLs come from.
fn main() {
    println!("cargo:rerun-if-changed=packaging/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new().set_icon("packaging/icon.ico").compile().expect("icon");
    // Only from System32. Otherwise Windows looks beside the program first, and in the downloads folder anybody could
    // have put something there.
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
