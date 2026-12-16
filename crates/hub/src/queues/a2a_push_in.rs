//! The A2A push Queue consumer (M2-006, wasm32 only): reads each queued push from an outside
//! agent into its task (`a2a::push_in::apply`) through the Thread DO's exact-once append.
//!
//! A push that waits on the ask (the agent's first answer not read yet), or that lost a race to
//! another push of its config, is retried; a push about another task, or to a closed config, is
//! dropped. A failed append retries too, and the reader is saved only after the append, so a
//! retried push adds nothing twice (the append is exact-once by event key).

use worker::{Env, MessageBatch, MessageExt, Result};

use crate::a2a::ingest::ThreadSink;
use crate::a2a::push_in::{self, Outcome, Queued};
use crate::db::d1::D1;

/// One batch of `sm-hub-a2a-push-in`.
pub async fn consume(batch: MessageBatch<serde_json::Value>, env: &Env) -> Result<()> {
    let messages = batch.messages()?;
    let database = env.d1("DB")?;
    let db = D1::new(&database);
    let (mut applied, mut dropped, mut retried) = (0, 0, 0);
    for message in &messages {
        let Ok(queued) = serde_json::from_value::<Queued>(message.body().clone()) else {
            worker::console_log!("a2a push: dropping a malformed message");
            dropped += 1;
            message.ack();
            continue;
        };
        let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        let outcome = match push_in::load(&db, &queued.config_id).await {
            Ok(Some(config)) => {
                let mut sink = ThreadSink {
                    env,
                    thread_id: &config.thread_id,
                    task_id: &config.task_id,
                };
                push_in::apply(&db, &config, &mut sink, &queued.item, now).await
            }
            Ok(None) => Ok(Outcome::Dropped("no config")),
            Err(error) => Err(error),
        };
        match outcome {
            Ok(Outcome::Applied { .. }) => {
                applied += 1;
                message.ack();
            }
            Ok(Outcome::Dropped(why)) => {
                worker::console_log!("a2a push {}: dropped ({why})", queued.config_id);
                dropped += 1;
                message.ack();
            }
            Ok(Outcome::Retry(why)) => {
                worker::console_log!("a2a push {}: retrying ({why})", queued.config_id);
                retried += 1;
                message.retry();
            }
            Err(error) => {
                worker::console_log!("a2a push {}: {}", queued.config_id, error.message);
                retried += 1;
                message.retry();
            }
        }
    }
    worker::console_log!(
        "{{\"queue\":\"{}\",\"messages\":{},\"applied\":{applied},\"dropped\":{dropped},\"retried\":{retried}}}",
        batch.queue(),
        messages.len()
    );
    Ok(())
}
