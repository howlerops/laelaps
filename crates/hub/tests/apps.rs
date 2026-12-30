//! Live test of the apps a task shows (APP-003, client-api.md §5.22) through the hub, the A2A Worker,
//! D1, R2 and the app Worker on its own address: `bash scripts/hub-test.sh apps`. Reading them out of a
//! workspace needs a container, so the view is put into the database and the bucket here; the scripts
//! that read one are tried in `apps::tests`.

mod common;

use std::process::{Command, Output};

use common::{http, http_as, init_thread, unique};
use serde_json::Value;

fn wrangler(args: &[&str]) -> Output {
    let var = |name: &str| std::env::var(name).expect("run it with scripts/hub-test.sh");
    let out = Command::new("wrangler")
        .args(args)
        .args(["--local", "--persist-to", &var("HUB_PERSIST")])
        .current_dir(var("HUB_DIR"))
        .output()
        .expect("run wrangler");
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{said}");
    out
}

/// What the app Worker answers: its status, its headers in lower case, and the page.
fn visit(path: &str, headers: &[&str]) -> (u16, String, String) {
    let base = std::env::var("SKETCH_TEST_URL").expect("SKETCH_TEST_URL");
    let mut curl = Command::new("curl");
    curl.args(["-sS", "--max-time", "20", "-D", "-"]);
    for header in headers {
        curl.args(["-H", header]);
    }
    let out = curl.arg(format!("{base}{path}")).output().expect("curl");
    let text = String::from_utf8(out.stdout).expect("text");
    let (head, body) = text.split_once("\r\n\r\n").expect("an answer");
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok());
    (
        status.expect("a status"),
        head.to_ascii_lowercase(),
        body.to_owned(),
    )
}

#[test]
fn an_app_opens_for_who_pressed_and_for_no_address() {
    if std::env::var("HUB_DEV_FIXTURES").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let thread = unique("th", "apps");
    init_thread(&thread, &unique("mch", "apps"));
    let list = format!("/v1/threads/{thread}/apps");
    let apps = || -> Value {
        let reply = http("GET", &list, true, None, None);
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()["apps"].clone()
    };
    assert_eq!(apps(), serde_json::json!([]));

    let view = format!("apv_{:032x}", std::process::id());
    let page = std::env::temp_dir().join(format!("{view}.html"));
    std::fs::write(
        &page,
        "<!doctype html><head></head><script src=\"/app.js\"></script>",
    )
    .expect("page");
    let key = format!("sm-blobs/apps/org_dev/{view}/0");
    wrangler(&[
        "r2",
        "object",
        "put",
        &key,
        "--file",
        page.to_str().expect("utf-8"),
    ]);
    let _ = std::fs::remove_file(&page);
    wrangler(&[
        "d1",
        "execute",
        "DB",
        "--command",
        &format!(
            "INSERT INTO app_views (id, org_id, thread_id, number, place, title, files, bytes, user_id, \
             created_at_ms) VALUES ('{view}', 'org_dev', '{thread}', 1, '{thread}:bars', 'Bars', \
             '[{{\"path\":\"index.html\",\"type\":\"text/html; charset=utf-8\",\"size\":61}}]', 61, \
             'usr_dev', 1)"
        ),
    ]);
    assert_eq!(apps()[0]["title"], "Bars");

    // Nobody opens it without being signed in, and its address alone opens nothing.
    let press = format!("/v1/apps/{view}/open");
    assert_eq!(http("POST", &press, false, None, None).status, 401);
    assert_eq!(
        http_as("POST", &press, Some("nobody"), None, None).status,
        401
    );
    assert_eq!(visit(&format!("/a/{view}"), &[]).0, 404);

    let opened = http("POST", &press, true, None, None);
    assert_eq!(opened.status, 201, "{}", opened.body);
    let url = opened.json()["url"].as_str().expect("url").to_owned();
    let ticket = &url[url.find("/open/").expect("a ticket")..];
    let (status, head, _) = visit(ticket, &[]);
    assert_eq!(status, 303, "{head}");
    assert!(head.contains(&format!("location: /a/{view}\r\n")), "{head}");
    let cookie = head.split("set-cookie: ").nth(1).expect("a cookie");
    assert!(
        cookie.contains("httponly; secure; samesite=lax"),
        "{cookie}"
    );
    let cookie = format!("Cookie: {}", cookie.split(';').next().expect("a value"));
    // The link in the browser's history is used up.
    assert_eq!(visit(ticket, &[]).0, 404);

    let (status, head, body) = visit(&format!("/a/{view}"), &[&cookie]);
    assert_eq!(status, 200, "{body}");
    assert!(
        head.contains("frame-ancestors 'none'") && head.contains("no-store"),
        "{head}"
    );
    let frame = body.split("src=\"/f/").nth(1).expect("a frame");
    let frame = format!("/f/{}", &frame[..33]);
    let (status, head, body) = visit(&frame, &["Sec-Fetch-Dest: iframe"]);
    assert_eq!(status, 200, "{body}");
    assert!(
        head.contains("content-type: text/html; charset=utf-8"),
        "{head}"
    );
    assert!(
        head.contains("sandbox allow-scripts") && !head.contains("allow-same-origin"),
        "{head}"
    );
    assert!(body.contains(&format!("src=\"{frame}app.js\"")), "{body}");
    // A file is never a page of its own, and what is not there is not there.
    assert_eq!(visit(&frame, &["Sec-Fetch-Dest: document"]).0, 404);
    assert_eq!(visit(&format!("{frame}app.js"), &[]).0, 404);
    // The paths between the Workers are not the hub's to hand on.
    let inside = format!("/internal/apps/file/{}", &frame[3..]);
    assert_eq!(http("GET", &inside, true, None, None).status, 404);

    // A deleted task takes it along.
    let gone = http(
        "DELETE",
        &format!("/v1/threads/{thread}"),
        true,
        Some(&unique("idk", "gone")),
        None,
    );
    assert!(gone.status < 300, "{}", gone.body);
    assert_eq!(visit(&format!("/a/{view}"), &[&cookie]).0, 404);
}
