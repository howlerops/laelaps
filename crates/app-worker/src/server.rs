//! The server of a previewed app (APP-008): code that answers under `/api/`, run for the people who try
//! the app and shut off from everything else.
//!
//! It is one class, `App`, a Durable Object, built from Rust with `worker-build`: the agent hands over its
//! `index.js` and its WebAssembly, and Laelaps brings what stands around it, here and once it is live. So
//! an app has one server with one store, and one request at a time reaches it.
//!
//! The code is as unread as the rest of the app. It gets a Worker of its own, made by Cloudflare's Worker
//! Loader from the copy the task showed, and inside it:
//!
//! - **no network**: every `fetch` and `connect` throws, so nothing typed into a preview leaves it;
//! - **no binding and no key**: its `env` is empty, and it cannot reach the object it runs in, which has
//!   the way to the desk Worker;
//! - **a store of its own**, for this one version, which goes a week after somebody last used it;
//! - **a limit of work** for each request.
//!
//! What comes from it goes back with our headers and few of its own ([`KEPT`]): it sets no cookie, sends
//! nobody elsewhere, and the policy of its frame (lib.rs) stays the same. What it is asked has nothing of
//! ours in it either: not the frame's secret, and not who is asking.

/// Where an app's server answers; everything else in an app is a file.
const AT: &str = "api";
/// Most bytes sent to it at once.
pub const BODY_MAX: usize = 1024 * 1024;
/// Most characters of its own words when it fails.
const WORDS_MAX: usize = 500;

/// What a page may send to it, besides `x-…`.
const SENT: [&str; 5] = [
    "accept",
    "accept-language",
    "authorization",
    "content-type",
    "if-none-match",
];
/// What it may say about its answer, besides `x-…`.
const KEPT: [&str; 4] = ["content-type", "content-language", "etag", "retry-after"];
/// Names that start with `x-` and are ours or Cloudflare's to say.
const OURS: [&str; 6] = [
    "x-laelaps",
    "x-sm-",
    "x-forwarded",
    "x-real-ip",
    "x-frame-options",
    "x-robots-tag",
];

/// Whether a path of an app is its server's.
pub fn is_server(path: &str) -> bool {
    path.split('/').next() == Some(AT)
}

fn passes(name: &str, known: &[&str]) -> bool {
    let own = name.starts_with("x-")
        && name != "x-content-type-options"
        && name != "x-dns-prefetch-control"
        && !OURS.iter().any(|ours| name.starts_with(ours));
    own || known.contains(&name)
}

/// Whether a header of a page's request goes on to the server. `name` is in lower case.
pub fn goes_in(name: &str) -> bool {
    passes(name, &SENT)
}

/// Whether a header of the server's answer goes back to the page.
pub fn goes_out(name: &str) -> bool {
    passes(name, &KEPT)
}

/// What a page is told when the server broke down: whoever tries the app says it to the agent.
pub fn broken(why: &str) -> String {
    let why: String = why
        .chars()
        .filter(|c| !c.is_control())
        .take(WORDS_MAX)
        .collect();
    format!("The app's server failed: {why}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_under_api_is_the_servers_and_nothing_else() {
        for path in ["api", "api/", "api/notes/1", "api/a%20b"] {
            assert!(is_server(path), "{path}");
        }
        for path in ["", "apis", "app.js", "x/api/notes", "API/notes", "api.js"] {
            assert!(!is_server(path), "{path}");
        }
    }

    #[test]
    fn it_is_told_nothing_of_ours_and_says_nothing_for_us() {
        for name in ["content-type", "authorization", "x-name", "accept"] {
            assert!(goes_in(name), "{name}");
        }
        for name in [
            "cookie",
            "host",
            "origin",
            "referer",
            "cf-connecting-ip",
            "x-forwarded-for",
            "x-real-ip",
            "x-laelaps-app",
            "x-sm-dev-fixtures",
        ] {
            assert!(!goes_in(name), "{name}");
        }
        for name in ["content-type", "etag", "x-total"] {
            assert!(goes_out(name), "{name}");
        }
        for name in [
            "set-cookie",
            "location",
            "refresh",
            "content-security-policy",
            "access-control-allow-origin",
            "clear-site-data",
            "x-frame-options",
            "x-robots-tag",
            "x-content-type-options",
        ] {
            assert!(!goes_out(name), "{name}");
        }
    }

    #[test]
    fn the_build_reads_no_package_json() {
        // The deploy makes a package.json here, and worker-build stops on it (see `run`).
        let file_import = ["module = ", "\"/"].concat();
        for source in [include_str!("lib.rs"), include_str!("server.rs")] {
            assert!(
                !source
                    .lines()
                    .any(|line| { line.trim_start().starts_with(&file_import) })
            );
        }
    }

    #[test]
    fn what_broke_is_said_in_few_words() {
        assert_eq!(broken("no\nroom"), "The app's server failed: noroom");
        assert!(broken(&"é".repeat(5000)).chars().count() < 600);
    }
}

#[cfg(target_arch = "wasm32")]
pub mod run {
    use serde_json::{Value, json};
    use worker::wasm_bindgen;
    use worker::wasm_bindgen::prelude::*;
    use worker::{
        DurableObject, Env, Headers, Method, Request, RequestInit, Response, Result, State,
        durable_object, js_sys,
    };

