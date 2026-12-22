//! Checking GitHub for a newer release. Only reads the public "latest release" endpoint and sends nothing about the
//! user or the machine beyond what any HTTPS request carries (an address and a generic `mechgui/<version>` agent).
//! Installing is a separate, explicit step the user asks for: the release's asset for this system is downloaded over
//! HTTPS, checked against the `SHA256SUMS` published with the release, and handed to `mechctl self-update` (through
//! pkexec), which checks it again against the copy it installs from.

use crate::settings::UpdateCheck;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `owner/repo` on GitHub. There is no release there until the first one is published.
pub const REPO: &str = "mattcarvercom/mechctl";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Version without the leading `v`.
    pub version: String,
    pub url: String,
    pub assets: Vec<Asset>,
}

/// One downloadable file of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

/// The name of the checksum list a release publishes (`scripts`/the release workflow write it).
pub const SUMS: &str = "SHA256SUMS";
/// The largest asset worth downloading (the release is about 11 MB).
pub const MAX_ASSET: u64 = 200 * 1024 * 1024;

/// How an update is installed; matches `mechctl self-update --kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Tarball,
    Deb,
    Rpm,
}

impl Method {
    pub fn arg(self) -> &'static str {
        match self {
            Method::Tarball => "tarball",
            Method::Deb => "deb",
            Method::Rpm => "rpm",
        }
    }
}

/// What the window can do about an update on this system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    /// Download and install it with this method.
    Update(Method),
    /// The package manager (named) owns the files: it should do the update.
    ManagedBy(&'static str),
    /// No known way (an unusual layout, a build run from a checkout...).
    Unsupported,
}

/// What the window knows about updates right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Unknown,
    Checking,
    UpToDate,
    Available(Release),
    /// Nothing published yet, or the check failed; the text is shown as is.
    Failed(String),
}

/// `1.2.3` (a leading `v`, and anything after `+` or `-`, are ignored) as numbers, or None.
fn numbers(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches('v');
    let core = v.split(['+', '-']).next()?;
    let mut it = core.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next().unwrap_or("0").parse().ok()?;
    let c = it.next().unwrap_or("0").parse().ok()?;
    Some((a, b, c))
}

/// Is `candidate` a higher release than `current`? A development build counts as its base version.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (numbers(candidate), numbers(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

pub fn parse_latest(json: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| t!("unexpected reply: {error}", error = e))?;
    let tag = v["tag_name"].as_str().ok_or_else(|| t!("the reply has no tag_name"))?;
    if numbers(tag).is_none() {
        return Err(t!("cannot read the version '{tag}'", tag = tag));
    }
    let url = v["html_url"]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{REPO}/releases"));
    let assets = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(Asset {
                        name: x["name"].as_str()?.to_string(),
                        url: x["browser_download_url"].as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release {
        version: tag.trim_start_matches('v').to_string(),
        url,
        assets,
    })
}

/// The architecture words used in release file names: (tarball and rpm, deb).
fn arch_names() -> Option<(&'static str, &'static str)> {
    match std::env::consts::ARCH {
        "x86_64" => Some(("x86_64", "amd64")),
        "aarch64" => Some(("aarch64", "arm64")),
        _ => None,
    }
}

/// The release file that installs on this system with `method`, if the release has one.
pub fn pick_asset(r: &Release, method: Method) -> Option<&Asset> {
    pick_asset_for(r, method, arch_names()?)
}

fn pick_asset_for<'a>(r: &'a Release, method: Method, (arch, deb_arch): (&str, &str)) -> Option<&'a Asset> {
    r.assets.iter().find(|a| {
        let n = a.name.as_str();
        match method {
            Method::Tarball => n.starts_with("mechctl-") && n.ends_with(&format!("-{arch}-linux.tar.gz")),
            Method::Deb => n.starts_with("mechctl_") && n.ends_with(&format!("_{deb_arch}.deb")),
            Method::Rpm => n.starts_with("mechctl-") && n.ends_with(&format!(".{arch}.rpm")),
        }
    })
}

