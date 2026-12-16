use super::*;

#[test]
fn route_class_drops_ids_and_the_query() {
    assert_eq!(
        route_class("/v1/threads/th_ab12/pending/tk_9?after=3"),
        "/v1/threads/:id/pending/:id"
    );
    assert_eq!(
        route_class("/v1/machines/mch_1/tunnel"),
        "/v1/machines/:id/tunnel"
    );
    assert_eq!(route_class("/v1/presets"), "/v1/presets");
    assert_eq!(route_class("/"), "/");
    assert_eq!(route_class("/v1/devices/123456"), "/v1/devices/:id");
    let long = "x".repeat(40);
    assert_eq!(
        route_class(&format!("/v1/attachments/{long}")),
        "/v1/attachments/:id"
    );
}

#[test]
fn points_have_the_event_first_and_no_ids() {
    let point = request("GET", "/v1/threads/th_1", 200, 12);
    assert_eq!(
        point.all_blobs(),
        ["request", "GET", "/v1/threads/:id", "2xx"]
    );
    assert_eq!(point.doubles, [12.0, 200.0]);

    assert!(auth_failure("/v1/presets", 200).is_none());
    assert!(auth_failure("/v1/presets", 429).is_none());
    let denied = auth_failure("/v1/threads/th_1/export", 403).expect("403 counts");
    assert_eq!(
        denied.all_blobs(),
        ["auth_failure", "/v1/threads/:id/export", "403"]
    );

    assert_eq!(
        rate_limited("subscribe").all_blobs(),
        ["rate_limited", "subscribe"]
    );
    assert_eq!(push(3, 1, 1, 0).doubles, [3.0, 1.0, 1.0, 0.0]);
    assert_eq!(subscribers(2).all_blobs(), ["subscribers"]);
}