    /// The objects the servers run in, one for each view.
    const BINDING: &str = "APP_SERVER";
    /// What the object is told about the code, beside the page's request.
    const HEADER: &str = "x-laelaps-app";
    /// The day of the Workers runtime that apps are run as, here and live (`hub::apps::cloudflare`).
    const DAY: &str = "2026-10-01";
    /// Most work for one request. The free plan that live apps run on gives them less (docs/ops/hub.md).
    const CPU_MS: u32 = 500;
    /// How long after its last use what a preview kept goes.
    const KEEP_DAYS: u32 = 7;

    // The JavaScript stands here and not in a file of its own. With `module = "/src/…"` the build reads a
    // package.json beside Cargo.toml, and the deploy makes one there to install wrangler: worker-build
    // 0.8.7 then stops ("invalid type: map, expected a string").
    #[wasm_bindgen(
        inline_js = r#"
// Runs the server of a previewed app (server.rs): the few calls that the Rust library has no words for.
// The app's code gets a Worker of its own (Cloudflare's Worker Loader), made here and given nothing: no
// network, no binding, no key. Its class `App` runs inside the object below as a facet, with a database
// that is its own and no way to the object's.

const APP = "app";
const DAY_MS = 24 * 60 * 60 * 1000;

/** The app's modules, as the desk Worker keeps them: `from` is their address there. */
async function read(desk, from, names, headers) {
  const modules = {};
  for (const name of names) {
    const found = await desk.fetch(`${from}/${name}`, { headers });
    if (!found.ok) throw new Error(`the desk Worker answered ${found.status}`);
    modules[name] = name.endsWith(".wasm") ? { wasm: await found.arrayBuffer() } : await found.text();
  }
  return modules;
}

/** Answers a page's `request` with the app that its header `told` says. The app's code is read only when
 * no copy of it is warm, and is not told that header. */
export async function answer(ctx, env, told, request) {
  const { id, from, names, headers, day, cpuMs, keepDays } = JSON.parse(request.headers.get(told));
  const asked = new Request(request);
  asked.headers.delete(told);
  const until = Date.now() + keepDays * DAY_MS;
  if (((await ctx.storage.getAlarm()) ?? 0) < until - DAY_MS) await ctx.storage.setAlarm(until);
  const app = ctx.facets.get(APP, async () => {
    const worker = env.LOADER.get(id, async () => {
      const modules = await read(env.DESK, from, names, headers);
      return { compatibilityDate: day, mainModule: "index.js", modules, env: {}, globalOutbound: null, limits: { cpuMs } };
    });
    return { class: worker.getDurableObjectClass("App") };
  });
  return app.fetch(asked);
}

/** Nobody came for a while: what the app kept goes, and what this object knows. */
export async function forget(ctx) {
  ctx.facets.delete(APP);
  await ctx.storage.deleteAll();
}
"#,
        wasm_bindgen = worker::wasm_bindgen,
        js_sys = worker::js_sys,
        wasm_bindgen_futures = worker::wasm_bindgen_futures
    )]
    extern "C" {
        #[wasm_bindgen(catch)]
        async fn answer(
            ctx: &JsValue,
            env: &JsValue,
            told: &str,
            request: &JsValue,
        ) -> std::result::Result<JsValue, JsValue>;
        #[wasm_bindgen(catch)]
        async fn forget(ctx: &JsValue) -> std::result::Result<JsValue, JsValue>;
    }

    /// What the server runs in: one for each view, by its id.
    #[durable_object(alarm)]
    pub struct AppServer {
        ctx: JsValue,
        env: JsValue,
    }

    impl DurableObject for AppServer {
        fn new(state: State, env: Env) -> Self {
            Self {
                ctx: state._inner().into(),
                env: env.into(),
            }
        }

        async fn fetch(&self, req: Request) -> Result<Response> {
            match answer(&self.ctx, &self.env, HEADER, req.inner()).await {
                Ok(reply) => Ok(reply.unchecked_into::<worker::web_sys::Response>().into()),
                Err(error) => {
                    let words = js_sys::Error::from(error).message();
                    let words = words.as_string().unwrap_or_default();
                    Ok(Response::ok(super::broken(&words))?.with_status(502))
                }
            }
        }

        async fn alarm(&self) -> Result<Response> {
            forget(&self.ctx).await?;
            Response::empty()
        }
    }

    /// Asks the server of the view `app.view`, whose modules the desk Worker has at `from`.
    pub async fn ask(
        env: &Env,
        app: &Value,
        (from, dev): (&str, Option<&str>),
        (method, at, sent, body): (Method, &str, &Headers, Vec<u8>),
    ) -> Result<Response> {
        let view = app["view"].as_str().unwrap_or_default();
        let told = json!({
            "id": view,
            "from": from,
            "names": app["modules"],
            "headers": dev.map(|name| json!({ (name): "1" })).unwrap_or(json!({})),
            "day": DAY,
            "cpuMs": CPU_MS,
            "keepDays": KEEP_DAYS,
        });
        let headers = Headers::new();
        for (name, value) in sent {
            if super::goes_in(&name) {
                headers.set(&name, &value)?;
            }
        }
        headers.set(HEADER, &told.to_string())?;
        let mut init = RequestInit::new();
        init.with_method(method).with_headers(headers);
        if !body.is_empty() {
            init.with_body(Some(js_sys::Uint8Array::from(body.as_slice()).into()));
        }
        let request = Request::new_with_init(at, &init)?;
        let objects = env.durable_object(BINDING)?;
        let object = objects.id_from_name(view)?;
        object.get_stub()?.fetch_with_request(request).await
    }
}
