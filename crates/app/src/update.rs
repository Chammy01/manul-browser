//! Opt-out update notice: asks GitHub at most once a day whether a newer
//! release exists. It never downloads or installs anything. Pure decisions
//! live here so they can be tested without a network.

use std::time::Duration;

use manul_storage::UpdateNotice;

const API_URL: &str = "https://api.github.com/repos/Chammy01/manul-browser/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/Chammy01/manul-browser/releases/tag/";
/// At most one request per this long (also the retry spacing after a success).
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY: u64 = 256 * 1024;

pub type Version = (u64, u64, u64);

/// `v0.1.4` or `0.1.4` (numbers only; pre-releases and anything else are not
/// offered to the user).
pub fn parse_version(tag: &str) -> Option<Version> {
    let mut parts = tag
        .trim()
        .strip_prefix('v')
        .unwrap_or(tag.trim())
        .split('.');
    let mut next = || {
        let part = parts.next()?;
        (!part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())?
    };
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

/// The tag shown and linked, rebuilt from numbers so no text from the
/// response ever reaches the UI or a URL.
pub fn tag((major, minor, patch): Version) -> String {
    format!("v{major}.{minor}.{patch}")
}

pub fn release_url(tag: &str) -> String {
    format!("{RELEASE_PAGE}{tag}")
}

/// `tag` is a release newer than `current` (the running build's version).
pub fn is_newer(tag: &str, current: &str) -> bool {
    match (parse_version(tag), parse_version(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

/// A new check is due when none succeeded in the last 24 hours (a clock set
/// back counts as due).
pub fn check_due(last_check: Option<u64>, now: u64) -> bool {
    last_check.is_none_or(|last| now < last || now - last >= CHECK_EVERY.as_secs())
}

/// Run one check. `fetch` returns the latest release tag. `None` means
/// nothing changed: checks are off, not due, or the request failed (a failure
/// leaves the last-check time alone, so the next launch tries again).
pub fn run_check(
    enabled: bool,
    notice: &UpdateNotice,
    now: u64,
    current: &str,
    fetch: impl FnOnce() -> Result<String, String>,
) -> Option<UpdateNotice> {
    if !enabled || !check_due(notice.last_check, now) {
        return None;
    }
    let latest = parse_version(&fetch().ok()?)?;
    Some(UpdateNotice {
        last_check: Some(now),
        available: is_newer(&tag(latest), current).then(|| tag(latest)),
    })
}

/// The latest release tag from the GitHub API.
pub fn fetch_latest_tag() -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent("Manul")
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let body = agent
        .get(API_URL)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| error.to_string())?
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(|error| error.to_string())?;
    tag_name(&body)
}

fn tag_name(body: &str) -> Result<String, String> {
    let json: serde_json::Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
    json.get("tag_name")
        .and_then(|tag| tag.as_str())
        .map(str::to_owned)
        .ok_or_else(|| "no tag_name in the response".to_owned())
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    #[test]
    fn parses_release_tags() {
        assert_eq!(parse_version("v0.1.4"), Some((0, 1, 4)));
        assert_eq!(parse_version("0.1.10"), Some((0, 1, 10)));
        for bad in [
            "",
            "v",
            "v1",
            "v1.2",
            "v1.2.3.4",
            "v1.2.x",
            "v1.2.3-beta",
            "v-1.2.3",
            "vv1.2.3",
            "1..3",
            "v1.2.3 ",
            "v1.2.99999999999",
        ] {
            // Trailing whitespace is trimmed; everything else is refused.
            let expected = (bad == "v1.2.3 ").then_some((1, 2, 3));
            assert_eq!(parse_version(bad), expected, "{bad:?}");
        }
        assert_eq!(tag((0, 1, 4)), "v0.1.4");
        assert_eq!(
            release_url(&tag((0, 1, 4))),
            "https://github.com/Chammy01/manul-browser/releases/tag/v0.1.4"
        );
    }

    #[test]
    fn compares_numerically_not_as_text() {
        let notice = UpdateNotice::default();
        let newer = |current: &str, latest: &str| {
            run_check(true, &notice, 100, current, || Ok(latest.to_owned()))
                .unwrap()
                .available
        };
        assert_eq!(newer("0.1.3", "v0.1.4").as_deref(), Some("v0.1.4"));
        assert_eq!(newer("0.1.9", "v0.1.10").as_deref(), Some("v0.1.10"));
        assert_eq!(newer("0.2.0", "v0.1.10"), None);
        assert_eq!(newer("0.1.3", "v0.1.3"), None);
        assert_eq!(newer("1.0.0", "v0.9.9"), None);
        // A running build with an odd version string never claims an update.
        assert_eq!(newer("dev", "v0.1.4"), None);
    }

    #[test]
    fn a_stored_notice_stops_showing_once_the_app_is_updated() {
        assert!(is_newer("v0.1.4", "0.1.3"));
        assert!(!is_newer("v0.1.4", "0.1.4"));
        assert!(!is_newer("v0.1.4", "0.1.5"));
        assert!(!is_newer("garbage", "0.1.3"));
    }

    #[test]
    fn checks_at_most_once_a_day() {
        assert!(check_due(None, 5));
        assert!(!check_due(Some(1000), 1000 + DAY - 1));
        assert!(check_due(Some(1000), 1000 + DAY));
        assert!(check_due(Some(5000), 100), "clock set back");
        let calls = Cell::new(0);
        let fetch = || {
            calls.set(calls.get() + 1);
            Ok("v0.2.0".to_owned())
        };
        let recent = UpdateNotice {
            last_check: Some(1000),
            available: None,
        };
        assert_eq!(
            run_check(true, &recent, 1000 + DAY - 1, "0.1.3", fetch),
            None
        );
        assert_eq!(calls.get(), 0);
        let done = run_check(true, &recent, 1000 + DAY, "0.1.3", fetch).unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(done.last_check, Some(1000 + DAY));
        assert_eq!(done.available.as_deref(), Some("v0.2.0"));
    }

    #[test]
    fn off_makes_no_request() {
        let calls = Cell::new(0);
        let result = run_check(false, &UpdateNotice::default(), 100, "0.1.3", || {
            calls.set(calls.get() + 1);
            Ok("v9.9.9".to_owned())
        });
        assert_eq!(result, None);
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn failures_and_junk_leave_the_notice_alone() {
        let notice = UpdateNotice {
            last_check: Some(1),
            available: Some("v0.1.4".into()),
        };
        for fetch in [
            Err("offline".to_owned()),
            Ok("not a version".to_owned()),
            Ok("v1.2.3-rc1".to_owned()),
        ] {
            assert_eq!(run_check(true, &notice, 10 * DAY, "0.1.3", || fetch), None);
        }
    }

    #[test]
    fn reads_tag_name_from_the_api_body() {
        assert_eq!(
            tag_name(r#"{"id":1,"tag_name":"v0.1.4","name":"Manul v0.1.4"}"#).unwrap(),
            "v0.1.4"
        );
        assert!(tag_name("{}").is_err());
        assert!(tag_name("<html>").is_err());
        assert!(tag_name(r#"{"tag_name":4}"#).is_err());
    }
}
