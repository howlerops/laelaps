//! The `laelaps-sketch` Worker (IDEA-026): opens the sketches of ideas, the web pages an agent built,
//! for whoever has the link: `/{secret}` is the version that was shared. `/{secret}/{n}/{proof}` is version `n`,
//! an address that only the group is shown.
//!
//! With the link off it opens for the people who are signed in to Laelaps (IDEA-043), as an app does
//! (crates/app-worker): `/open/{ticket}` is where a press on Open sends the browser. The ticket works
//! once; it becomes a cookie for this one sketch, and the browser goes on to `/p/{sketch}`, an address
//! that opens nothing without the cookie. Both take `/{n}` for an earlier version.
//!
//! A sketch is code nobody has read, so it is treated as hostile:
//!
//! - **It is nowhere near the app.** This Worker has an address of its own, never one under the app's
//!   domain, and no route but these. Its one cookie opens one sketch here and nothing anywhere else.
//!   It cannot read the database: it asks the A2A Worker for the one page that a secret opens, on
//!   every visit, so a link that is turned off opens nothing from then on, and a cookie nothing once
//!   its person signs out or leaves. Nothing is cached.
//! - **It has no origin.** The page runs in a frame with `sandbox` and without `allow-same-origin`, in
//!   a document that is itself sandboxed ([`POLICY`]): no cookies, no storage, no service worker, no
//!   reach into the document around it, no pop-ups, no downloads, no leaving for another page. This is
//!   what keeps it from the hub, which answers on the same workers.dev account: never loosen it.
//! - **It loads nothing and calls nothing.** `default-src 'none'`: no request, picture, font, script or
//!   form. `frame-src data:` keeps the frame itself from being sent to an address, which is why the page
//!   is in a frame at all: a top page can always navigate away, with what it knows in the address.
//! - **It never learns its own link.** The page is a `data:` address of its own. As a `srcdoc` it would
//!   count as part of the document around it, and in Safari a frame inside it is told that one's address
//!   as its referrer, secret and all.
//! - **It cannot pass for the real thing.** The strip that says "Sketch", and to type nothing private,
//!   is outside the frame, where the page cannot reach or cover it.
//!
//! What is left: a page that is out to do harm can still whisper to its author by ways no policy covers
//! everywhere. Chrome closes them with `connection-allowlist`; Safari and Firefox do not have it, and
//! there a call set-up (WebRTC, from a frame inside the page), a name look-up, or in Safari the report of
//! a policy the page sets itself, gets through. It can carry what a visitor types into the page and
//! nothing of ours: not the link's secret either, nor a sign-in. The hub
//! refuses pages that ask for these openly (`ideas/sketches.rs`), and the strip says the rest.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

/// The policy of the document around the sketch, which the sketch inherits; `script-src` and
/// `style-src` are for the sketch alone.
pub const POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
     img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; \
     frame-src data:; worker-src 'none'; object-src 'none'; form-action 'none'; \
     base-uri 'none'; frame-ancestors 'none'; sandbox allow-scripts allow-forms";

/// The sketch's own policy, the first thing in it: the same again for a browser where a `data:` page
/// inherits less, and no frames with an address in it.
const INSIDE: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
     img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; \
     frame-src 'none'; worker-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'";

/// Every answer's headers.
pub const HEADERS: [(&str, &str); 11] = [
    ("content-type", "text/html; charset=utf-8"),
    ("content-security-policy", POLICY),
    // Nothing, in the browsers that know it (Chrome): also what a policy does not cover.
    ("connection-allowlist", "()"),
    ("cache-control", "no-store"),
    // The address is the key to the page, so it is never handed on.
    ("referrer-policy", "no-referrer"),
    ("x-robots-tag", "noindex, nofollow, noarchive"),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("x-dns-prefetch-control", "off"),
    ("cross-origin-resource-policy", "same-origin"),
    (
        "permissions-policy",
        "accelerometer=(), autoplay=(), camera=(), clipboard-read=(), clipboard-write=(), \
         display-capture=(), encrypted-media=(), fullscreen=(), geolocation=(), gyroscope=(), \
         hid=(), identity-credentials-get=(), magnetometer=(), microphone=(), midi=(), payment=(), \
         publickey-credentials-create=(), publickey-credentials-get=(), screen-wake-lock=(), \
         serial=(), usb=(), web-share=(), xr-spatial-tracking=()",
    ),
];