/// How this copy of the program was installed, from where it runs. `owns(cmd, args)` says whether a package
/// manager query succeeded (the program is a file it installed); `have(cmd)` whether a command exists.
pub fn classify(exe: &Path, owns: &dyn Fn(&str, &[&str]) -> bool, have: &dyn Fn(&str) -> bool) -> Install {
    let path = exe.to_string_lossy();
    if path.starts_with("/usr/local/") {
        return Install::Update(Method::Tarball);
    }
    if have("dpkg-query") && owns("dpkg-query", &["-S", &path]) {
        return Install::Update(Method::Deb);
    }
    if have("rpm") && owns("rpm", &["-qf", &path]) {
        // dnf installs a local file with its dependencies and without switching off any check; others are left alone
        return if have("dnf") {
            Install::Update(Method::Rpm)
        } else {
            Install::ManagedBy("rpm")
        };
    }
    if have("pacman") && owns("pacman", &["-Qo", &path]) {
        return Install::ManagedBy("pacman");
    }
    Install::Unsupported
}

fn command_exists(cmd: &str) -> bool {
    ["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/usr/local/bin"]
        .iter()
        .any(|d| Path::new(d).join(cmd).is_file())
}

/// [`classify`] for the running program.
pub fn detect() -> Install {
    let exe = crate::backend::program_path();
    let owns = |cmd: &str, args: &[&str]| {
        crate::backend::host_command(cmd)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    classify(&exe, &owns, &command_exists)
}

/// `mechctl` next to the window's own program: they are installed together.
pub fn helper_path() -> PathBuf {
    crate::backend::program_path().with_file_name("mechctl")
}

/// The lines of a `sha256sum` file as name -> lowercase digest (`<digest>  <name>` or `<digest> *<name>`).
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (sum, name) = l.split_once(char::is_whitespace)?;
            let name = name.trim().trim_start_matches('*');
            (mech_core::hash::is_sha256_hex(sum) && !name.is_empty()).then(|| (name.to_string(), sum.to_ascii_lowercase()))
        })
        .collect()
}

/// Development only: an API address on this machine (`MECHGUI_UPDATE_API=http://127.0.0.1:8000/latest.json`) stands
/// in for GitHub, so the update path can be tried without publishing anything. Nothing else is accepted.
fn dev_api() -> Option<String> {
    let v = std::env::var("MECHGUI_UPDATE_API").ok()?;
    let ok = loopback_origin(&v).is_some();
    ok.then_some(v)
}

/// `http://127.0.0.1:PORT/` (or localhost) at the start of `url`.
fn loopback_origin(url: &str) -> Option<&str> {
    for host in ["http://127.0.0.1:", "http://localhost:"] {
        if let Some(rest) = url.strip_prefix(host) {
            let port_end = rest.find('/').unwrap_or(rest.len());
            if rest[..port_end].chars().all(|c| c.is_ascii_digit()) && port_end > 0 {
                return Some(&url[..host.len() + port_end]);
            }
        }
    }
    None
}

/// Release downloads may only come from this repository's GitHub releases (or the development address).
pub fn download_allowed(url: &str) -> bool {
    url.starts_with(&format!("https://github.com/{REPO}/releases/download/"))
        || dev_api().is_some_and(|api| loopback_origin(&api) == loopback_origin(url) && loopback_origin(url).is_some())
}

fn agent(url: &str, secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(secs)))
        // a plain-http address is only ever the development one
        .https_only(loopback_origin(url).is_none())
        .build()
        .into()
}

