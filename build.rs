//! Linker setup for the prebuilt ONNX Runtime (`ort`) on Apple Silicon.
//!
//! Its CoreML code uses `@available`, which needs `__isPlatformVersionAtLeast`
//! from Clang's runtime. rustc links with `-nodefaultlibs`, so Clang does not
//! add that library itself; Rust's own copy of the symbol in `std` is missing
//! from the thin-LTO release build. The linker takes only what it needs from
//! the archive, so passing it is harmless for builds that find the symbol.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");

    let cfg = |name: &str| std::env::var(name).unwrap_or_default();
    if cfg("CARGO_CFG_TARGET_OS") != "macos"
        || cfg("CARGO_CFG_TARGET_ARCH") != "aarch64"
        || std::env::var_os("CARGO_FEATURE_EMBEDDINGS").is_none()
    {
        return;
    }

    // The library is compiled for macOS 13.4; rustc's default is 11.0.
    println!("cargo:rustc-link-arg=-mmacosx-version-min=13.4");

    match clang_runtime() {
        Some(path) => println!("cargo:rustc-link-arg={path}"),
        None => println!("cargo:warning=libclang_rt.osx.a not found, linking may fail"),
    }
}

/// Path of `libclang_rt.osx.a` in the active Xcode toolchain.
fn clang_runtime() -> Option<String> {
    let output = Command::new("clang")
        .arg("--print-resource-dir")
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let dir = String::from_utf8(output.stdout).ok()?;
    let path = format!("{}/lib/darwin/libclang_rt.osx.a", dir.trim());
    std::path::Path::new(&path).is_file().then_some(path)
}
