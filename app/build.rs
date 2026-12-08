//! Windows only: embed the exe icon and version info. No-op on every other target.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../packaging/windows/Rawsight.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // FileVersion/ProductVersion come from CARGO_PKG_VERSION.
    winresource::WindowsResource::new()
        .set_icon("../packaging/windows/Rawsight.ico")
        .set("ProductName", "Rawsight")
        .set("FileDescription", "Rawsight")
        .set("OriginalFilename", "Rawsight.exe")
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
