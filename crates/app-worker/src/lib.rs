//! The `laelaps-app` Worker (APP-003): opens the apps that cloud tasks built, for the people who are
//! signed in to Laelaps and for nobody else, before anything goes live.
//!
//! - `/open/{ticket}`: where a press in Laelaps sends the browser. The ticket works once; it becomes a
//!   cookie for this one app, and the browser goes on to
//! - `/a/{view}`: a page of ours, with the strip that says this is a preview, and the app in a frame. It
//!   opens with the cookie alone, so its address is worth nothing to anybody else.
//! - `/f/{frame}/…`: the app's files, for that frame. `{frame}` is made anew each time the page above is
//!   opened, and no address a person sees has it.
//! - `/f/{frame}/api/…`: the app's own server, when it has one ([`server`]).
//!
//! Who may open what is the desk Worker's to say (`hub::apps`): this Worker keeps nothing and cannot
//! read the database. It asks on every request, so an app closes for a person the moment they sign out.
//!
//! An app is code nobody has read, so it is treated as hostile, like a sketch (crates/sketch-worker):
//!
//! - **It has no origin.** Its frame, and every page in it, is sandboxed without `allow-same-origin`: no
//!   cookies, no storage, no service worker, no reach into the page around it or into another app. The
//!   hub answers on the same workers.dev account: never loosen this.
//! - **It calls nothing but its own files.** [`inside`] lets it load from its own address only, and
//!   `frame-src` on the page around it keeps the frame from being sent anywhere else, with what it
//!   knows in the address. So the frame's secret does not get out, and neither does what somebody types.
//!   What policies do not cover everywhere (sketch-worker, "What is left") is left here too.
//! - **It cannot pass for the real thing.** The strip is outside the frame.

use serde_json::Value;

pub mod server;

const STYLE: &str = include_str!("strip.css");
const SHIM: &str = include_str!("shim.js");

/// What the sandbox lets an app do. Never `allow-same-origin`, `allow-top-navigation` or `allow-popups`.
pub const SANDBOX: &str = "allow-scripts allow-forms allow-modals allow-pointer-lock";

/// The policy of our own pages: nothing but the frame, on this address.
pub const AROUND: &str = "default-src 'none'; style-src 'unsafe-inline'; frame-src 'self'; \
     form-action 'none'; base-uri 'none'; frame-ancestors 'none'";

/// The policy of the app's files. `host` is this Worker's own address: a page without an origin is not
/// `'self'` in every browser.
pub fn inside(host: &str) -> String {
    let own = format!("'self' {host}");
    format!(
        "default-src {own} data: blob:; \
         script-src {own} blob: 'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval'; \
         style-src {own} 'unsafe-inline'; connect-src {own} data: blob:; worker-src {own} blob:; \
         frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'; \
         frame-ancestors {own}; sandbox {SANDBOX}"
    )
}

const FEATURES: &str = "camera=(), display-capture=(), geolocation=(), hid=(), \
     identity-credentials-get=(), microphone=(), midi=(), payment=(), publickey-credentials-create=(), \
     publickey-credentials-get=(), serial=(), usb=()";

/// The headers of every answer, but its type and its policy.
pub const HEADERS: [(&str, &str); 7] = [
    // Its own address alone, in the browsers that know it (Chrome): also for what a policy does not
    // cover, like a call set-up from a page inside the page.
    ("connection-allowlist", "(response-origin)"),
    ("cache-control", "no-store"),
    ("referrer-policy", "no-referrer"),
    ("x-robots-tag", "noindex, nofollow, noarchive"),
    ("x-content-type-options", "nosniff"),
    ("x-dns-prefetch-control", "off"),
    ("permissions-policy", FEATURES),
];

/// Letters in a pass, and in the id of a view after `apv_` (`hub::apps::views`).
const SECRET_CHARS: usize = 32;

fn is_secret(part: &str) -> bool {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    part.len() == SECRET_CHARS && part.bytes().all(hex)
}

fn is_view(part: &str) -> bool {
    part.strip_prefix("apv_").is_some_and(is_secret)
}

