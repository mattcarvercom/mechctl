//! Computes the build's version string.
//!
//! - `MECHCTL_BUILD_VERSION` overrides everything (packagers, CI).
//! - A clean checkout of the tag `v<workspace version>` is exactly `<version>`.
//! - Anything else is `<version>+g<short hash>`, plus `.dirty` if the tracked
//!   files have uncommitted changes, so a soak-tested binary can be traced.
//! - Without git (a source tarball) it is just `<version>`.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    let pkg = std::env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=MECHCTL_BUILD_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
    if let Some(gd) = git(&["rev-parse", "--git-dir"]) {
        for f in ["HEAD", "refs", "packed-refs"] {
            println!("cargo:rerun-if-changed={gd}/{f}");
        }
    }

    let version = match std::env::var("MECHCTL_BUILD_VERSION").ok().filter(|v| !v.trim().is_empty()) {
        Some(v) => v.trim().to_string(),
        None => match git(&["rev-parse", "--short=7", "HEAD"]) {
            None => pkg,
            Some(hash) => {
                let exact = git(&["describe", "--tags", "--exact-match", "--match", &format!("v{pkg}")]).is_some();
                let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
                if exact && !dirty {
                    pkg
                } else {
                    format!("{pkg}+g{hash}{}", if dirty { ".dirty" } else { "" })
                }
            }
        },
    };
    println!("cargo:rustc-env=MECH_VERSION={version}");
}