/// Letters in the secret of a link (`crates/hub/src/ideas/sketches.rs`).
const SECRET_CHARS: usize = 32;

fn is_secret(part: &str) -> bool {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    part.len() == SECRET_CHARS && part.bytes().all(hex)
}

/// The number of a version as an address has it: from 1, and written one way.
fn version(part: &str) -> Option<u32> {
    part.parse()
        .ok()
        .filter(|n: &u32| *n > 0 && n.to_string() == part)
}

/// What an address asks for. Version 0 is the one on the link, and for a signed-in person the newest.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked<'a> {
    /// A link: its secret, the version, and what opens that version.
    Link(&'a str, u32, &'a str),
    /// A ticket, once.
    Open(&'a str, u32),
    /// A sketch by its id, for who has its cookie.
    Held(&'a str, u32),
}

pub fn asked(path: &str) -> Option<Asked<'_>> {
    if let Some((secret, number, proof)) = named(path) {
        return Some(Asked::Link(secret, number, proof));
    }
    let (kind, rest) = path.strip_prefix('/')?.split_once('/')?;
    let (what, number) = match rest.split_once('/') {
        Some((what, number)) => (what, version(number)?),
        None => (rest, 0),
    };
    match kind {
        "open" if is_secret(what) => Some(Asked::Open(what, number)),
        "p" if what.strip_prefix("ids_").is_some_and(is_secret) => Some(Asked::Held(what, number)),
        _ => None,
    }
}

/// Where a sketch opens for who has its cookie.
pub fn held_at(sketch: &str, number: u32) -> String {
    match number {
        0 => format!("/p/{sketch}"),
        number => format!("/p/{sketch}/{number}"),
    }
}

/// The cookie of one sketch: sent for it and nothing else, and never readable by a script.
pub fn cookie(sketch: &str, visit: &str, seconds: u64) -> String {
    format!("{sketch}={visit}; Path=/p/{sketch}; Max-Age={seconds}; HttpOnly; Secure; SameSite=Lax")
}

/// The visit to `sketch` among a request's cookies.
pub fn visit_of<'a>(cookies: &'a str, sketch: &str) -> Option<&'a str> {
    cookies.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == sketch && is_secret(value)).then_some(value)
    })
}

/// What `path` names: the secret of a link, the version (0: the one on it) and what opens that version;
/// or `None` when it names no sketch.
pub fn named(path: &str) -> Option<(&str, u32, &str)> {
    let mut parts = path.strip_prefix('/')?.split('/');
    let secret = parts.next().filter(|secret| is_secret(secret))?;
    let Some(number) = parts.next() else {
        return Some((secret, 0, "0"));
    };
    let number = version(number)?;
    let proof = parts.next().filter(|proof| is_secret(proof))?;
    parts.next().is_none().then_some((secret, number, proof))
}

/// `text` inside an element or a double-quoted attribute.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

const STYLE: &str = include_str!("strip.css");
const SHIM: &str = include_str!("shim.js");

/// A whole document.
fn document(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{}</title><style>{STYLE}</style></head><body>{body}</body></html>",
        escaped(title)
    )
}

/// The document of a sketch: the strip that marks it, and the page in its frame. `page` is what the
/// A2A Worker answered: `{title, html, number, newest}`; `private` for one that only signed-in people see.
pub fn sketch(page: &Value, private: bool) -> String {
    let title = page["title"].as_str().unwrap_or_default();
    let html = page["html"].as_str().unwrap_or_default();
    let (number, newest) = (&page["number"], &page["newest"]);
    let which = if number == newest {
        String::new()
    } else {
        format!("<span class=\"old\">Version {number} of {newest}</span>")
    };
    let inside = format!(
        "<!doctype html><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{INSIDE}\">\
         <script>{SHIM}</script>{html}"
    );
    document(
        &format!("Sketch: {title}"),
        &format!(
            "<header><b>Sketch</b><span class=\"title\">{}</span>{which}\
             <span class=\"note\">{}</span></header>\
             <iframe title=\"The sketch\" sandbox=\"allow-scripts allow-forms\" \
             referrerpolicy=\"no-referrer\" \
             src=\"data:text/html;charset=utf-8;base64,{}\"></iframe>",
            escaped(title),
            match private {
                true => "Not public. Type nothing private",
                false => "Type nothing private",
            },
            STANDARD.encode(inside),
        ),
    )
}

