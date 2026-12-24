//! Linker setup: the stack of the main thread on Windows, and the prebuilt ONNX
//! Runtime (`ort`) on Apple Silicon.
//!
//! Windows takes the size of the main thread's stack from the executable, 1 MB
//! unless the linker is told otherwise; Linux and macOS give it 8 MB. A debug
//! build needs more than 1 MB just to start (clap's generated code for all the
//! options has a frame of over 500 KB, the future of `run` over 200 KB), so
//! Windows gets the same 8 MB. A thread with a larger stack would not do: the
//! window of `--gui` must run on the main thread. The memory is only reserved,
//! not used.
//!
//! The ONNX Runtime's CoreML code uses `@available`, which needs `__isPlatformVersionAtLeast`
//! from Clang's runtime. rustc links with `-nodefaultlibs`, so Clang does not
//! add that library itself; Rust's own copy of the symbol in `std` is missing
//! from the thin-LTO release build. The linker takes only what it needs from
//! the archive, so passing it is harmless for builds that find the symbol.

use std::process::Command;

/// Stack of the main thread on Windows; `main.rs` has a test for it.
const WINDOWS_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");

    let cfg = |name: &str| std::env::var(name).unwrap_or_default();
    if cfg("CARGO_CFG_TARGET_OS") == "windows" {
        // Also for the test executable, so that the test sees it.
        if cfg("CARGO_CFG_TARGET_ENV") == "msvc" {
            println!("cargo:rustc-link-arg=/STACK:{WINDOWS_STACK_BYTES}");
        } else {
            println!("cargo:rustc-link-arg=-Wl,--stack,{WINDOWS_STACK_BYTES}");
        }
    }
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
