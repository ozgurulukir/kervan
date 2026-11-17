//! Compile-time build metadata for the version suffix.
//!
//! Captures `git describe --always --tags` once per build and exposes it as
//! `KERVAN_BUILD_DESCRIBE` (read via `option_env!` in `brand::BUILD_DESCRIBE`).
//! Git-less or non-repo trees (tarball builds, crates.io publishes) silently
//! fall back to an empty suffix — the build itself must never fail on missing
//! metadata.
//!
//! Change detection (#474): the suffix depends on the git state, not on crate
//! sources, so the build script declares the git metadata it reads as its
//! re-run inputs. Without this, cargo either re-runs the script on every
//! build (the old behaviour) or — worse — would freeze the stamp if the
//! script emitted a narrower `rerun-if` set. Release builds additionally
//! strip the `-dirty` / `-broken` markers: shipped binaries must not
//! advertise workspace state that says nothing about the tagged source they
//! were built from.

use std::process::Command;

fn main() {
    // Re-run whenever the git metadata that feeds the stamp can change.
    // Paths are relative to the package directory (cargo sets the build
    // script cwd to kervan-core/, the repo root is its parent).
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!("cargo:rerun-if-changed=../.git/refs");
    println!("cargo:rerun-if-env-changed=KERVAN_BUILD_DESCRIBE_OVERRIDE");

    let describe = git_describe();
    println!("cargo:rustc-env=KERVAN_BUILD_DESCRIBE={describe}");
}

/// Runs `git describe` from the crate root (cargo sets the build-script cwd
/// to the package directory, which lives inside the repo). Any failure —
/// missing git, not a repository, corrupt refs — yields an empty string
/// rather than an error. Release builds (cargo sets `PROFILE=release`) omit
/// the dirty/broken markers so published binaries never advertise
/// uncommitted-state suffixes.
fn git_describe() -> String {
    let release = std::env::var("PROFILE").is_ok_and(|p| p == "release");
    let mut describe = if release {
        run_describe(&["describe", "--always", "--tags"])
    } else {
        run_describe(&["describe", "--always", "--tags", "--dirty", "--broken"])
    };
    if release {
        describe = describe
            .trim_end_matches("-dirty")
            .trim_end_matches("-broken")
            .to_string();
    }
    describe
}

fn run_describe(args: &[&str]) -> String {
    let output = Command::new("git").args(args).output();
    match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        _ => String::new(),
    }
}