/// Download `url` to `dest` (a new file), reporting `(received, total or 0)`, and return its SHA-256.
pub fn download(url: &str, dest: &Path, max: u64, progress: &mut dyn FnMut(u64, u64)) -> Result<String, String> {
    use std::io::Write;
    if !download_allowed(url) {
        return Err(t!("refusing to download from {url}", url = url));
    }
    let mut resp = agent(url, 900)
        .get(url)
        .header("User-Agent", &format!("mechgui/{}", crate::VERSION))
        .call()
        .map_err(|e| t!("Download failed: {error}", error = e))?;
    let total: u64 = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if total > max {
        return Err(t!("the download is larger than expected"));
    }
    let mut reader = resp.body_mut().with_config().limit(max + 1).reader();
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|e| t!("Download failed: {error}", error = e))?;
    let mut hash = mech_core::hash::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| t!("Download failed: {error}", error = e))?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > max {
            return Err(t!("the download is larger than expected"));
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| t!("Download failed: {error}", error = e))?;
        progress(got, total);
    }
    Ok(hash.finish_hex())
}

/// A download that matches the checksum published with its release.
#[derive(Debug, Clone)]
pub struct Verified {
    pub dir: PathBuf,
    pub file: PathBuf,
    pub sha256: String,
}

/// Where downloads wait: a folder only the user can open.
pub fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("mechgui").join("update")
}

/// Download `asset` and the release's `SHA256SUMS`, and keep the file only if its digest is the one listed. Blocking.
pub fn fetch_and_verify(release: &Release, asset: &Asset, progress: &mut dyn FnMut(u64, u64)) -> Result<Verified, String> {
    use std::os::unix::fs::DirBuilderExt;
    let sums = release
        .assets
        .iter()
        .find(|a| a.name == SUMS)
        .ok_or_else(|| t!("The release has no checksum list (SHA256SUMS), so the download cannot be checked and was not installed."))?;
    if !download_allowed(&sums.url) {
        return Err(t!("refusing to download from {url}", url = sums.url));
    }
    let mut resp = agent(&sums.url, 30)
        .get(&sums.url)
        .header("User-Agent", &format!("mechgui/{}", crate::VERSION))
        .call()
        .map_err(|e| t!("Download failed: {error}", error = e))?;
    let text = resp
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_string()
        .map_err(|e| t!("Download failed: {error}", error = e))?;
    let want = parse_sums(&text)
        .remove(&asset.name)
        .ok_or_else(|| t!("The checksum list has no entry for {name}.", name = asset.name))?;

    let dir = cache_dir().join(&release.version);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| t!("Download failed: {error}", error = e))?;
    let file = dir.join(&asset.name);
    let got = download(&asset.url, &file, MAX_ASSET, progress)?;
    if got != want {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(t!(
            "The download does not match the checksum published with the release, so it was discarded."
        ));
    }
    Ok(Verified { dir, file, sha256: got })
}

