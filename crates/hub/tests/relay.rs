//! M2B-018: the hub's side of relayed agents, natively. The registry's use of a machine's list
//! is in the crate's own tests (`a2a::registry_tests`), the runner's in `runner/tests/relay.rs`.

use a2a_edge::client::registry::{NetError, UrlPolicy, card_url, check_url};
use hub::agents::relay::{
    RelayCall, code_name, listed_of, net_error, parse_error, parse_head, status_of,
};
use protocol::tunnel::{Frame, RelayErrorCode};
use serde_json::json;

const LISTED: &str = "http://10.0.0.5:8080/a2a";

fn call(url: &str) -> RelayCall {
    RelayCall {
        method: "GET".to_owned(),
        url: url.to_owned(),
        headers: vec![("accept".to_owned(), "application/json".to_owned())],
        body: None,
        timeout_ms: 5_000,
        max_bytes: 64 * 1024,
    }
}

#[test]
fn the_machine_do_relays_only_listed_urls_in_bounds() {
    let listed = vec![LISTED.to_owned()];
    assert_eq!(call(LISTED).check(&listed), Ok(()));
    assert_eq!(
        call("http://10.0.0.5:8080/a2a/.well-known/agent-card.json").check(&listed),
        Ok(())
    );
    for url in [
        "http://10.0.0.5:8080/a2ab",
        "http://10.0.0.5:8081/a2a",
        "https://10.0.0.5:8080/a2a",
        "http://169.254.169.254/latest/meta-data",
        "http://user:pw@10.0.0.5:8080/a2a",
    ] {
        assert_eq!(
            call(url).check(&listed).map_err(|(code, _)| code),
            Err(RelayErrorCode::NotListed),
            "{url}"
        );
    }
    assert_eq!(
        call(LISTED).check(&[]).map_err(|(code, _)| code),
        Err(RelayErrorCode::RelayOff)
    );
    let mut delete = call(LISTED);
    delete.method = "DELETE".to_owned();
    let mut slow = call(LISTED);
    slow.timeout_ms = 3_600_000;
    let mut huge = call(LISTED);
    huge.max_bytes = 1 << 30;
    let mut big_body = call(LISTED);
    big_body.body = Some("A".repeat(400 * 1024));
    for bad in [delete, slow, huge, big_body] {
        assert_eq!(
            bad.check(&listed).map_err(|(code, _)| code),
            Err(RelayErrorCode::Protocol)
        );
    }
    // The call is the runner's frame, word for word.
    let Frame::RelayRequest {
        request_id,
        url,
        timeout_ms,
        ..
    } = call(LISTED).frame("rly_1")
    else {
        panic!("a relay_request");
    };
    assert_eq!(
        (request_id.as_str(), url.as_str(), timeout_ms),
        ("rly_1", LISTED, 5_000)
    );
    // Unknown fields are refused, so a caller cannot slip in more than the frame carries.
    assert!(
        serde_json::from_value::<RelayCall>(json!({
            "method": "GET", "url": LISTED, "timeout_ms": 1, "max_bytes": 1, "follow": true
        }))
        .is_err()
    );
}

#[test]
fn the_list_comes_from_the_machines_hello() {
    let stored = json!({ "harnesses": ["claude"], "relays": [LISTED, 7] });
    assert_eq!(listed_of(&stored), vec![LISTED.to_owned()]);
    assert!(listed_of(&json!({ "harnesses": [] })).is_empty());
    assert!(listed_of(&serde_json::Value::Null).is_empty());
}

#[test]
fn answers_and_failures_are_read_back() {
    assert_eq!(
        parse_head(Some("302"), Some(r#"[["Location","http://10.0.0.9/x"]]"#)).ok(),
        Some((
            302,
            vec![("location".to_owned(), "http://10.0.0.9/x".to_owned())]
        ))
    );
    assert!(parse_head(None, None).is_err());
    assert!(matches!(
        parse_error(r#"{"code":"timeout","message":"slow"}"#),
        NetError::Timeout
    ));
    assert!(matches!(
        parse_error(r#"{"code":"too_large","message":"big"}"#),
        NetError::TooLarge
    ));
    let NetError::Other(why) = parse_error(r#"{"code":"not_listed","message":"no"}"#) else {
        panic!("other");
    };
    assert!(why.contains("not_listed"), "{why}");
    assert!(matches!(net_error(None, "?"), NetError::Other(_)));
    for (code, status) in [
        (RelayErrorCode::NotListed, 403),
        (RelayErrorCode::RelayOff, 403),
        (RelayErrorCode::TooMany, 429),
        (RelayErrorCode::MachineOffline, 503),
        (RelayErrorCode::Timeout, 504),
        (RelayErrorCode::Unreachable, 502),
        (RelayErrorCode::TunnelLost, 502),
    ] {
        assert_eq!(status_of(code), status, "{}", code_name(code));
    }
    assert_eq!(code_name(RelayErrorCode::MachineOffline), "machine_offline");
}

#[test]
fn the_guard_is_relaxed_only_for_the_listed_url() {
    let relayed = UrlPolicy::relayed(LISTED);
    // A private address over plain HTTP, under the listed URL: allowed, and never resolved.
    let target = check_url("http://10.0.0.5:8080/a2a/rpc", &relayed).expect("listed");
    assert!(target.ip.is_none());
    assert_eq!(
        card_url(LISTED, &relayed).expect("card").url.as_str(),
        "http://10.0.0.5:8080/a2a/.well-known/agent-card.json"
    );
    // Anything else is refused, the other private addresses of that network included.
    for url in [
        "http://10.0.0.5:8080/admin",
        "http://10.0.0.6:8080/a2a",
        "http://localhost:8080/a2a",
        "https://agent.example.com/a2a",
    ] {
        assert!(check_url(url, &relayed).is_err(), "{url}");
    }
    // Without the list the same address is refused as ever.
    let strict = UrlPolicy {
        allow_loopback: false,
        relayed: None,
    };
    assert!(check_url(LISTED, &strict).is_err());
}