/// What a link that opens nothing says: the same words whether it was turned off, deleted, or never
/// was one.
pub fn closed() -> String {
    document(
        "Nothing to open here",
        "<main><h1>This link doesn’t open anything</h1><p>It may have been turned off, or a part of \
         it is missing. Ask whoever sent it for a new one.</p></main>",
    )
}

/// What an address says that needs a sign-in, whatever the reason is that it opens nothing.
pub fn from_the_app() -> String {
    document(
        "Open it from Laelaps",
        "<main><h1>Open this from Laelaps</h1><p>This sketch opens from its idea, with Open, for the \
         people who are signed in there. This address doesn’t open it by itself.</p></main>",
    )
}

/// What it says to somebody who asks too often.
pub fn too_often() -> String {
    document(
        "Try again in a minute",
        "<main><h1>That was a lot at once</h1><p>Try again in a minute.</p></main>",
    )
}

/// What it says when the sketch could not be fetched.
pub fn unreachable() -> String {
    document(
        "Try again in a moment",
        "<main><h1>This didn’t open</h1><p>Something went wrong on our side. Try again in a moment.\
         </p></main>",
    )
}

#[cfg(target_arch = "wasm32")]
mod entry {
    use serde_json::Value;
    use worker::{Context, Env, Headers, Method, Request, RequestInit, Response, Result, event};

    use super::Asked;

    const A2A_BINDING: &str = "A2A";
    const LIMITER: &str = "RATE_LIMIT_SKETCH";
    /// The same header as `hub::a2a::forward::DEV_FIXTURES_HEADER`: ideas are on in a local run.
    const DEV_FIXTURES_HEADER: &str = "x-sm-dev-fixtures";

    fn answer(status: u16, page: &str) -> Result<Response> {
        let headers = Headers::new();
        for (name, value) in super::HEADERS {
            headers.set(name, value)?;
        }
        Ok(Response::ok(page)?
            .with_status(status)
            .with_headers(headers))
    }

    /// What the A2A Worker has at `path`: `None` when it opens nothing.
    async fn ask(env: &Env, method: Method, path: &str) -> Result<Option<Value>> {
        let headers = Headers::new();
        if env
            .var("DEV_FIXTURES")
            .is_ok_and(|var| var.to_string() == "1")
        {
            headers.set(DEV_FIXTURES_HEADER, "1")?;
        }
        let mut init = RequestInit::new();
        init.with_method(method).with_headers(headers);
        let url = format!("https://a2a.internal/internal/ideas/{path}");
        let request = Request::new_with_init(&url, &init)?;
        let reply = env.service(A2A_BINDING)?.fetch_request(request).await?;
        // Built alone, `worker` answers a `worker::Response`; built beside the hub, whose `http`
        // feature unifies in, an `http::Response`. Converting covers both.
        #[allow(clippy::useless_conversion)]
        let mut reply = worker::Response::try_from(reply)
            .map_err(|error| worker::Error::RustError(format!("{error:?}")))?;
        match reply.status_code() {
            200 => Ok(Some(reply.json().await?)),
            404 => Ok(None),
            status => Err(worker::Error::RustError(format!(
                "the A2A Worker answered {status}"
            ))),
        }
    }

    /// Whether this visitor may ask on: guesses cost the hub's database a look. Without the limiter,
    /// or when it fails, they may.
    async fn may_ask(req: &Request, env: &Env) -> bool {
        let Ok(limiter) = env.rate_limiter(LIMITER) else {
            return true;
        };
        let who = req.headers().get("cf-connecting-ip").ok().flatten();
        match limiter.limit(who.unwrap_or_default()).await {
            Ok(outcome) => outcome.success,
            Err(_) => true,
        }
    }

