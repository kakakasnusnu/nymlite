//! Mirrors the legacy backend's `vpnd_compat.toml` handling: the daemon
//! version requirement is baked into the binary at compile time.

use std::{env, fs, path::PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let compat_file = manifest_dir.join("vpnd_compat.toml");
    println!("cargo:rerun-if-changed={}", compat_file.display());

    let Ok(content) = fs::read_to_string(&compat_file) else {
        println!(
            "cargo:warning=failed to read `{}`; daemon version check disabled",
            compat_file.display()
        );
        return;
    };

    let requirement = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "version").then(|| value.trim().trim_matches('"'))
        });

    match requirement {
        Some(req) if !req.is_empty() => println!("cargo:rustc-env=VPND_COMPAT_REQ={req}"),
        _ => println!(
            "cargo:warning=no version requirement found in `{}`; daemon version check disabled",
            compat_file.display()
        ),
    }
}
