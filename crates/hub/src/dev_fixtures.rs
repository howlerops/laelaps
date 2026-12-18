//! Test-only fixture routes for the browser tests (WEB-001) and live hub tests (wasm32 only).
//!
//! | Route                                                  | Effect                                |
//! | ------------------------------------------------------ | ------------------------------------- |
//! | `POST /v1/dev/fixtures/machines/{machine_id}/presence` | `{state}`: set a machine's presence in D1 |
//! | `POST /v1/dev/fixtures/threads`                        | `{machine_id, title, status?, thread_id?, init?}`: upsert a thread index row; `init: true` also hosts it in the caller's org and runs the Thread DO init hook (WEB-002) |
//! | `DELETE /v1/dev/fixtures/threads/{thread_id}/index`    | drop the caller's org's index row for a thread, so a live test can watch the cron reconcile write it again (M2-010f) |
//!
//! All answer `404 not_found` unless the Worker var `DEV_FIXTURES` is `1`, and otherwise need an
//! admin session of the org they change (the org comes from the session, never from the body).
//! They do what a runner's tunnel and a Thread DO do for real; the page only ever reads D1.

use crate::threads::ApiError;

#[cfg(target_arch = "wasm32")]
pub mod routes;

/// `404` unless the `DEV_FIXTURES` var is on: with it off these routes do not exist.
pub fn gate(enabled: bool) -> Result<(), ApiError> {
    if enabled {
        Ok(())
    } else {
        Err(ApiError::not_found("no such route"))
    }
}

/// Epoch milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ` (UTC), the format of every other timestamp.
pub fn iso(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rest = ms.rem_euclid(86_400_000);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

/// The stored presence for a requested one.
pub fn presence_state(name: &str) -> Option<&'static str> {
    match name {
        "online" => Some("online"),
        "asleep" => Some("asleep"),
        "offline" => Some("offline"),
        _ => None,
    }
}

/// The stored task status for a client status name (client-api.md §5.2).
pub fn stored_status(name: &str) -> Option<&'static str> {
    match name {
        "idle" => Some("open"),
        "running" => Some("running"),
        "needs_you" => Some("waiting"),
        "done" => Some("done"),
        "failed" => Some("failed"),
        "cancelled" => Some("cancelled"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::dev_fixtures_enabled;

    #[test]
    fn the_routes_do_not_exist_without_dev_fixtures() {
        let off = gate(false).expect_err("off");
        assert_eq!(off.status, 404);
        assert_eq!(off.code, "not_found");
        assert!(gate(true).is_ok());
        // The var is exactly "1": anything else is off.
        assert!(!dev_fixtures_enabled(None));
        assert!(!dev_fixtures_enabled(Some("true")));
        assert!(dev_fixtures_enabled(Some("1")));
    }

    #[test]
    fn iso_formats_epoch_milliseconds() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_709_210_096_789), "2024-02-29T12:34:56.789Z");
    }

    #[test]
    fn presence_and_status_names_map_to_stored_values() {
        assert_eq!(presence_state("asleep"), Some("asleep"));
        assert_eq!(presence_state("away"), None);
        assert_eq!(stored_status("needs_you"), Some("waiting"));
        assert_eq!(stored_status("idle"), Some("open"));
        assert_eq!(stored_status("failed"), Some("failed"));
        assert_eq!(stored_status("cancelled"), Some("cancelled"));
        assert_eq!(stored_status("weird"), None);
    }
}
