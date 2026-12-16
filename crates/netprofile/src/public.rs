//! The `public` profile: hostname patterns and the allow/deny decision.
//!
//! A pattern is a hostname (`api.github.com`) or `*.` and a hostname
//! (`*.githubusercontent.com`), which matches any subdomain but not the bare domain.
//! Matching ignores case and a trailing dot. Ports, schemes, paths and IP addresses
//! are refused: the outbound handler decides by hostname only.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPattern {
    Exact(String),
    /// The domain below the `*.`.
    Subdomains(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow { rule: String },
    Deny { reason: DenyReason },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyReason {
    /// A `deny` pattern matched.
    Denied { rule: String },
    /// No `allow` pattern matched.
    NotAllowed,
    /// The host is not a hostname (an IP address, empty, or malformed).
    BadHost,
}

impl HostPattern {
    pub fn parse(s: &str) -> Result<Self, &'static str> {
        let s = s.trim().trim_end_matches('.').to_ascii_lowercase();
        if let Some(rest) = s.strip_prefix("*.") {
            check_host(rest)?;
            if !rest.contains('.') {
                return Err("a wildcard needs a domain with a dot, like *.example.com");
            }
            Ok(Self::Subdomains(rest.to_owned()))
        } else {
            check_host(&s)?;
            Ok(Self::Exact(s))
        }
    }

    pub fn matches(&self, host: &str) -> bool {
        match self {
            Self::Exact(h) => h == host,
            Self::Subdomains(d) => {
                host.len() > d.len() + 1
                    && host.ends_with(d.as_str())
                    && host.as_bytes()[host.len() - d.len() - 1] == b'.'
            }
        }
    }
}

impl fmt::Display for HostPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(h) => f.write_str(h),
            Self::Subdomains(d) => write!(f, "*.{d}"),
        }
    }
}

fn check_host(s: &str) -> Result<(), &'static str> {
    if s.is_empty() {
        return Err("empty");
    }
    if s.contains("://") || s.contains('/') {
        return Err("give a hostname, not a URL");
    }
    if s.contains(':') || s.starts_with('[') {
        return Err("no ports or IPv6 addresses");
    }
    if s.contains('*') {
        return Err("a wildcard may only start the pattern, as *.");
    }
    if s.len() > 253 {
        return Err("longer than 253 characters");
    }
    for label in s.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("each label must be 1 to 63 characters");
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err("a label may not start or end with a hyphen");
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("letters, digits, hyphens and underscores only (use punycode)");
        }
    }
    if s.split('.').all(|l| l.bytes().all(|b| b.is_ascii_digit())) {
        return Err("IP addresses are not allowed; name the host");
    }
    Ok(())
}

/// Normalise a host the sandbox asked for: lower case, no trailing dot, no port.
pub fn normalise_host(host: &str) -> Option<String> {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let h = match h.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => {
            name.to_owned()
        }
        _ => h,
    };
    check_host(&h).ok().map(|()| h)
}

pub(crate) fn decide(allow: &[String], deny: &[String], host: &str) -> Decision {
    let Some(host) = normalise_host(host) else {
        return Decision::Deny {
            reason: DenyReason::BadHost,
        };
    };
    let first = |list: &[String]| {
        list.iter()
            .find(|p| HostPattern::parse(p).is_ok_and(|pat| pat.matches(&host)))
            .cloned()
    };
    if let Some(rule) = first(deny) {
        return Decision::Deny {
            reason: DenyReason::Denied { rule },
        };
    }
    match first(allow) {
        Some(rule) => Decision::Allow { rule },
        None => Decision::Deny {
            reason: DenyReason::NotAllowed,
        },
    }
}
