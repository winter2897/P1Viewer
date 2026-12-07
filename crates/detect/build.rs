// pyke's static ONNX Runtime for macOS uses `@available` (CoreML EP), which needs
// `__isPlatformVersionAtLeast` from compiler-rt; rustc links with -nodefaultlibs, so add it.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = std::process::Command::new("clang")
        .arg("--print-resource-dir")
        .output()
        .expect("clang (Xcode CLT) not found");
    let dir = String::from_utf8(out.stdout).unwrap();
    println!("cargo:rustc-link-search=native={}/lib/darwin", dir.trim());
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
}
