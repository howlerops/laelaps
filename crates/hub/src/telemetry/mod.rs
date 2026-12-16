//! Metrics for the hub (M2-013, M2-015a): Workers Analytics Engine data points, written to the
//! `METRICS` dataset (wrangler.toml `[[analytics_engine_datasets]]`). The structured JSON logs
//! are `router::access_log` and `router::queue_log`; this module adds the counters that
//! docs/ops/alerts.md alerts on.
//!
//! A [`Point`] is plain data, so the shapes are tested natively. On wasm32, [`emit`] writes one
//! when the binding exists and does nothing when it does not (a local run without it, a test),
//! because a metric must never fail the request it describes.
//!
//! Every point has the event name as blob 1 and as its index (the sampling key), so a query
//! groups by `blob1`. No point carries a user, token, path id or body: routes are reduced to
//! their template by [`route_class`].
//!
//! | Event (blob1)     | blobs 2..                    | doubles                         |
//! | ----------------- | ---------------------------- | ------------------------------- |
//! | `request`         | method, route class, status class | duration ms, status        |
//! | `auth_failure`    | route class, status          | 1                               |
//! | `rate_limited`    | limiter (`api`, `subscribe`) | 1                               |
//! | `push`            | (none)                       | delivered, failed, removed, retried |
//! | `subscribers`     | (none)                       | open subscriptions on one thread |

#[cfg(target_arch = "wasm32")]
mod emit;
#[cfg(target_arch = "wasm32")]
pub use emit::emit;

#[cfg(test)]
mod tests;

/// The Analytics Engine binding name.
pub const METRICS_BINDING: &str = "METRICS";

/// One data point.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    /// The event name; blob 1 and the index.
    pub event: &'static str,
    /// Blobs after the event name.
    pub blobs: Vec<String>,
    pub doubles: Vec<f64>,
}

impl Point {
    /// Every blob, the event name first.
    pub fn all_blobs(&self) -> Vec<String> {
        let mut blobs = Vec::with_capacity(self.blobs.len() + 1);
        blobs.push(self.event.to_owned());
        blobs.extend(self.blobs.iter().cloned());
        blobs
    }
}

/// A finished request: latency and status, by route template.
pub fn request(method: &str, path: &str, status: u16, duration_ms: u64) -> Point {
    Point {
        event: "request",
        blobs: vec![
            method.to_owned(),
            route_class(path),
            format!("{}xx", status / 100),
        ],
        doubles: vec![duration_ms as f64, f64::from(status)],
    }
}

/// A request answered 401 or 403; `None` for any other status.
pub fn auth_failure(path: &str, status: u16) -> Option<Point> {
    matches!(status, 401 | 403).then(|| Point {
        event: "auth_failure",
        blobs: vec![route_class(path), status.to_string()],
        doubles: vec![1.0],
    })
}

/// A request refused with 429 by `limiter`.
pub fn rate_limited(limiter: &str) -> Point {
    Point {
        event: "rate_limited",
        blobs: vec![limiter.to_owned()],
        doubles: vec![1.0],
    }
}

/// One consumed NOTIFY batch: how its pushes went.
pub fn push(delivered: usize, failed: usize, removed: usize, retried: usize) -> Point {
    Point {
        event: "push",
        blobs: Vec::new(),
        doubles: vec![
            delivered as f64,
            failed as f64,
            removed as f64,
            retried as f64,
        ],
    }
}

/// The open subscriptions of one thread, after one opened.
pub fn subscribers(open: usize) -> Point {
    Point {
        event: "subscribers",
        blobs: Vec::new(),
        doubles: vec![open as f64],
    }
}

/// The route template of a path: the query is dropped and every segment that is an id (a known
/// id prefix, digits, or longer than 24 characters) becomes `:id`, so a metric never names a
/// thread, machine, user or token. `/v1/threads/th_ab12/pending/tk_9` is
/// `/v1/threads/:id/pending/:id`.
pub fn route_class(path: &str) -> String {
    let path = path.split('?').next().unwrap_or_default();
    let segments: Vec<String> = path
        .trim_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            if is_id_segment(segment) {
                ":id".to_owned()
            } else {
                segment.to_owned()
            }
        })
        .collect();
    format!("/{}", segments.join("/"))
}

/// The id prefixes the hub issues (`th_`, `mch_`, `usr_`, ...).
const ID_PREFIXES: [&str; 14] = [
    "th_", "tk_", "mch_", "usr_", "org_", "att_", "inv_", "dev_", "int_", "msg_", "run_", "pst_",
    "ses_", "req_",
];

fn is_id_segment(segment: &str) -> bool {
    segment.len() > 24
        || segment.chars().all(|c| c.is_ascii_digit())
        || ID_PREFIXES.iter().any(|prefix| segment.starts_with(prefix))
}
