//! The `laelaps-sketch` Worker (IDEA-026): opens the sketches of ideas, the web pages an agent built,
//! for whoever has the link: `/{secret}` is the newest version. `/{secret}/{n}/{proof}` is version `n`,
//! an address that only the group is shown.
//!
//! A sketch is code nobody has read, so it is treated as hostile:
//!
//! - **It is nowhere near the app.** This Worker has an address of its own, never one under the app's
//!   domain, sets no cookie, and has no route but these two. It cannot read the database: it asks the
//!   A2A Worker for the one page that a secret opens, on every visit, so a link that is turned off
//!   opens nothing from then on. Nothing is cached.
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

/// What `path` names: the secret of a link, the version (0: the newest) and what opens that version;
/// or `None` when it names no sketch.
pub fn named(path: &str) -> Option<(&str, u32, &str)> {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let known = |part: &str| part.len() == SECRET_CHARS && part.bytes().all(hex);
    let mut parts = path.strip_prefix('/')?.split('/');
    let secret = parts.next().filter(|secret| known(secret))?;
    let Some(number) = parts.next() else {
        return Some((secret, 0, "0"));
    };
    let number = number
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == number)?;
    let proof = parts.next().filter(|proof| known(proof))?;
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
/// A2A Worker answered: `{title, html, number, newest}`.
pub fn sketch(page: &Value) -> String {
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
             <span class=\"note\">Type nothing private</span></header>\
             <iframe title=\"The sketch\" sandbox=\"allow-scripts allow-forms\" \
             referrerpolicy=\"no-referrer\" \
             src=\"data:text/html;charset=utf-8;base64,{}\"></iframe>",
            escaped(title),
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

    /// The page the A2A Worker has for this link: `None` when it opens nothing.
    async fn asked(env: &Env, (secret, number, proof): (&str, u32, &str)) -> Result<Option<Value>> {
        let headers = Headers::new();
        if env
            .var("DEV_FIXTURES")
            .is_ok_and(|var| var.to_string() == "1")
        {
            headers.set(DEV_FIXTURES_HEADER, "1")?;
        }
        let mut init = RequestInit::new();
        init.with_method(Method::Get).with_headers(headers);
        let url = format!("https://a2a.internal/internal/ideas/sketches/{secret}/{number}/{proof}");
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

    #[event(fetch)]
    pub async fn main(req: Request, env: Env, _ctx: Context) -> Result<Response> {
        let path = req.path();
        let named = match req.method() {
            Method::Get | Method::Head => super::named(&path),
            _ => None,
        };
        let Some(named) = named else {
            return answer(404, &super::closed());
        };
        if !may_ask(&req, &env).await {
            return answer(429, &super::too_often());
        }
        match asked(&env, named).await {
            Ok(Some(page)) => answer(200, &super::sketch(&page)),
            Ok(None) => answer(404, &super::closed()),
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
    fn a_page_stays_in_its_frame() {
        let html = "\"></iframe><script>top.x()</script><p title='a&quot;b'>&amp;</p>";
        let page = json!({ "title": "</title><b>\"Hi\"", "html": html, "number": 2, "newest": 2 });
        let out = sketch(&page);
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
        assert!(sketch(&page).contains("Version 1 of 3"));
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
