//! Dev-only CORS (M7-009b).
//!
//! The nsh app's browser tests run its page on nsh's dev server, another origin than the local
//! hub. With `DEV_FIXTURES=1`, and only then, the hub answers CORS preflights and marks its
//! answers readable for a page on a loopback origin (`http://127.0.0.1`, `http://localhost`,
//! `http://[::1]`, any port). A deployed hub has `DEV_FIXTURES` off, so it sends no CORS headers
//! and a page on another origin cannot read its answers.

/// Methods a preflight may ask for.
const METHODS: &str = "GET, POST, PUT, PATCH, DELETE, OPTIONS";
/// Headers allowed when the preflight names none, or names one that is not a plain header name.
const DEFAULT_HEADERS: &str =
    "authorization, content-type, idempotency-key, x-request-id, if-match, if-none-match";
/// Answer headers a page may read (`etag`: the UI profile, `uiprofile`).
const EXPOSE: &str = "x-request-id, retry-after, location, etag";
/// How long a browser may keep a preflight answer, in seconds.
const MAX_AGE: &str = "600";

/// The origin to allow: the request's `Origin` when dev fixtures are on and it is a loopback
/// origin, else none.
pub fn allowed_origin(origin: Option<&str>, dev_fixtures: bool) -> Option<&str> {
    let origin = origin?.trim();
    if !dev_fixtures {
        return None;
    }
    let rest = origin.strip_prefix("http://")?;
    let host = ["127.0.0.1", "localhost", "[::1]"]
        .into_iter()
        .find(|host| rest.starts_with(host))?;
    let port = &rest[host.len()..];
    let port_ok = port.is_empty()
        || port.strip_prefix(':').is_some_and(|digits| {
            !digits.is_empty() && digits.len() <= 5 && digits.bytes().all(|b| b.is_ascii_digit())
        });
    port_ok.then_some(origin)
}

/// Whether a request is a CORS preflight: `OPTIONS` naming the method it wants.
pub fn is_preflight(method: &str, requested_method: Option<&str>) -> bool {
    method.eq_ignore_ascii_case("OPTIONS") && requested_method.is_some_and(|m| !m.trim().is_empty())
}

/// The headers of a `204` preflight answer for an allowed origin. The requested headers are
/// allowed as asked when they are plain header names; otherwise the default list is.
pub fn preflight_headers(
    origin: &str,
    requested_headers: Option<&str>,
) -> Vec<(&'static str, String)> {
    let headers = requested_headers
        .map(str::trim)
        .filter(|list| {
            !list.is_empty()
                && list.len() <= 512
                && list
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b',' | b' '))
        })
        .map_or_else(|| DEFAULT_HEADERS.to_owned(), str::to_ascii_lowercase);
    vec![
        ("access-control-allow-origin", origin.to_owned()),
        ("access-control-allow-methods", METHODS.to_owned()),
        ("access-control-allow-headers", headers),
        ("access-control-max-age", MAX_AGE.to_owned()),
        ("vary", "origin".to_owned()),
    ]
}

/// The headers added to an ordinary answer for an allowed origin.
pub fn response_headers(origin: &str) -> Vec<(&'static str, String)> {
    vec![
        ("access-control-allow-origin", origin.to_owned()),
        ("access-control-expose-headers", EXPOSE.to_owned()),
        ("vary", "origin".to_owned()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_origins_with_dev_fixtures_on() {
        for origin in [
            "http://127.0.0.1:5173",
            "http://localhost:8080",
            "http://[::1]:3000",
            "http://localhost",
        ] {
            assert_eq!(allowed_origin(Some(origin), true), Some(origin), "{origin}");
            assert_eq!(
                allowed_origin(Some(origin), false),
                None,
                "{origin} with fixtures off"
            );
        }
        for origin in [
            "https://127.0.0.1:5173",
            "http://127.0.0.1.evil.example",
            "http://localhost.evil.example:80",
            "http://localhost:80@evil.example",
            "http://127.0.0.1:",
            "http://127.0.0.1:123456",
            "http://example.com",
            "null",
            "",
        ] {
            assert_eq!(allowed_origin(Some(origin), true), None, "{origin}");
        }
        assert_eq!(allowed_origin(None, true), None);
    }

    #[test]
    fn a_preflight_is_options_with_a_requested_method() {
        assert!(is_preflight("OPTIONS", Some("POST")));
        assert!(!is_preflight("OPTIONS", None));
        assert!(!is_preflight("OPTIONS", Some(" ")));
        assert!(!is_preflight("GET", Some("POST")));
    }

    #[test]
    fn preflight_allows_plain_requested_headers_and_falls_back_otherwise() {
        let origin = "http://127.0.0.1:5173";
        let asked = preflight_headers(origin, Some("Authorization, Content-Type"));
        assert!(asked.contains(&(
            "access-control-allow-headers",
            "authorization, content-type".to_owned()
        )));
        assert!(asked.contains(&("access-control-allow-origin", origin.to_owned())));
        assert!(asked.contains(&("vary", "origin".to_owned())));
        for odd in [Some("x\r\nset-cookie: a"), Some(""), None] {
            let headers = preflight_headers(origin, odd);
            assert!(
                headers.contains(&("access-control-allow-headers", DEFAULT_HEADERS.to_owned()))
            );
        }
        assert!(
            response_headers(origin)
                .contains(&("access-control-expose-headers", EXPOSE.to_owned()))
        );
    }
}
