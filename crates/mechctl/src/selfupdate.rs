//! `mechctl self-update`: install a release the window has downloaded. Run through pkexec, so as root.
//!
//! The window already checked the download against the checksum published with the release, but it runs as the user,
//! and the user could change the file between that check and this install. So this copies the file into a directory
//! only root can touch *while hashing it*, refuses it unless the hash is the one it was told to expect, and installs
//! from that copy: what is installed is exactly what was checked.
//!
//! Nothing here talks to the network. The three kinds mirror the release assets: the tarball (its own installer, system
//! part only), the .deb (apt-get, or dpkg) and the .rpm (dnf). No signature or integrity check of the package manager
//! is turned off.

use mech_core::hash::{Hasher, is_sha256_hex};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Larger than any release asset will be; a bigger file is not a release.
pub const MAX_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Kind {
    Tarball,
    Deb,
    Rpm,
}

/// Copy `src` to `dir/name` (a new file only root can read), hashing the bytes as they are copied. The copy is
/// deleted again if the hash is not `want`.
pub fn stage(src: &Path, dir: &Path, name: &str, want: &str, max: u64) -> Result<PathBuf, String> {
    if !is_sha256_hex(want) {
        return Err("the expected checksum is not 64 hex digits".into());
    }
    // O_NOFOLLOW: a symlink in the download folder must not make root read something else
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(src)
        .map_err(|e| format!("cannot open {}: {e}", src.display()))?;
    let meta = input.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", src.display()));
    }
    if meta.len() > max {
        return Err(format!("{} is larger than {max} bytes", src.display()));
    }
    let dest = dir.join(name);
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&dest)
        .map_err(|e| e.to_string())?;
    let mut hash = Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = input.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > max {
            let _ = fs::remove_file(&dest);
            return Err(format!("{} grew past {max} bytes while being read", src.display()));
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    out.sync_all().map_err(|e| e.to_string())?;
    let got = hash.finish_hex();
    if !got.eq_ignore_ascii_case(want) {
        let _ = fs::remove_file(&dest);
        return Err(format!(
            "checksum mismatch: the file is {got}, expected {}",
            want.to_ascii_lowercase()
        ));
    }
    Ok(dest)
}

/// Deletes the working directory when dropped.
struct Work(PathBuf);

impl Work {
    fn create(base: &Path) -> Result<Work, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = base.join(format!("mechctl-update-{}-{nanos}", std::process::id()));
        DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        Ok(Work(dir))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn have(cmd: &str) -> bool {
    ["/usr/sbin", "/usr/bin", "/sbin", "/bin", "/usr/local/bin"]
        .iter()
        .any(|d| Path::new(d).join(cmd).is_file())
}

/// Run `cmd`; on failure return the tail of its output.
fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("cannot run {:?}: {e}", cmd.get_program()))?;
    if out.status.success() {
        return Ok(());
    }
    let mut text = String::from_utf8_lossy(&out.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stdout));
    let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).rev().take(8).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    Err(format!("{:?} failed ({}): {}", cmd.get_program(), out.status, tail.join(" | ")))
}

/// The one `mechctl-*` directory a release tarball unpacks to, and its installer, which must really be inside it.
pub fn find_installer(unpacked: &Path) -> Result<(PathBuf, PathBuf), String> {
    let mut dirs = Vec::new();
    for e in fs::read_dir(unpacked).map_err(|e| e.to_string())?.flatten() {
        let m = fs::symlink_metadata(e.path()).map_err(|e| e.to_string())?;
        if m.is_dir() && e.file_name().to_string_lossy().starts_with("mechctl-") {
            dirs.push(e.path());
        }
    }
    let [dir] = dirs.as_slice() else {
        return Err(format!("expected one mechctl-* folder in the tarball, found {}", dirs.len()));
    };
    let script = dir.join("packaging/install.sh");
    let m = fs::symlink_metadata(&script).map_err(|_| "the tarball has no packaging/install.sh".to_string())?;
    if !m.is_file() {
        return Err("packaging/install.sh in the tarball is not a regular file".into());
    }
    let root = unpacked.canonicalize().map_err(|e| e.to_string())?;
    if !script.canonicalize().map_err(|e| e.to_string())?.starts_with(&root) {
        return Err("packaging/install.sh points outside the tarball".into());
    }
    Ok((dir.clone(), script))
}

/// Verify and install. Needs root.
pub fn run_update(kind: Kind, file: &Path, sha256: &str) -> Result<(), String> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err("self-update must run as root (the window starts it through pkexec)".into());
    }
    let work = Work::create(Path::new("/var/tmp"))?;
    install_from(kind, file, sha256, &work.0)
}