/// What an address asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked<'a> {
    Open(&'a str),
    View(&'a str),
    /// A frame, and the path of a file in it as it stands in the address.
    File(&'a str, &'a str),
}

pub fn asked(path: &str) -> Option<Asked<'_>> {
    let (kind, rest) = path.strip_prefix('/')?.split_once('/')?;
    match kind {
        "open" if is_secret(rest) => Some(Asked::Open(rest)),
        "a" if is_view(rest) => Some(Asked::View(rest)),
        "f" => {
            let (frame, file) = rest.split_once('/')?;
            is_secret(frame).then_some(Asked::File(frame, file))
        }
        _ => None,
    }
}

/// The cookie of one app: sent for its page and nothing else, and never readable by a script.
pub fn cookie(view: &str, visit: &str, seconds: u64) -> String {
    format!("{view}={visit}; Path=/a/{view}; Max-Age={seconds}; HttpOnly; Secure; SameSite=Lax")
}

/// The visit to `view` among a request's cookies.
pub fn visit_of<'a>(cookies: &'a str, view: &str) -> Option<&'a str> {
    cookies.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == view && is_secret(value)).then_some(value)
    })
}

/// Whether a file may go to who asks for it. The app is in a frame: a file is never a page of its own,
/// so an address of one that got out opens nothing in a browser.
pub fn in_a_frame(destination: Option<&str>) -> bool {
    destination != Some("document")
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

fn document(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{}</title><style>{STYLE}</style></head><body>{body}</body></html>",
        escaped(title)
    )
}

/// The page around an app. `view` is what the desk Worker answered: `{title, number, newest, frame,
/// server}`.
pub fn around(view: &Value) -> String {
    let title = view["title"].as_str().unwrap_or_default();
    let frame = view["frame"].as_str().unwrap_or_default();
    let (number, newest) = (&view["number"], &view["newest"]);
    let kept = if view["server"] == true {
        "Private. Keeps things for a week"
    } else {
        "Private. Nothing in it is kept"
    };
    let which = if number == newest {
        String::new()
    } else {
        format!("<span class=\"old\">Version {number} of {newest}</span>")
    };
    document(
        &format!("Preview: {title}"),
        &format!(
            "<header><b>Preview</b><span class=\"title\">{}</span>{which}\
             <span class=\"note\">{kept}</span></header>\
             <iframe title=\"The app\" sandbox=\"{SANDBOX}\" allow=\"fullscreen; autoplay\" \
             referrerpolicy=\"no-referrer\" src=\"/f/{}/\"></iframe>",
            escaped(title),
            escaped(frame),
        ),
    )
}

/// A page of the app, with the shim before its own code, and with its files found where they are: many
/// builds write addresses from the root of the site (`/app.js`), and here the root is `/f/{frame}/`.
pub fn page(html: &str, frame: &str) -> String {
    let mut out = String::with_capacity(html.len() + SHIM.len() + 256);
    let mut rest = html;
    while let Some(at) = rest.find("=\"/").into_iter().chain(rest.find("='/")).min() {
        let (before, after) = rest.split_at(at + 2);
        out.push_str(before);
        let names = ["src", "href", "poster", "data-src"];
        let mine = names.iter().any(|name| {
            before[..at].strip_suffix(name).is_some_and(|b| {
                b.ends_with(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'')
            })
        });
        // `//host/…` is another site.
        if mine && !after.starts_with("//") {
            out.push_str(&format!("/f/{frame}"));
        }
        rest = after;
    }
    out.push_str(rest);
    let shim = format!("<script>{SHIM}</script>");
    // After the doctype and the head's start: before a doctype the browser reads the page in its old mode.
    let lower = out.to_ascii_lowercase();
    let after = |tag: &str| {
        let at = lower.find(tag)?;
        Some(at + lower[at..].find('>')? + 1)
    };
    let at = after("<head>")
        .or_else(|| after("<head "))
        .or_else(|| after("<html"))
        .or_else(|| after("<!doctype"))
        .unwrap_or(0);
    out.insert_str(at, &shim);
    out
}

/// What an address says that opens nothing for whoever came: the same words whatever the reason is.
pub fn closed() -> String {
    document(
        "Open it from Laelaps",
        "<main><h1>Open this from Laelaps</h1><p>A preview opens from its task, with Open the app, for \
         the people who are signed in there. This address doesn’t open it by itself.</p></main>",
    )
}

