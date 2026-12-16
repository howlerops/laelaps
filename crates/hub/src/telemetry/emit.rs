//! Writes a [`Point`] to the `METRICS` Analytics Engine dataset (wasm32 only).

use worker::{AnalyticsEngineDataPointBuilder, Env};

use super::{METRICS_BINDING, Point};

/// Writes `point`; a missing binding or a failed write is ignored (logged once per call), so a
/// metric never fails the request it describes.
pub fn emit(env: &Env, point: &Point) {
    let Ok(dataset) = env.analytics_engine(METRICS_BINDING) else {
        return;
    };
    let written = AnalyticsEngineDataPointBuilder::new()
        .indexes([point.event])
        .blobs(point.all_blobs())
        .doubles(point.doubles.iter().copied())
        .write_to(&dataset);
    if let Err(error) = written {
        worker::console_log!("metrics: {} not written: {error}", point.event);
    }
}
