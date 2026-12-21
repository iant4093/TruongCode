use std::env;
use std::io;
use std::path::PathBuf;
use std::process::Command;

// Keep AVFoundation and Speech callbacks on their native side of the ABI.
// No extra compiler is needed beyond the Apple SDK used by Tauri itself.
fn build_mac_speech() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=src/dictation/macos.m");
    println!("cargo:rerun-if-changed=Info.plist");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let object = out.join("dictation.o");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH")?.as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => return Err(io::Error::other("Unsupported macOS architecture").into()),
    };
    // Tauri can pass the Intel deployment floor to an Apple silicon build.
    // Match rustc's arm64 minimum. Older Intel builds still need the runtime
    // version checks in the Objective-C availability guards.
    let minimum = if arch == "arm64" { "11.0" } else { "10.13" };
    let deployment = env::var("MACOSX_DEPLOYMENT_TARGET")
        .ok()
        .filter(|version| !(arch == "arm64" && version.starts_with("10.")))
        .unwrap_or_else(|| minimum.to_owned());
    let status = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "clang",
            "-fobjc-arc",
            "-fblocks",
            "-Wall",
            "-Werror",
            "-arch",
            arch,
        ])
        .arg(format!("-mmacosx-version-min={deployment}"))
        .args(["-c", "src/dictation/macos.m", "-o"])
        .arg(&object)
        .status()?;
    if !status.success() {
        return Err(io::Error::other("Failed to compile the Apple speech adapter").into());
    }
    let status = Command::new("xcrun")
        .args(["ar", "rcs"])
        .arg(out.join("libtc_speech.a"))
        .arg(&object)
        .status()?;
    if !status.success() {
        return Err(io::Error::other("Failed to archive the Apple speech adapter").into());
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=tc_speech");
    // Rust links with -nodefaultlibs. When targeting macOS 10.13/10.14,
    // Clang's @available emits __isPlatformVersionAtLeast from compiler-rt.
    // Resolve the matching Apple SDK runtime and let the linker pull only
    // the needed objects. Never embed the full compiler runtime in the rlib.
    if arch == "x86_64" {
        let output = Command::new("xcrun")
            .args([
                "--sdk",
                "macosx",
                "clang",
                "-arch",
                arch,
                "--print-file-name=libclang_rt.osx.a",
            ])
            .output()?;
        let runtime = PathBuf::from(String::from_utf8(output.stdout)?.trim());
        let parent = runtime
            .parent()
            .filter(|_| output.status.success() && runtime.is_absolute() && runtime.is_file())
            .ok_or_else(|| io::Error::other("Cannot locate the macOS Clang runtime"))?;
        println!("cargo:rustc-link-search=native={}", parent.display());
        println!("cargo:rustc-link-lib=static:-bundle=clang_rt.osx");
    }
    for framework in ["Foundation", "AppKit", "AVFoundation", "Speech"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if env::var("CARGO_CFG_TARGET_OS")? == "macos" {
        build_mac_speech()?;
    }
    tauri_build::build();
    Ok(())
}