    /// A ticket becomes the cookie of its sketch, and the browser goes on to that.
    async fn enter(env: &Env, ticket: &str, number: u32) -> Result<Response> {
        let path = format!("sketch-enter/{ticket}");
        let Some(entered) = ask(env, Method::Post, &path).await? else {
            return answer(404, &super::from_the_app());
        };
        let sketch = entered["sketch"].as_str().unwrap_or_default();
        let visit = entered["visit"].as_str().unwrap_or_default();
        let seconds = entered["seconds"].as_u64().unwrap_or_default();
        let gone_on = answer(303, "")?;
        let headers = gone_on.headers().clone();
        headers.set("location", &super::held_at(sketch, number))?;
        headers.set("set-cookie", &super::cookie(sketch, visit, seconds))?;
        Ok(gone_on.with_headers(headers))
    }

    async fn open(req: &Request, env: &Env, asked: Asked<'_>) -> Result<Response> {
        let (found, private) = match asked {
            Asked::Open(ticket, number) => return enter(env, ticket, number).await,
            Asked::Link(secret, number, proof) => {
                let path = format!("sketches/{secret}/{number}/{proof}");
                (ask(env, Method::Get, &path).await?, false)
            }
            Asked::Held(sketch, number) => {
                let cookies = req.headers().get("cookie")?.unwrap_or_default();
                match super::visit_of(&cookies, sketch) {
                    Some(visit) => {
                        let path = format!("sketch-visit/{sketch}/{visit}/{number}");
                        (ask(env, Method::Post, &path).await?, true)
                    }
                    None => (None, true),
                }
            }
        };
        match found {
            Some(page) => answer(200, &super::sketch(&page, private)),
            None if private => answer(404, &super::from_the_app()),
            None => answer(404, &super::closed()),
        }
    }

