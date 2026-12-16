//! Relayed agents (M2B-018, tunnel.md §3.9): a runner lets the hub reach A2A agents on its LAN or
//! VPN, but only at the URLs its user listed (`sm relay add`). The hub and the runner apply the
//! same rule ([`allows`]) to every relayed request, so the hub's SSRF guard is relaxed for those
//! URLs alone, and the runner refuses anything else even if the hub asks.

use url::Url;

/// The most URLs one runner relays.
pub const MAX_RELAYS: usize = 16;
/// The longest relay URL (bytes).
pub const MAX_URL_BYTES: usize = 2048;
/// The most relayed requests one runner serves at once.
pub const MAX_LIVE: usize = 16;
/// The largest request body the hub sends (bytes, decoded).
pub const MAX_REQUEST_BYTES: usize = 256 * 1024;
/// The largest chunk of a `relay_body` (bytes, decoded).
pub const MAX_CHUNK: usize = 32 * 1024;
/// The longest a relayed request may run (ms), streams included.
pub const MAX_TIMEOUT_MS: u64 = 600_000;
/// The most response bytes a relayed request may ask for.
pub const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

/// The request headers the runner passes on (lower case); any other is dropped.
pub const REQUEST_HEADERS: &[&str] = &[
    "accept",
    "content-type",
    "a2a-version",
    "a2a-extensions",
    "authorization",
    "if-none-match",
];
/// The response headers the runner passes back (lower case); any other is dropped.
pub const RESPONSE_HEADERS: &[&str] = &[
    "content-type",
    "content-length",
    "cache-control",
    "etag",
    "location",
    "a2a-version",
    "a2a-extensions",
];

/// The methods a relayed request may use.
pub const METHODS: &[&str] = &["GET", "POST"];

fn parse(raw: &str) -> Result<Url, String> {
    if raw.len() > MAX_URL_BYTES {
        return Err(format!("a URL longer than {MAX_URL_BYTES} bytes"));
    }
    let url = Url::parse(raw.trim()).map_err(|error| format!("not a URL: {error}"))?;
    match url.scheme() {
        "http" | "https" => {}
        other => return Err(format!("the scheme must be http or https, not {other}")),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("a URL with user info".into());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("a URL with no host".into());
    }
    Ok(url)
}

/// A listed URL in its one spelling: `http` or `https`, a host, no user info, query or
/// fragment, and no `/` at the end of the path (except the root).
pub fn normalize(raw: &str) -> Result<String, String> {
    let mut url = parse(raw)?;
    if url.query().is_some() {
        return Err("a listed URL has no query".into());
    }
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(if path.is_empty() { "/" } else { &path });
    Ok(url.to_string())
}

/// Whether `raw` is at or under the listed URL `listed`: the same scheme, host and port, and a
/// path that is the listed one or below it at a `/` (so `/a2a` covers `/a2a/x`, not `/a2ab`).
pub fn allows(listed: &str, raw: &str) -> bool {
    let (Ok(listed), Ok(url)) = (parse(listed), parse(raw)) else {
        return false;
    };
    if listed.scheme() != url.scheme()
        || listed.host_str() != url.host_str()
        || listed.port_or_known_default() != url.port_or_known_default()
    {
        return false;
    }
    let base = listed.path().trim_end_matches('/');
    let path = url.path();
    base.is_empty()
        || path == base
        || path
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The listed URL that covers `raw`, if any.
pub fn listed_for<'a>(list: &'a [String], raw: &str) -> Option<&'a str> {
    list.iter()
        .map(String::as_str)
        .find(|listed| allows(listed, raw))
}

/// `headers` with only the names in `keep` (compared in lower case), names in lower case.
pub fn filter_headers<'a>(
    headers: impl IntoIterator<Item = (&'a str, &'a str)>,
    keep: &[&str],
) -> Vec<(String, String)> {
    headers
        .into_iter()
        .filter_map(|(name, value)| {
            let name = name.to_ascii_lowercase();
            keep.contains(&name.as_str())
                .then(|| (name, value.to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_url_has_one_spelling() {
        assert_eq!(
            normalize("http://Agent.LAN:8080/a2a/").as_deref(),
            Ok("http://agent.lan:8080/a2a")
        );
        assert_eq!(
            normalize("https://10.0.0.5").as_deref(),
            Ok("https://10.0.0.5/")
        );
        assert!(normalize("ftp://agent.lan/").is_err());
        assert!(normalize("http://me:pw@agent.lan/").is_err());
        assert!(normalize("http://agent.lan/?x=1").is_err());
        assert!(normalize("not a url").is_err());
    }

    #[test]
    fn only_urls_at_or_under_a_listed_one_are_allowed() {
        let listed = "http://agent.lan:8080/a2a";
        assert!(allows(listed, "http://agent.lan:8080/a2a"));
        assert!(allows(
            listed,
            "http://agent.lan:8080/a2a/.well-known/agent-card.json"
        ));
        assert!(allows(listed, "http://AGENT.lan:8080/a2a/x?y=1"));
        assert!(!allows(listed, "http://agent.lan:8080/a2ab"));
        assert!(!allows(listed, "http://agent.lan:8080/"));
        assert!(!allows(listed, "http://agent.lan:8081/a2a"));
        assert!(!allows(listed, "https://agent.lan:8080/a2a"));
        assert!(!allows(listed, "http://other.lan:8080/a2a"));
        assert!(!allows(listed, "http://agent.lan:8080/a2a/../admin"));
        assert!(!allows(listed, "http://u@agent.lan:8080/a2a"));
        assert!(allows("http://agent.lan/", "http://agent.lan:80/anything"));
        let list = vec![listed.to_owned(), "https://10.0.0.5/".to_owned()];
        assert_eq!(
            listed_for(&list, "https://10.0.0.5/x"),
            Some("https://10.0.0.5/")
        );
        assert_eq!(listed_for(&list, "https://10.0.0.6/x"), None);
    }

    #[test]
    fn headers_are_filtered_by_name() {
        let kept = filter_headers(
            [
                ("Content-Type", "a"),
                ("Cookie", "b"),
                ("A2A-Version", "1.0"),
            ],
            REQUEST_HEADERS,
        );
        assert_eq!(
            kept,
            vec![
                ("content-type".to_owned(), "a".to_owned()),
                ("a2a-version".to_owned(), "1.0".to_owned())
            ]
        );
    }
}
