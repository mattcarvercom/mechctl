//! Checking GitHub for a newer release. Only reads the public "latest release" endpoint and sends nothing about the
//! user or the machine beyond what any HTTPS request carries (an address and a generic `mechgui/<version>` agent).
//! Nothing is downloaded or installed from here; the window offers a link to the release page.

use crate::settings::UpdateCheck;
use std::time::Duration;

/// `owner/repo` on GitHub. There is no release there until the first one is published.
pub const REPO: &str = "mattcarvercom/mechctl";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Version without the leading `v`.
    pub version: String,
    pub url: String,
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
    Ok(Release {
        version: tag.trim_start_matches('v').to_string(),
        url,
    })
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
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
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
