//! Windows only: embed the exe icon and version info. No-op on every other target.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../packaging/windows/P1Viewer.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // FileVersion/ProductVersion come from CARGO_PKG_VERSION.
    winresource::WindowsResource::new()
        .set_icon("../packaging/windows/P1Viewer.ico")
        .set("ProductName", "P1Viewer")
        .set("FileDescription", "P1Viewer")
        .set("OriginalFilename", "P1Viewer.exe")
        .compile()
        .or_else(|e| match cfg!(windows) {
            true => Err(e),
            // ponytail: cross-checking from macOS has no rc.exe; skip the icon there, Windows CI still fails hard.
            false => {
                println!("cargo:warning=skipped Windows resources: {e}");
                Ok(())
            }
        })
        .expect("embed Windows resources");
}
