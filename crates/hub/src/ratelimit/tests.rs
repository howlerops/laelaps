use super::*;

#[test]
fn tokens_are_hashed_and_subscribe_has_its_own_limiter() {
    let (limiter, key) = classify(
        "GET",
        "/v1/threads/th_1",
        Some("Bearer sm_secret"),
        Some("1.2.3.4"),
        false,
    )
    .expect("limited");
    assert_eq!(limiter, Limiter::Api);
    assert!(key.starts_with("tok:"), "{key}");
    assert!(!key.contains("sm_secret"));
    assert_eq!(key.len(), 4 + 32);

    let (limiter, same) = classify(
        "GET",
        "/v1/threads/th_1/subscribe",
        Some("Bearer sm_secret"),
        None,
        false,
    )
    .expect("limited");
    assert_eq!(limiter, Limiter::Subscribe);
    assert_eq!(same, key, "one caller, one key");
}

#[test]
fn without_a_token_the_ip_is_the_key_and_without_either_nothing_is_limited() {
    assert_eq!(
        classify(
            "PUT",
            "/v1/attachments/org_1/att_1/upload",
            None,
            Some("1.2.3.4"),
            false
        ),
        Some((Limiter::Api, "ip:1.2.3.4".to_owned()))
    );
    assert_eq!(classify("GET", "/v1/presets", None, None, false), None);
    assert_eq!(
        classify("GET", "/healthz", Some("Bearer x"), Some("1.2.3.4"), false),
        None
    );
    assert_eq!(
        classify("GET", "/index.html", None, Some("1.2.3.4"), false),
        None
    );
}

#[test]
fn the_dev_token_is_exempt_only_with_dev_fixtures() {
    assert_eq!(
        classify("GET", "/v1/presets", Some("Bearer dev"), None, true),
        None
    );
    assert!(classify("GET", "/v1/presets", Some("Bearer dev"), None, false).is_some());
}

#[test]
fn ui_profile_writes_and_checks_have_their_own_limiter() {
    let token = Some("Bearer smt_x");
    for (method, path) in [
        ("PUT", "/v1/ui/profile"),
        ("POST", "/v1/ui/profile/check"),
        ("POST", "/v1/ui/profile/check/"),
    ] {
        let (limiter, _) = classify(method, path, token, None, false).expect("limited");
        assert_eq!(limiter, Limiter::UiProfile, "{method} {path}");
        assert_eq!(limiter.binding(), "RATE_LIMIT_UI_PROFILE");
    }
    for (method, path) in [("GET", "/v1/ui/profile"), ("DELETE", "/v1/ui/profile")] {
        let (limiter, _) = classify(method, path, token, None, false).expect("limited");
        assert_eq!(limiter, Limiter::Api, "{method} {path}");
    }
}
