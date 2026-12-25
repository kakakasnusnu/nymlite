//! Mirrors the legacy backend's `vpnd_compat.toml` handling: the daemon
//! version requirement is baked into the binary at compile time.
//!
//! Phase 5 also embeds the multi-size Windows application icon (the legacy
//! `icon.ico`) into the executable via a small `windres` resource pass. A
//! missing resource compiler is only a warning for dev/test profiles so unit
//! tests still build on machines without MinGW binutils; release builds fail
//! hard if the icon resource cannot be produced (this machine has Strawberry
//! Perl's copy).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let compat_file = manifest_dir.join("vpnd_compat.toml");
    println!("cargo:rerun-if-changed={}", compat_file.display());

    if let Ok(content) = fs::read_to_string(&compat_file) {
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
            // Fail closed: without a baked-in requirement the client
            // cannot verify daemon compatibility, and `daemon_state`
            // treats unknown as incompatible — a build like that would
            // ship permanently unable to connect. Refuse it instead.
            _ => panic!(
                "no version requirement found in `{}`; refusing to build a client \
                 that cannot check daemon compatibility",
                compat_file.display()
            ),
        }
    } else {
        panic!(
            "failed to read `{}`; refusing to build a client that cannot \
             check daemon compatibility",
            compat_file.display()
        );
    }

    bundle_daemon(&manifest_dir);
    embed_icon(&manifest_dir);
}

/// Embeds the bundled daemon payload (`daemon-payload.zip` +
/// `SHA256SUMS.txt`) into the binary via a generated `bundled.rs` in
/// OUT_DIR. The payload dir defaults to `tools/daemon/` at the
/// workspace root (two levels above this crate) and can be overridden
/// with `NYMLITE_DAEMON_PAYLOAD_DIR` (CI builds the payload into a
/// build dir; see `tools/daemon/build-payload.ps1 -OutDir`).
/// Missing files degrade to `None`/empty in debug builds only;
/// release builds fail closed — a release binary without the bundled
/// payload could never install the daemon (there is no download
/// fallback).
fn bundle_daemon(manifest_dir: &Path) {
    println!("cargo:rerun-if-env-changed=NYMLITE_DAEMON_PAYLOAD_DIR");
    let release = env::var("PROFILE").as_deref() != Ok("debug");
    // `tools/` lives at the workspace root, two levels above this crate.
    let dir = env::var_os("NYMLITE_DAEMON_PAYLOAD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../../tools/daemon"));
    let embed = |name: &str| -> String {
        let path = dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        if path.is_file() {
            format!(
                "Some(include_bytes!(\"{}\"))",
                path.to_string_lossy().replace('\\', "/")
            )
        } else if release {
            panic!(
                "bundled daemon file `{}` not found; release builds must embed the daemon payload \
                 (see tools/daemon/build-payload.ps1)",
                path.display()
            );
        } else {
            println!(
                "cargo:warning=bundled daemon file `{}` not found; debug build without bundled payload",
                path.display()
            );
            "None".to_owned()
        }
    };
    let embed_text = |name: &str| -> String {
        let path = dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        if path.is_file() {
            format!(
                "include_str!(\"{}\")",
                path.to_string_lossy().replace('\\', "/")
            )
        } else if release {
            panic!(
                "bundled daemon manifest `{}` not found; release builds must embed it",
                path.display()
            );
        } else {
            "\"\"".to_owned()
        }
    };
    let code = format!(
        "pub const BUNDLED_PAYLOAD: Option<&[u8]> = {};\n\
         pub const BUNDLED_PAYLOAD_SHA256SUMS: &str = {};\n",
        embed("daemon-payload.zip"),
        embed_text("SHA256SUMS.txt"),
    );
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let out = out_dir.join("bundled.rs");
    if let Err(e) = fs::write(&out, code) {
        panic!(
            "failed to write bundled-daemon manifest {}: {e}",
            out.display()
        );
    }
}

/// Compiles `src/assets/shell/icon.ico` into a COFF resource and links it into
/// the binary, so Explorer, the taskbar and Alt-Tab all see the multi-size
/// NymLite icon. Falls back to a warning for dev/test if `windres` is not
/// installed, but fails the release build when the resource is missing.
fn embed_icon(manifest_dir: &Path) {
    let icon = manifest_dir.join("src/assets/shell/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WINDRES");
    println!("cargo:rerun-if-env-changed=PROFILE");

    // Only the dev/test profile (`PROFILE == "debug"`) is warning-only.
    // Release and custom profiles (including custom profiles inheriting
    // release, whose names are not known here) must fail on a missing icon.
    let release = env::var("PROFILE").as_deref() != Ok("debug");
    let icon_missing = |message: String| -> ! {
        if release {
            panic!("{message}");
        }
        println!("cargo:warning={message}");
        std::process::exit(0);
    };

    if !icon.is_file() {
        icon_missing(format!(
            "app icon `{}` is missing; executable icon not embedded",
            icon.display()
        ));
    }

    let target = match env::var("CARGO_CFG_TARGET_ARCH")
        .unwrap_or_default()
        .as_str()
    {
        "x86_64" => "pe-x86-64",
        "x86" => "pe-i386",
        other => {
            icon_missing(format!(
                "no windres target mapping for `{other}`; executable icon not embedded"
            ));
        }
    };

    let windres = env::var_os("WINDRES")
        .map(PathBuf::from)
        .or_else(|| {
            let bundled = PathBuf::from(r"C:\Strawberry\c\bin\windres.exe");
            bundled.is_file().then_some(bundled)
        })
        .unwrap_or_else(|| PathBuf::from("windres"));

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out_dir.join("nymlite-icon.rc");
    let res_path = out_dir.join("nymlite-icon.res");
    let icon_for_rc = icon.to_string_lossy().replace('\\', "/");
    if let Err(err) = fs::write(&rc_path, format!("1 ICON \"{icon_for_rc}\"\n")) {
        icon_missing(format!("failed to write icon resource script: {err}"));
    }

    match Command::new(&windres)
        .arg(format!("--target={target}"))
        .arg("--input")
        .arg(&rc_path)
        .arg("--output")
        .arg(&res_path)
        .output()
    {
        Ok(output) if output.status.success() && res_path.is_file() => {
            let res = res_path.to_string_lossy().replace('\\', "/");
            // `bins` applies to the renamed `NymLite.exe` bin target too.
            println!("cargo:rustc-link-arg-bins={res}");
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            icon_missing(format!(
                "failed to compile app icon with {}: {}",
                windres.display(),
                stderr.trim()
            ));
        }
        Err(err) => {
            icon_missing(format!(
                "windres ({}) unavailable for app icon: {err}",
                windres.display()
            ));
        }
    }
}
