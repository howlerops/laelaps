use std::time::{Duration, Instant};

use super::{Limits, ModError, Sandbox};

fn load(source: &str) -> Sandbox {
    Sandbox::load("test.js", source, Limits::default()).expect("the mod loads")
}

#[test]
fn renders_plain_data_from_a_snapshot() {
    let sandbox = load(
        r#"
        export default function ({ session, now }) {
          if (session.status !== "working") return null;
          const s = Math.floor((now - session.startedAt) / 1000);
          return { text: `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`, tone: "working" };
        }
        "#,
    );
    let out = sandbox
        .call(r#"{"session":{"status":"working","startedAt":0},"now":125000}"#)
        .unwrap();
    assert_eq!(out, r#"{"text":"2:05","tone":"working"}"#);
    assert_eq!(
        sandbox
            .call(r#"{"session":{"status":"idle"},"now":0}"#)
            .unwrap(),
        "null"
    );
}

#[test]
fn undefined_is_null() {
    let sandbox = load("export default () => {}");
    assert_eq!(sandbox.call("{}").unwrap(), "null");
}

#[test]
fn no_host_globals_leak_in() {
    let sandbox = load(
        r#"
        export default () => ({
          fetch: typeof fetch,
          require: typeof require,
          process: typeof process,
          console: typeof console,
          setTimeout: typeof setTimeout,
          setInterval: typeof setInterval,
          queueMicrotask: typeof queueMicrotask,
          XMLHttpRequest: typeof XMLHttpRequest,
          WebSocket: typeof WebSocket,
          performance: typeof performance,
          std: typeof std,
          os: typeof os,
          nsh: typeof nsh,
          Deno: typeof Deno,
          Bun: typeof Bun,
          globals: Object.getOwnPropertyNames(globalThis).sort(),
        });
        "#,
    );
    let out = sandbox.call("{}").unwrap();
    for name in [
        "fetch",
        "require",
        "process",
        "console",
        "setTimeout",
        "setInterval",
        "queueMicrotask",
        "XMLHttpRequest",
        "WebSocket",
        "performance",
        "std",
        "os",
        "nsh",
        "Deno",
        "Bun",
    ] {
        assert!(
            out.contains(&format!(r#""{name}":"undefined""#)),
            "{name} is defined: {out}"
        );
    }
    // globalThis holds the language's built-ins and nothing of a host's.
    let start = out.find(r#""globals":["#).unwrap() + r#""globals":["#.len();
    let end = out[start..].find(']').unwrap() + start;
    let globals: Vec<&str> = out[start..end]
        .split(',')
        .map(|g| g.trim_matches('"'))
        .collect();
    let allowed = [
        "AggregateError",
        "Array",
        "ArrayBuffer",
        "AsyncDisposableStack",
        "BigInt",
        "Boolean",
        "Date",
        "DisposableStack",
        "Error",
        "EvalError",
        "FinalizationRegistry",
        "Function",
        "Infinity",
        "InternalError",
        "Iterator",
        "JSON",
        "Map",
        "Math",
        "NaN",
        "Number",
        "Object",
        "Promise",
        "RangeError",
        "Reflect",
        "ReferenceError",
        "RegExp",
        "Set",
        "String",
        "SuppressedError",
        "Symbol",
        "SyntaxError",
        "TypeError",
        "URIError",
        "WeakMap",
        "WeakRef",
        "WeakSet",
        "decodeURI",
        "decodeURIComponent",
        "encodeURI",
        "encodeURIComponent",
        "escape",
        "eval",
        "globalThis",
        "isFinite",
        "isNaN",
        "parseFloat",
        "parseInt",
        "undefined",
        "unescape",
    ];
    for global in &globals {
        assert!(
            allowed.contains(global),
            "unexpected global {global}: {globals:?}"
        );
    }
}

#[test]
fn imports_are_refused() {
    let err = Sandbox::load(
        "net.js",
        r#"import fs from "fs"; export default () => fs;"#,
        Limits::default(),
    )
    .err()
    .unwrap();
    assert!(matches!(err, ModError::Load(_)), "{err:?}");

    // A dynamic import loads nothing either.
    let sandbox = load(
        r#"
        let seen = "pending";
        import("os").then(() => { seen = "loaded"; }, (e) => { seen = "refused"; });
        export default () => seen;
        "#,
    );
    assert_ne!(sandbox.call("{}").unwrap(), r#""loaded""#);
}

#[test]
fn state_does_not_reach_the_input() {
    // The mod may change its copy; the next call gets a fresh one.
    let sandbox = load(
        r#"
        export default (input) => { const before = input.n; input.n = 99; return before; }
        "#,
    );
    assert_eq!(sandbox.call(r#"{"n":1}"#).unwrap(), "1");
    assert_eq!(sandbox.call(r#"{"n":1}"#).unwrap(), "1");
}

#[test]
fn a_throwing_mod_is_an_error() {
    let sandbox = load(r#"export default () => { throw new Error("boom"); }"#);
    assert_eq!(sandbox.call("{}"), Err(ModError::Threw("boom".into())));

    let err = Sandbox::load(
        "top.js",
        r#"throw new TypeError("at load"); export default () => 1;"#,
        Limits::default(),
    )
    .err()
    .unwrap();
    assert_eq!(err, ModError::Threw("at load".into()));
}

#[test]
fn a_syntax_error_or_no_function_does_not_load() {
    let err = Sandbox::load("bad.js", "export default (", Limits::default())
        .err()
        .unwrap();
    assert!(matches!(err, ModError::Load(_)), "{err:?}");
    let err = Sandbox::load("val.js", "export default 3;", Limits::default())
        .err()
        .unwrap();
    assert_eq!(err, ModError::NoFunction);
}

#[test]
fn a_call_that_runs_too_long_is_stopped() {
    let sandbox = load(
        r#"
        export default (input) => {
          if (input.spin) { try { for (;;) {} } catch (e) { return "caught"; } }
          return "ok";
        }
        "#,
    );
    let started = Instant::now();
    assert_eq!(sandbox.call(r#"{"spin":true}"#), Err(ModError::Timeout));
    // Stopped near the limit, not after a while; and the catch did not swallow it.
    assert!(started.elapsed() < Duration::from_millis(1000));
    // The deadline is per call: the next call starts with its own.
    assert_eq!(sandbox.call(r#"{"spin":false}"#).unwrap(), r#""ok""#);
}

#[test]
fn loading_that_runs_too_long_is_stopped() {
    let err = Sandbox::load(
        "spin.js",
        "for (;;) {} export default () => 1;",
        Limits::default(),
    )
    .err()
    .unwrap();
    assert_eq!(err, ModError::Timeout);
}

#[test]
fn memory_is_limited() {
    let limits = Limits {
        memory: 4 * 1024 * 1024,
        time: Duration::from_secs(5),
        ..Limits::default()
    };
    let sandbox = Sandbox::load(
        "hog.js",
        r#"
        const keep = [];
        export default () => { for (;;) keep.push("x".repeat(1024) + keep.length); }
        "#,
        limits,
    )
    .unwrap();
    assert_eq!(sandbox.call("{}"), Err(ModError::OutOfMemory));
    assert!(sandbox.memory_used() <= 4 * 1024 * 1024 + 64 * 1024);
}

#[test]
fn deep_recursion_is_limited() {
    let sandbox = load("const f = (n) => f(n + 1) + 1; export default () => f(0);");
    assert_eq!(sandbox.call("{}"), Err(ModError::OutOfMemory));
}

#[test]
fn output_must_be_small_data() {
    let sandbox = load(r#"export default (i) => i.big ? "x".repeat(20000) : () => 1;"#);
    assert!(matches!(
        sandbox.call(r#"{"big":true}"#),
        Err(ModError::BadOutput(_))
    ));
    assert!(matches!(sandbox.call("{}"), Err(ModError::BadOutput(_))));
}

#[test]
fn bad_input_is_named() {
    let sandbox = load("export default () => 1;");
    assert!(matches!(sandbox.call("{"), Err(ModError::BadInput(_))));
}

#[test]
fn mods_do_not_share_globals() {
    let a = load("globalThis.shared = 'a'; export default () => typeof shared;");
    let b = load("export default () => typeof shared;");
    assert_eq!(a.call("{}").unwrap(), r#""string""#);
    assert_eq!(b.call("{}").unwrap(), r#""undefined""#);
}
