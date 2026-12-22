//! whisper.cpp's Metal code uses `@available(...)` checks. When the app
//! targets a macOS version older than the one being checked for, those call
//! `___isPlatformVersionAtLeast`, which lives in clang's runtime library.
//! clang links that library by itself; rustc's link line does not, so name
//! it here.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let Ok(output) = Command::new("clang").arg("--print-file-name=libclang_rt.osx.a").output() else {
        return;
    };
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let path = Path::new(&path);
    // When clang does not know the file it echoes the bare name back.
    if let (true, Some(dir)) = (path.is_absolute() && path.exists(), path.parent()) {
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rustc-link-lib=static=clang_rt.osx");
    }
}