fn install_from(kind: Kind, file: &Path, sha256: &str, dir: &Path) -> Result<(), String> {
    match kind {
        Kind::Tarball => {
            let tarball = stage(file, dir, "release.tar.gz", sha256, MAX_BYTES)?;
            let unpacked = dir.join("unpacked");
            fs::create_dir(&unpacked).map_err(|e| e.to_string())?;
            run(Command::new("tar")
                .arg("-xzf")
                .arg(&tarball)
                .arg("-C")
                .arg(&unpacked)
                .arg("--no-same-owner"))?;
            let (root, _script) = find_installer(&unpacked)?;
            run(Command::new("sh")
                .arg("packaging/install.sh")
                .arg("--system-only")
                // pkexec starts programs with a bare PATH that lacks /usr/local/bin
                .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
                .current_dir(&root))
        }
        Kind::Deb => {
            let pkg = stage(file, dir, "mechctl.deb", sha256, MAX_BYTES)?;
            if have("apt-get") {
                run(Command::new("apt-get")
                    .env("DEBIAN_FRONTEND", "noninteractive")
                    .args(["install", "-y"])
                    .arg(&pkg))
            } else if have("dpkg") {
                run(Command::new("dpkg").arg("-i").arg(&pkg))
            } else {
                Err("neither apt-get nor dpkg is available".into())
            }
        }
        Kind::Rpm => {
            let pkg = stage(file, dir, "mechctl.rpm", sha256, MAX_BYTES)?;
            if have("dnf") {
                run(Command::new("dnf").args(["install", "-y"]).arg(&pkg))
            } else {
                Err("dnf is not available; install the rpm with your package manager".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mech_core::hash::reader_sha256;

    fn sha(bytes: &[u8]) -> String {
        reader_sha256(bytes).unwrap()
    }

    #[test]
    fn a_matching_file_is_copied_and_a_wrong_one_is_removed() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("a.bin");
        fs::write(&src, b"release bytes").unwrap();
        let work = t.path().join("work");
        fs::create_dir(&work).unwrap();
        let ok = stage(&src, &work, "copy", &sha(b"release bytes"), 1024).unwrap();
        assert_eq!(fs::read(&ok).unwrap(), b"release bytes");
        // upper-case hex from a checksum list is fine
        fs::remove_file(&ok).unwrap();
        stage(&src, &work, "copy", &sha(b"release bytes").to_uppercase(), 1024).unwrap();
        fs::remove_file(work.join("copy")).unwrap();
        let e = stage(&src, &work, "copy", &sha(b"something else"), 1024).unwrap_err();
        assert!(e.contains("checksum mismatch"), "{e}");
        assert!(!work.join("copy").exists(), "a rejected copy is deleted");
    }

    #[test]
    fn refuses_what_is_not_a_plain_small_file() {
        let t = tempfile::tempdir().unwrap();
        let work = t.path().join("work");
        fs::create_dir(&work).unwrap();
        let real = t.path().join("real");
        fs::write(&real, b"x").unwrap();
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(stage(&link, &work, "c", &sha(b"x"), 1024).is_err(), "symlink");
        assert!(stage(t.path(), &work, "c", &sha(b"x"), 1024).is_err(), "directory");
        assert!(stage(&real, &work, "c", &sha(b"x"), 0).unwrap_err().contains("larger"), "too big");
        assert!(stage(&real, &work, "c", "not hex", 1024).is_err(), "bad digest");
        assert!(stage(&t.path().join("missing"), &work, "c", &sha(b"x"), 1024).is_err());
        // never overwrites: the name is taken
        fs::write(work.join("c"), b"old").unwrap();
        assert!(stage(&real, &work, "c", &sha(b"x"), 1024).is_err());
        assert_eq!(fs::read(work.join("c")).unwrap(), b"old");
    }

    #[test]
    fn finds_the_installer_in_an_unpacked_release() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("mechctl-0.2.0-x86_64-linux/packaging");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("install.sh"), "#!/bin/sh\n").unwrap();
        let (root, script) = find_installer(t.path()).unwrap();
        assert!(root.ends_with("mechctl-0.2.0-x86_64-linux"));
        assert!(script.ends_with("packaging/install.sh"));
        // two folders, or none, is not a release
        fs::create_dir_all(t.path().join("mechctl-other")).unwrap();
        assert!(find_installer(t.path()).is_err());
        let empty = tempfile::tempdir().unwrap();
        assert!(find_installer(empty.path()).is_err());
    }

    #[test]
    fn an_installer_that_is_a_symlink_out_of_the_tarball_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("mechctl-9/packaging");
        fs::create_dir_all(&d).unwrap();
        std::os::unix::fs::symlink("/bin/sh", d.join("install.sh")).unwrap();
        assert!(find_installer(t.path()).is_err());
    }

    #[test]
    fn not_root_is_an_error_before_anything_is_touched() {
        // the test suite does not run as root
        if unsafe { libc::geteuid() } != 0 {
            let e = run_update(Kind::Tarball, Path::new("/nonexistent"), &sha(b"x")).unwrap_err();
            assert!(e.contains("must run as root"), "{e}");
        }
    }
}
