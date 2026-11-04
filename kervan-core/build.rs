//! Compile-time build metadata for the version suffix.
//!
//! Captures `git describe --always --tags --dirty --broken` once per build
//! and exposes it as `KERVAN_BUILD_DESCRIBE` (read via `option_env!` in
//! `brand::BUILD_DESCRIBE`). Git-less or non-repo trees (tarball builds,
//! crates.io publishes) silently fall back to an empty suffix — the build
//! itself must never fail on missing metadata.

use std::process::Command;

fn main() {
    let describe = git_describe();
    println!("cargo:rustc-env=KERVAN_BUILD_DESCRIBE={describe}");
}

/// Runs `git describe` from the crate root (cargo sets the build-script cwd
/// to the package directory, which lives inside the repo). Any failure —
/// missing git, not a repository, corrupt refs with `--broken` — yields an
/// empty string rather than an error.
fn git_describe() -> String {
    let output = Command::new("git")
        .args(["describe", "--always", "--tags", "--dirty", "--broken"])
        .output();
    match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        _ => String::new(),
    }
}
