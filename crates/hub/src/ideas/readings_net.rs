//! The network of `readings` (wasm32 only): the reader's address and key from the Worker's vars, the
//! post of a job, and the clock.

use std::pin::pin;
use std::time::Duration;

use futures_util::future::{Either, select};
use worker::{
    AbortController, Delay, Env, Fetch, Headers, Method, Request, RequestInit, RequestRedirect,
};

use super::readings::{
    Desk, HUB_VAR, KEY_VAR, Outgoing, Post, SIGNATURE_HEADER, TIME_HEADER, URL_VAR, send_due,
};
use super::uploads::tend;
use crate::attachments::routes::bucket;
use crate::db::d1::D1;

/// The reader's computer may have to wake up first. After this the clock tries again.
const PATIENCE: Duration = Duration::from_secs(20);

/// The reader this Worker is set up with, if any.
pub fn desk(env: &Env) -> Option<Desk> {
    let var = |name: &str| env.var(name).ok().map(|var| var.to_string());
    let key = env.secret(KEY_VAR).ok().map(|key| key.to_string());
    Desk::new(var(URL_VAR), key, var(HUB_VAR))
}

/// The Worker's fetch.
pub struct Reader;

impl Post for Reader {
    async fn post(&self, job: Outgoing) -> Result<(u16, String), String> {
        let controller = AbortController::default();
        let signal = controller.signal();
        let work = async {
            let headers = Headers::new();
            headers.set("content-type", "application/json")?;
            headers.set(TIME_HEADER, &job.time)?;
            headers.set(SIGNATURE_HEADER, &job.signature)?;
            let mut init = RequestInit::new();
            init.with_method(Method::Post)
                .with_headers(headers)
                .with_redirect(RequestRedirect::Manual)
                .with_body(Some(job.body.into()));
            let request = Request::new_with_init(&job.url, &init)?;
            let mut answer = Fetch::Request(request).send_with_signal(&signal).await?;
            Ok((answer.status_code(), answer.text().await?))
        };
        match select(pin!(work), pin!(Delay::from(PATIENCE))).await {
            Either::Left((answer, _)) => answer.map_err(|error: worker::Error| error.to_string()),
            Either::Right(_) => {
                controller.abort();
                Err("it took too long".to_owned())
            }
        }
    }
}

/// The A2A Worker's cron: files that stopped arriving, and the recordings that are due.
pub async fn clock(env: &Env) {
    let Ok(database) = env.d1("DB") else {
        worker::console_log!("talks: no D1 binding DB");
        return;
    };
    let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    let tended = async { tend(&D1::new(&database), &bucket(env)?, now_ms).await }.await;
    if let Err(error) = tended {
        worker::console_log!("ideas: ending uploads failed: {}", error.message);
    }
    let Some(desk) = desk(env) else { return };
    if let Err(error) = send_due(&D1::new(&database), &desk, &Reader, now_ms).await {
        worker::console_log!("talks: the clock failed: {}", error.message);
    }
}
