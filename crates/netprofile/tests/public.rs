//! The public profile end to end: a Loadout's network section becomes the Workspace
//! DO's egress config, the config decides hosts, and the decision log becomes the view.

use loadout::Loadout;
use netprofile::{Decision, DenyReason, EgressConfig, NetError, parse_log};

fn network(yaml: &str) -> Loadout {
    Loadout::from_yaml(yaml).unwrap()
}

#[test]
fn a_profile_becomes_the_workspace_egress_config() {
    let l = network(
        "network:\n  profile: public\n  allow: [GitHub.com, '*.githubusercontent.com', registry.npmjs.org., github.com]\n  deny: [gist.github.com]\n",
    );
    let c = EgressConfig::from_network(l.network.as_ref())
        .unwrap()
        .with_hosts(["hub.example.com"])
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&c.to_json()).unwrap(),
        serde_json::json!({
            "profile": "public",
            "enableInternet": false,
            "allow": ["*.githubusercontent.com", "github.com", "hub.example.com", "registry.npmjs.org"],
            "deny": ["gist.github.com"],
        })
    );
}

#[test]
fn deny_is_checked_before_allow_and_wildcards_skip_the_apex() {
    let l = network("network:\n  allow: ['*.github.com', github.com]\n  deny: [gist.github.com]\n");
    let c = EgressConfig::from_network(l.network.as_ref()).unwrap();
    assert_eq!(
        c.decide("API.GitHub.com:443"),
        Decision::Allow {
            rule: "*.github.com".into()
        }
    );
    assert_eq!(
        c.decide("github.com."),
        Decision::Allow {
            rule: "github.com".into()
        }
    );
    assert_eq!(
        c.decide("gist.github.com"),
        Decision::Deny {
            reason: DenyReason::Denied {
                rule: "gist.github.com".into()
            }
        }
    );
    assert_eq!(
        c.decide("evilgithub.com"),
        Decision::Deny {
            reason: DenyReason::NotAllowed
        }
    );
    assert_eq!(
        c.decide("140.82.112.3"),
        Decision::Deny {
            reason: DenyReason::BadHost
        }
    );
}

#[test]
fn bad_patterns_and_other_profiles_are_refused() {
    for bad in [
        "https://github.com",
        "github.com:443",
        "*.com",
        "a.*.com",
        "10.0.0.1",
        "",
    ] {
        let l = network(&format!("network:\n  allow: ['{bad}']\n"));
        assert!(
            matches!(
                EgressConfig::from_network(l.network.as_ref()),
                Err(NetError::BadPattern { list: "allow", .. })
            ),
            "{bad:?}"
        );
    }
    let l = network("network:\n  profile: tailnet\n");
    assert_eq!(
        EgressConfig::from_network(l.network.as_ref()),
        Err(NetError::NotYet("tailnet"))
    );
}

#[test]
fn the_denied_host_log_becomes_the_egress_view() {
    let log = r#"
{"ts":"2026-12-16T07:00:02Z","host":"pypi.org","decision":"deny","reason":"not-allowed"}
{"ts":"2026-12-16T07:00:01Z","host":"github.com","decision":"allow","rule":"github.com"}
{"ts":"2026-12-16T07:00:00Z","host":"PyPI.org","decision":"deny","reason":"not-allowed"}
{"ts":"2026-12-16T07:00:05Z","host":"gist.github.com","decision":"deny","reason":"denied","rule":"gist.github.com"}
not json
{"ts":"2026-12-16T07:00:06Z","host":"x","decision":"maybe"}
"#;
    let v = parse_log(log);
    assert_eq!(v.allowed, 1);
    assert_eq!(v.skipped, 2);
    assert_eq!(
        serde_json::to_value(&v.denied).unwrap(),
        serde_json::json!([
            {"host": "pypi.org", "count": 2, "firstSeen": "2026-12-16T07:00:00Z", "lastSeen": "2026-12-16T07:00:02Z", "reason": "not-allowed", "suggestAllow": "pypi.org"},
            {"host": "gist.github.com", "count": 1, "firstSeen": "2026-12-16T07:00:05Z", "lastSeen": "2026-12-16T07:00:05Z", "reason": "denied", "rule": "gist.github.com"},
        ])
    );
}