/// Is a check due? `last` and `now` are Unix seconds. A clock set back counts as due.
pub fn due(freq: UpdateCheck, last: u64, now: u64) -> bool {
    match freq.interval() {
        None => false,
        Some(every) => last == 0 || now < last || now - last >= every,
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Blocking: call off the UI thread.
pub fn fetch_latest(repo: &str, agent_version: &str) -> Result<Release, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let url = dev_api().unwrap_or_else(|| format!("https://api.github.com/repos/{repo}/releases/latest"));
    let mut resp = agent
        .get(&url)
        .header("User-Agent", &format!("mechgui/{agent_version}"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => t!("No release has been published yet."),
            ureq::Error::StatusCode(403) | ureq::Error::StatusCode(429) => t!("GitHub is rate limiting this address; try later."),
            other => t!("Could not reach GitHub: {error}", error = other),
        })?;
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| t!("Could not read GitHub's reply: {error}", error = e))?;
    parse_latest(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        // a dev build is its base version: 0.1.1+gabc.dirty is not older than 0.1.1
        assert!(!is_newer("0.1.1", "0.1.1+gabc123.dirty"));
        assert!(is_newer("0.1.2", "0.1.1+gabc123.dirty"));
        assert!(!is_newer("garbage", "0.1.1"));
        assert!(is_newer("0.10.0", "0.9.0"), "numeric, not textual");
    }

    #[test]
    fn parses_a_release() {
        let r = parse_latest(r#"{"tag_name":"v0.2.0","html_url":"https://github.com/x/y/releases/tag/v0.2.0","draft":false}"#).unwrap();
        assert_eq!(r.version, "0.2.0");
        assert!(r.url.ends_with("v0.2.0"));
        assert!(parse_latest(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_latest(r#"{"tag_name":"nightly"}"#).is_err());
        assert!(parse_latest("<html>").is_err());
    }

    #[test]
    fn schedule() {
        let day = 86_400;
        assert!(!due(UpdateCheck::Never, 0, 1_000_000));
        assert!(due(UpdateCheck::Weekly, 0, 1_000_000), "never checked");
        assert!(!due(UpdateCheck::Weekly, 1_000_000, 1_000_000 + 6 * day));
        assert!(due(UpdateCheck::Weekly, 1_000_000, 1_000_000 + 7 * day));
        assert!(due(UpdateCheck::Daily, 1_000_000, 500_000), "clock went backwards");
    }

    fn release_with(names: &[&str]) -> Release {
        Release {
            version: "0.2.0".into(),
            url: "https://github.com/x/y/releases/tag/v0.2.0".into(),
            assets: names
                .iter()
                .map(|n| Asset {
                    name: n.to_string(),
                    url: format!("https://github.com/{REPO}/releases/download/v0.2.0/{n}"),
                })
                .collect(),
        }
    }

    const ALL: [&str; 7] = [
        "mechctl-0.2.0-x86_64-linux.tar.gz",
        "mechctl-0.2.0-x86_64-linux.tar.gz.sha256",
        "mechctl_0.2.0_amd64.deb",
        "mechctl-0.2.0-1.x86_64.rpm",
        "mechctl-0.2.0-aarch64-linux.tar.gz",
        "mechctl_0.2.0_arm64.deb",
        "SHA256SUMS",
    ];

    #[test]
    fn parses_the_assets_of_a_release() {
        let r = parse_latest(
            r#"{"tag_name":"v0.2.0","assets":[{"name":"a.tar.gz","browser_download_url":"https://x/a","size":1},{"name":"no-url"}]}"#,
        )
        .unwrap();
        assert_eq!(r.assets.len(), 1, "an asset without a download address is skipped");
        assert_eq!(r.assets[0].name, "a.tar.gz");
        assert!(parse_latest(r#"{"tag_name":"v0.2.0"}"#).unwrap().assets.is_empty());
    }

    #[test]
    fn picks_the_file_for_the_method_and_the_architecture() {
        let r = release_with(&ALL);
        let x = ("x86_64", "amd64");
        assert_eq!(
            pick_asset_for(&r, Method::Tarball, x).unwrap().name,
            "mechctl-0.2.0-x86_64-linux.tar.gz"
        );
        assert_eq!(pick_asset_for(&r, Method::Deb, x).unwrap().name, "mechctl_0.2.0_amd64.deb");
        assert_eq!(pick_asset_for(&r, Method::Rpm, x).unwrap().name, "mechctl-0.2.0-1.x86_64.rpm");
        let a = ("aarch64", "arm64");
        assert_eq!(
            pick_asset_for(&r, Method::Tarball, a).unwrap().name,
            "mechctl-0.2.0-aarch64-linux.tar.gz"
        );
        assert_eq!(pick_asset_for(&r, Method::Deb, a).unwrap().name, "mechctl_0.2.0_arm64.deb");
        assert!(pick_asset_for(&r, Method::Rpm, a).is_none(), "no aarch64 rpm in this release");
        // the checksum files are never the thing to install
        let only_sums = release_with(&["mechctl-0.2.0-x86_64-linux.tar.gz.sha256", "SHA256SUMS"]);
        assert!(pick_asset_for(&only_sums, Method::Tarball, x).is_none());
    }

    #[test]
    fn works_out_how_this_copy_was_installed() {
        let none = |_: &str, _: &[&str]| false;
        let all = |_: &str| true;
        // the tarball installer's place
        assert_eq!(
            classify(Path::new("/usr/local/bin/mechgui"), &none, &all),
            Install::Update(Method::Tarball)
        );
        // owned by a package manager
        let dpkg = |c: &str, _: &[&str]| c == "dpkg-query";
        assert_eq!(classify(Path::new("/usr/bin/mechgui"), &dpkg, &all), Install::Update(Method::Deb));
        let rpm = |c: &str, _: &[&str]| c == "rpm";
        assert_eq!(classify(Path::new("/usr/bin/mechgui"), &rpm, &all), Install::Update(Method::Rpm));
        // an rpm system without dnf is left to its own tools
        let no_dnf = |c: &str| c != "dnf";
        assert_eq!(classify(Path::new("/usr/bin/mechgui"), &rpm, &no_dnf), Install::ManagedBy("rpm"));
        let pacman = |c: &str, _: &[&str]| c == "pacman";
        assert_eq!(classify(Path::new("/usr/bin/mechgui"), &pacman, &all), Install::ManagedBy("pacman"));
        // a build run from a checkout, or an unknown layout
        assert_eq!(
            classify(Path::new("/home/me/mechctl/target/release/mechgui"), &none, &all),
            Install::Unsupported
        );
        // a query tool that is not installed is not asked
        assert_eq!(classify(Path::new("/usr/bin/mechgui"), &dpkg, &|_| false), Install::Unsupported);
    }

    #[test]
    fn reads_a_sha256sum_file() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let m = parse_sums(&format!(
            "{a}  mechctl-1.tar.gz\n{b} *mechctl_1.deb\n\nnot a line\n{} x\n",
            "c".repeat(63)
        ));
        assert_eq!(m.len(), 2);
        assert_eq!(m["mechctl-1.tar.gz"], a);
        assert_eq!(m["mechctl_1.deb"], "b".repeat(64), "lowercased, and the * of binary mode dropped");
    }

    #[test]
    fn only_this_repository_and_the_local_test_address_are_trusted() {
        assert!(download_allowed(&format!("https://github.com/{REPO}/releases/download/v1/a")));
        assert!(!download_allowed("https://github.com/someone/else/releases/download/v1/a"));
        assert!(!download_allowed("http://github.com/mattcarvercom/mechctl/releases/download/v1/a"));
        assert!(!download_allowed(
            "https://evil.example/mattcarvercom/mechctl/releases/download/v1/a"
        ));
        assert_eq!(loopback_origin("http://127.0.0.1:8000/x/y"), Some("http://127.0.0.1:8000"));
        assert_eq!(loopback_origin("http://localhost:9/x"), Some("http://localhost:9"));
        assert_eq!(loopback_origin("http://127.0.0.1.evil.example:80/x"), None);
        assert_eq!(loopback_origin("http://127.0.0.1:80evil/x"), None);
        assert_eq!(loopback_origin("https://127.0.0.1:8000/x"), None);
    }

    /// A one-thread HTTP server for the paths in `files` (path -> body).
    fn serve(files: Vec<(String, Vec<u8>)>) -> u16 {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap_or(0);
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                let mut out = &stream;
                match files.iter().find(|(p, _)| *p == path) {
                    Some((_, body)) => {
                        let _ = write!(
                            out,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = out.write_all(body);
                    }
                    None => {
                        let _ = write!(out, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });
        port
    }

    /// Uses the environment (a process-wide thing), so everything that needs it is in this one test.
    #[test]
    fn downloads_are_kept_only_when_they_match_the_published_checksum() {
        let cache = std::env::temp_dir().join(format!("mechgui-update-test-{}", std::process::id()));
        // SAFETY: nothing else in this test binary reads or writes these variables.
        unsafe { std::env::set_var("XDG_CACHE_HOME", &cache) };
        let body = b"pretend release bytes".to_vec();
        let good = mech_core::hash::reader_sha256(&body[..]).unwrap();
        let wrong = "0".repeat(64);
        let sums_good = format!("{good}  mechctl-0.2.0-x86_64-linux.tar.gz\n");
        let sums_bad = format!("{wrong}  mechctl-0.2.0-x86_64-linux.tar.gz\n");
        let sums_other = format!("{good}  something-else.tar.gz\n");
        let port = serve(vec![
            ("/a.tar.gz".into(), body.clone()),
            ("/good/SHA256SUMS".into(), sums_good.into_bytes()),
            ("/bad/SHA256SUMS".into(), sums_bad.into_bytes()),
            ("/other/SHA256SUMS".into(), sums_other.into_bytes()),
        ]);
        unsafe { std::env::set_var("MECHGUI_UPDATE_API", format!("http://127.0.0.1:{port}/latest.json")) };
        let base = format!("http://127.0.0.1:{port}");
        let asset = Asset {
            name: "mechctl-0.2.0-x86_64-linux.tar.gz".into(),
            url: format!("{base}/a.tar.gz"),
        };
        let release = |sums: Option<&str>| Release {
            version: "0.2.0".into(),
            url: String::new(),
            assets: std::iter::once(asset.clone())
                .chain(sums.map(|d| Asset {
                    name: SUMS.into(),
                    url: format!("{base}/{d}/SHA256SUMS"),
                }))
                .collect(),
        };
        let mut seen = 0u64;
        // matching checksum: kept, and its digest is returned
        let v = fetch_and_verify(&release(Some("good")), &asset, &mut |got, _| seen = got).unwrap();
        assert_eq!(v.sha256, good);
        assert_eq!(std::fs::read(&v.file).unwrap(), body);
        assert_eq!(seen, body.len() as u64, "progress was reported");
        // a checksum that does not match: refused and the file is gone
        let e = fetch_and_verify(&release(Some("bad")), &asset, &mut |_, _| {}).unwrap_err();
        assert!(e.contains("does not match"), "{e}");
        assert!(!cache.join("0.2.0").join(&asset.name).exists(), "the rejected download is deleted");
        // a list that does not mention the file, and no list at all: nothing is downloaded
        assert!(fetch_and_verify(&release(Some("other")), &asset, &mut |_, _| {}).is_err());
        let e = fetch_and_verify(&release(None), &asset, &mut |_, _| {}).unwrap_err();
        assert!(e.contains("checksum list"), "{e}");
        // an address outside the trusted ones is never fetched
        let foreign = Asset {
            name: asset.name.clone(),
            url: "http://127.0.0.1:1/a".replace("127.0.0.1:1", "192.0.2.1:80"),
        };
        let e = fetch_and_verify(&release(Some("good")), &foreign, &mut |_, _| {}).unwrap_err();
        assert!(e.contains("refusing"), "{e}");
        unsafe {
            std::env::remove_var("MECHGUI_UPDATE_API");
            std::env::remove_var("XDG_CACHE_HOME");
        }
        let _ = std::fs::remove_dir_all(cache);
    }

    /// Talks to the real GitHub API; run by hand with `cargo test -p mechgui -- --ignored`.
    #[test]
    #[ignore]
    fn live_check_reports_a_missing_release_plainly() {
        let r = fetch_latest(REPO, "test");
        eprintln!("live result: {r:?}");
        match r {
            Err(e) => assert!(
                e.contains("No release") || e.contains("Could not reach") || e.contains("rate"),
                "{e}"
            ),
            Ok(rel) => assert!(!rel.version.is_empty()),
        }
    }
}