pub fn too_often() -> String {
    document(
        "Try again in a minute",
        "<main><h1>That was a lot at once</h1><p>Try again in a minute.</p></main>",
    )
}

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

    use super::{Asked, server};

    const DESK_BINDING: &str = "DESK";
    const LIMITER: &str = "RATE_LIMIT_APP";
    const DEV_FIXTURES_HEADER: &str = "x-sm-dev-fixtures";
    const DESK: &str = "https://desk.internal/internal/apps";

    fn headers(kind: &str, policy: &str) -> Result<Headers> {
        let headers = Headers::new();
        for (name, value) in super::HEADERS {
            headers.set(name, value)?;
        }
        headers.set("content-type", kind)?;
        headers.set("content-security-policy", policy)?;
        Ok(headers)
    }

    fn answer(status: u16, page: &str) -> Result<Response> {
        let headers = headers("text/html; charset=utf-8", super::AROUND)?;
        headers.set("x-frame-options", "DENY")?;
        Ok(Response::ok(page)?
            .with_status(status)
            .with_headers(headers))
    }

    fn is_dev(env: &Env) -> bool {
        env.var("DEV_FIXTURES")
            .is_ok_and(|var| var.to_string() == "1")
    }

    /// The desk Worker's answer: `None` when it opens nothing.
    async fn ask(env: &Env, method: Method, path: &str) -> Result<Option<Response>> {
        let headers = Headers::new();
        if is_dev(env) {
            headers.set(DEV_FIXTURES_HEADER, "1")?;
        }
        let mut init = RequestInit::new();
        init.with_method(method).with_headers(headers);
        let url = format!("{DESK}/{path}");
        let request = Request::new_with_init(&url, &init)?;
        let reply = env.service(DESK_BINDING)?.fetch_request(request).await?;
        // As in sketch-worker: built beside the hub, `worker` answers an `http::Response`.
        #[allow(clippy::useless_conversion)]
        let reply = worker::Response::try_from(reply)
            .map_err(|error| worker::Error::RustError(format!("{error:?}")))?;
        match reply.status_code() {
            200 => Ok(Some(reply)),
            404 => Ok(None),
            status => Err(worker::Error::RustError(format!(
                "the desk Worker answered {status}"
            ))),
        }
    }

    /// Whether this visitor may ask on: guesses cost the hub's database a look.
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

    async fn enter(env: &Env, ticket: &str) -> Result<Response> {
        let Some(mut reply) = ask(env, Method::Post, &format!("enter/{ticket}")).await? else {
            return answer(404, &super::closed());
        };
        let entered: Value = reply.json().await?;
        let view = entered["view"].as_str().unwrap_or_default();
        let visit = entered["visit"].as_str().unwrap_or_default();
        let seconds = entered["seconds"].as_u64().unwrap_or_default();
        let headers = headers("text/html; charset=utf-8", super::AROUND)?;
        headers.set("location", &format!("/a/{view}"))?;
        headers.set("set-cookie", &super::cookie(view, visit, seconds))?;
        Ok(Response::empty()?.with_status(303).with_headers(headers))
    }

    async fn view(req: &Request, env: &Env, view: &str) -> Result<Response> {
        let cookies = req.headers().get("cookie")?.unwrap_or_default();
        let Some(visit) = super::visit_of(&cookies, view) else {
            return answer(404, &super::closed());
        };
        match ask(env, Method::Post, &format!("visit/{view}/{visit}")).await? {
            Some(mut reply) => answer(200, &super::around(&reply.json().await?)),
            None => answer(404, &super::closed()),
        }
    }

    async fn file(req: &Request, env: &Env, frame: &str, path: &str) -> Result<Response> {
        let to = req.headers().get("sec-fetch-dest")?;
        if !super::in_a_frame(to.as_deref()) {
            return answer(404, &super::closed());
        }
        // Its front page has no path, and the desk's route for it no slash.
        let at = format!("file/{frame}/{path}");
        let found = ask(env, Method::Get, at.trim_end_matches('/')).await?;
        let kind = match &found {
            Some(reply) => reply.headers().get("content-type")?.unwrap_or_default(),
            None => "text/plain; charset=utf-8".to_owned(),
        };
        let headers = framed(req, &kind)?;
        let Some(mut reply) = found else {
            let none = Response::ok("There is no such file in this app.")?;
            return Ok(none.with_status(404).with_headers(headers));
        };
        let answer = if kind.starts_with("text/html") {
            Response::ok(super::page(&reply.text().await?, frame))?
        } else {
            Response::from_bytes(reply.bytes().await?)?
        };
        Ok(answer.with_headers(headers))
    }

    /// Our headers on what goes into a frame, readable for its page: without an origin it is another site
    /// even to its own files.
    fn framed(req: &Request, kind: &str) -> Result<Headers> {
        let host = req.url()?.origin().ascii_serialization();
        let headers = headers(kind, &super::inside(&host))?;
        headers.set("access-control-allow-origin", "*")?;
        headers.set("cross-origin-resource-policy", "cross-origin")?;
        Ok(headers)
    }

    /// What a page asks of the app's own server; `None` when the app has none, or the frame is closed.
    async fn served(
        req: &mut Request,
        env: &Env,
        frame: &str,
        path: &str,
    ) -> Result<Option<Response>> {
        let to = req.headers().get("sec-fetch-dest")?;
        if !super::in_a_frame(to.as_deref()) {
            return Ok(None);
        }
        if req.method() == Method::Options {
            // The browser asks this before a page without an origin may send more than a plain form.
            let headers = framed(req, "text/plain; charset=utf-8")?;
            let any = "GET, HEAD, POST, PUT, PATCH, DELETE";
            headers.set("access-control-allow-methods", any)?;
            headers.set("access-control-allow-headers", "authorization, *")?;
            headers.set("access-control-max-age", "600")?;
            let yes = Response::empty()?.with_status(204);
            return Ok(Some(yes.with_headers(headers)));
        }
        let Some(mut app) = ask(env, Method::Get, &format!("server/{frame}")).await? else {
            return Ok(None);
        };
        let app: Value = app.json().await?;
        let says = |name: &str| req.headers().get(name).ok().flatten();
        let long = says("content-length").and_then(|n| n.parse::<usize>().ok());
        let plain = "text/plain; charset=utf-8";
        let too_much = |req: &Request| {
            let words = "A preview takes 1 MB at once, and this was more.";
            let answer = Response::ok(words)?.with_status(413);
            Ok(Some(answer.with_headers(framed(req, plain)?)))
        };
        if long.is_some_and(|long| long > server::BODY_MAX) {
            return too_much(req);
        }
        let body = match req.method() {
            Method::Get | Method::Head => Vec::new(),
            _ => req.bytes().await?,
        };
        if body.len() > server::BODY_MAX {
            return too_much(req);
        }
        // The address the app knows: the one it would have if it were live.
        let query = req.url()?.query().map(|query| format!("?{query}"));
        let at = format!("https://app.internal/{path}{}", query.unwrap_or_default());
        let from = format!("{DESK}/server/{frame}");
        let from = (from.as_str(), is_dev(env).then_some(DEV_FIXTURES_HEADER));
        let what = (req.method(), at.as_str(), req.headers(), body);
        let reply = server::run::ask(env, &app, from, what).await?;
        let headers = framed(req, plain)?;
        headers.set("access-control-expose-headers", "*")?;
        for (name, value) in reply.headers() {
            if server::goes_out(&name) {
                headers.set(&name, &value)?;
            }
        }
        Ok(Some(reply.with_headers(headers)))
    }

    #[event(fetch)]
    pub async fn main(mut req: Request, env: Env, _ctx: Context) -> Result<Response> {
        let path = req.path();
        let reads = matches!(req.method(), Method::Get | Method::Head);
        let asked = super::asked(&path).filter(|asked| {
            matches!(asked, Asked::File(_, path) if server::is_server(path)) || reads
        });
        let Some(asked) = asked else {
            return answer(404, &super::closed());
        };
        if !may_ask(&req, &env).await {
            return answer(429, &super::too_often());
        }
        let answered = match asked {
            Asked::Open(ticket) => enter(&env, ticket).await,
            Asked::View(id) => view(&req, &env, id).await,
            Asked::File(frame, path) if server::is_server(path) => {
                match served(&mut req, &env, frame, path).await {
                    // An app without a server may have a folder of that name.
                    Ok(None) if reads => file(&req, &env, frame, path).await,
                    Ok(None) => answer(404, &super::closed()),
                    Ok(Some(reply)) => Ok(reply),
                    Err(error) => Err(error),
                }
            }
            Asked::File(frame, path) => file(&req, &env, frame, path).await,
        };
        answered.or_else(|error| {
            // Never the address: parts of it are keys.
            worker::console_error!("an app did not open: {error}");
            answer(502, &super::unreachable())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn an_address_asks_for_one_of_three_things_or_nothing() {
        assert_eq!(asked(&format!("/open/{KEY}")), Some(Asked::Open(KEY)));
        let view = format!("apv_{KEY}");
        assert_eq!(asked(&format!("/a/{view}")), Some(Asked::View(&view)));
        assert_eq!(asked(&format!("/f/{KEY}/")), Some(Asked::File(KEY, "")));
        let file = format!("/f/{KEY}/js/a%20b.js");
        assert_eq!(asked(&file), Some(Asked::File(KEY, "js/a%20b.js")));
        for path in [
            "",
            "/",
            "/robots.txt",
            "/internal/apps/enter/x",
            &format!("/open/{KEY}/"),
            &format!("/open/{}", KEY.to_uppercase()),
            &format!("/a/{KEY}"),
            &format!("/a/{view}/x"),
            &format!("/f/{KEY}"),
            &format!("//f/{KEY}/"),
        ] {
            assert_eq!(asked(path), None, "{path}");
        }
    }

    #[test]
    fn a_cookie_is_for_one_app_and_no_script() {
        let view = format!("apv_{KEY}");
        let set = cookie(&view, KEY, 60);
        for part in [
            &*format!("Path=/a/{view}"),
            "HttpOnly",
            "Secure",
            "SameSite=Lax",
            "Max-Age=60",
        ] {
            assert!(set.split("; ").any(|p| p == part), "{part}: {set}");
        }
        assert!(!set.contains("Domain"));
        let sent = format!("a=b; {view}={KEY}; x");
        assert_eq!(visit_of(&sent, &view), Some(KEY));
        assert_eq!(visit_of(&sent, "apv_other"), None);
        assert_eq!(visit_of(&format!("{view}=../../enter"), &view), None);
    }

    #[test]
    fn the_app_is_in_a_frame_without_an_origin() {
        let view = json!({ "title": "</title>\"Bars\"", "number": 1, "newest": 3, "frame": KEY });
        let out = around(&view);
        assert_eq!(out.matches("<iframe").count(), 1);
        assert!(!out.contains("<script"));
        assert!(out.contains(&format!("src=\"/f/{KEY}/\"")));
        assert!(out.contains("Preview: &lt;/title&gt;&quot;Bars&quot;"));
        assert!(out.contains("Version 1 of 3"));
        assert!(in_a_frame(Some("iframe")) && in_a_frame(Some("script")) && in_a_frame(None));
        assert!(!in_a_frame(Some("document")));
        for never in ["allow-same-origin", "allow-top-navigation", "allow-popups"] {
            assert!(!SANDBOX.contains(never), "{never}");
        }
    }

    #[test]
    fn it_loads_from_its_own_address_alone() {
        let policy = inside("https://laelaps-app.test");
        assert!(policy.contains("connect-src 'self' https://laelaps-app.test data: blob:;"));
        assert!(policy.contains("frame-src 'none'") && policy.contains("form-action 'none'"));
        assert!(policy.ends_with(&format!("sandbox {SANDBOX}")));
        assert_eq!(
            policy.matches("https:").count(),
            policy.matches("https://laelaps-app.test").count()
        );
        assert!(!policy.contains('*') && !AROUND.contains("http"));
    }

    #[test]
    fn a_page_finds_its_files_and_has_the_shim_first() {
        let html = "<!DOCTYPE html>\n<html><head><script type=module src=\"/app.js\"></script>\
             <link rel='x' href='/a.css'><a href=\"//else.test/\">x</a><img data-x=\"/no\" src=\"./b.png\">\
             <p title=\"src\">=\"/no\"</p></head>";
        let out = page(html, KEY);
        assert!(out.starts_with("<!DOCTYPE html>\n<html><head><script>"));
        assert!(out.contains(&format!("src=\"/f/{KEY}/app.js\"")));
        assert!(out.contains(&format!("href='/f/{KEY}/a.css'")));
        for same in [
            "href=\"//else.test/\"",
            "data-x=\"/no\"",
            "src=\"./b.png\"",
            ">=\"/no\"<",
        ] {
            assert!(out.contains(same), "{same}");
        }
        // To the letter otherwise.
        let shim = format!("<script>{SHIM}</script>");
        let back = out.replace(&shim, "").replace(&format!("/f/{KEY}"), "");
        assert_eq!(back, html);
        assert!(page("bare", KEY).starts_with("<script>"));
        assert!(page("<header>x</header>", KEY).starts_with("<script>"));
    }
}
