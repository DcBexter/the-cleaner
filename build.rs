//! Puts the icon into the Windows program, so that Explorer and the shortcuts show it.
fn main() {
    println!("cargo:rerun-if-changed=packaging/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new().set_icon("packaging/icon.ico").compile().expect("icon");
}