    #[event(fetch)]
    pub async fn main(req: Request, env: Env, _ctx: Context) -> Result<Response> {
        let path = req.path();
        let asked = match (req.method(), super::asked(&path)) {
            // What only looks an address over would use the ticket up.
            (Method::Head, Some(Asked::Open(..))) => None,
            (Method::Get | Method::Head, asked) => asked,
            _ => None,
        };
        let Some(asked) = asked else {
            return answer(404, &super::closed());
        };
        if !may_ask(&req, &env).await {
            return answer(429, &super::too_often());
        }
        match open(&req, &env, asked).await {
            Ok(reply) => Ok(reply),
            Err(error) => {
                // Never the address: it is the key to the page.
                worker::console_error!("a sketch did not open: {error}");
                answer(502, &super::unreachable())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_path_names_a_sketch_or_nothing() {
        assert_eq!(named(&format!("/{SECRET}")), Some((SECRET, 0, "0")));
        let twelve = format!("/{SECRET}/12/{SECRET}");
        assert_eq!(named(&twelve), Some((SECRET, 12, SECRET)));
        for path in [
            "",
            "/",
            "/robots.txt",
            "/0123456789ABCDEF0123456789ABCDEF",
            "/0123456789abcdef0123456789abcde",
            &format!("/{SECRET}/"),
            &format!("/{SECRET}/1"),
            &format!("/{SECRET}/0/{SECRET}"),
            &format!("/{SECRET}/+1/{SECRET}"),
            &format!("/{SECRET}/01/{SECRET}"),
            &format!("/{SECRET}/1/2"),
            &format!("/{SECRET}/1/{SECRET}/"),
            &format!("/{SECRET}/../1"),
            &format!("//{SECRET}"),
        ] {
            assert_eq!(named(path), None, "{path}");
        }
    }

    #[test]
    fn a_ticket_becomes_the_cookie_of_one_sketch() {
        let id = format!("ids_{SECRET}");
        assert_eq!(
            asked(&format!("/{SECRET}")),
            Some(Asked::Link(SECRET, 0, "0"))
        );
        let open = format!("/open/{SECRET}");
        assert_eq!(asked(&open), Some(Asked::Open(SECRET, 0)));
        assert_eq!(asked(&format!("{open}/2")), Some(Asked::Open(SECRET, 2)));
        for number in [0, 3] {
            assert_eq!(asked(&held_at(&id, number)), Some(Asked::Held(&id, number)));
        }
        for path in [
            "/open/",
            "/open/abc",
            &format!("/open/{SECRET}/"),
            &format!("/open/{SECRET}/0"),
            &format!("/open/{SECRET}/2/3"),
            &format!("/p/{SECRET}"),
            &format!("/p/{id}/"),
            &format!("/p/{id}/02"),
            &format!("/p/apv_{SECRET}"),
        ] {
            assert_eq!(asked(path), None, "{path}");
        }
        let given = cookie(&id, SECRET, 60);
        assert!(given.contains(&format!("; Path=/p/{id};")), "{given}");
        assert!(given.contains("; HttpOnly; Secure; SameSite=Lax"));
        let sent = format!("a=b; {id}={SECRET}; ids_other=1");
        assert_eq!(visit_of(&sent, &id), Some(SECRET));
        assert_eq!(visit_of(&sent, "ids_other"), None);
        assert_eq!(visit_of("", &id), None);
    }

    #[test]
    fn a_private_one_says_who_sees_it() {
        let page = json!({ "title": "A", "html": "<html>", "number": 1, "newest": 1 });
        assert!(sketch(&page, true).contains("Not public. "));
        assert!(!sketch(&page, false).contains("Not public"));
    }

    #[test]
    fn a_page_stays_in_its_frame() {
        let html = "\"></iframe><script>top.x()</script><p title='a&quot;b'>&amp;</p>";
        let page = json!({ "title": "</title><b>\"Hi\"", "html": html, "number": 2, "newest": 2 });
        let out = sketch(&page, false);
        // One frame, one attribute: the page cannot end either.
        assert_eq!(out.matches("<iframe").count(), 1);
        assert_eq!(out.matches("</iframe>").count(), 1);
        assert_eq!(out.matches("<script").count(), 0);
        assert!(out.contains("<title>Sketch: &lt;/title&gt;&lt;b&gt;&quot;Hi&quot;</title>"));
        assert!(!out.contains("class=\"old\""));
        let (_, frame) = out.split_once("<iframe").expect("a frame");
        let (rules, inside) = frame
            .split_once("src=\"data:text/html;charset=utf-8;base64,")
            .expect("its page");
        assert!(
            rules.contains("sandbox=\"allow-scripts allow-forms\""),
            "{rules}"
        );
        // Not a `srcdoc`, which would share this document's address with it.
        assert!(!out.contains("srcdoc"));
        let (inside, _) = inside.split_once('"').expect("an end");
        let inside = String::from_utf8(STANDARD.decode(inside).expect("base64")).expect("utf-8");
        // To the letter, after its policy, and not in the browsers' old mode.
        assert!(inside.starts_with("<!doctype html>") && inside.ends_with(html));
        assert!(inside.find(INSIDE) < inside.find("<script>"));
        assert!(!INSIDE.contains('"'));
    }

    #[test]
    fn an_earlier_version_says_so() {
        let page = json!({ "title": "A", "html": "<html>", "number": 1, "newest": 3 });
        assert!(sketch(&page, false).contains("Version 1 of 3"));
    }

    #[test]
    fn the_policy_lets_nothing_out_and_gives_no_origin() {
        let rules: Vec<&str> = POLICY.split(';').map(str::trim).collect();
        for rule in [
            "default-src 'none'",
            "connect-src 'none'",
            "frame-src data:",
            "form-action 'none'",
            "base-uri 'none'",
            "frame-ancestors 'none'",
            "sandbox allow-scripts allow-forms",
        ] {
            assert!(rules.contains(&rule), "{rule}");
        }
        for never in [
            "allow-same-origin",
            "allow-top-navigation",
            "allow-popups",
            "http",
            "*",
        ] {
            assert!(!POLICY.contains(never), "{never}");
        }
    }
}
