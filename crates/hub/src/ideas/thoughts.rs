//! IDEA-006: a talk split into thoughts (client-api.md §5.21), each in the speaker's own words.
//!
//! An agent picks them, by the numbers of the sentences ([`super::speech`]); the hub copies the
//! words out of the talk, so a thought always reads as it was said. A stretch of a talk is one
//! thought at most, also one that a person deleted: splitting again adds only what is new.

use serde_json::{Map, Value, json};

use super::{Writer, derived, failed, get, speech, talks};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// Most thoughts of one talk, and so in one call.
pub const THOUGHTS_MAX: usize = 500;
/// Most bytes in a thought, about 700 words: more than that is a talk, not a thought.
const THOUGHT_MAX_BYTES: usize = 4 * 1024;

const TABLES: &str = "idea_thoughts h \
     JOIN idea_talks t ON t.id = h.talk_id AND t.deleted_at_ms IS NULL \
     JOIN ideas i ON i.id = h.idea_id AND i.deleted_at_ms IS NULL AND i.org_id = ? \
     JOIN users u ON u.id = h.user_id \
     WHERE h.idea_id = ? AND h.deleted_at_ms IS NULL";

fn thought_json(row: &Row) -> Result<Value, DbError> {
    let mut by = json!({ "id": text(row, "user_id")?, "name": text(row, "by_name")? });
    if let Some(agent) = opt_text(row, "agent")? {
        by["agent"] = agent.into();
    }
    Ok(json!({
        "id": text(row, "id")?,
        "talk_id": text(row, "talk_id")?,
        "talk_title": text(row, "talk_title")?,
        "words": text(row, "words")?,
        "by": by,
        "created_at_ms": int(row, "created_at_ms")?,
    }))
}

/// `GET /v1/ideas/{id}/thoughts`: `{thoughts}`, the newest talk's first, each talk's in the order
/// they were said.
pub async fn list(db: &impl Db, caller: &Principal, id: &str) -> Result<Value, ApiError> {
    get(db, caller, id).await?;
    let sql = format!(
        "SELECT h.id, h.talk_id, t.title AS talk_title, h.words, h.user_id, h.agent, \
         u.display_name AS by_name, h.created_at_ms FROM {TABLES} \
         ORDER BY t.seq DESC, h.start_byte LIMIT {}",
        2 * THOUGHTS_MAX
    );
    let rows = db
        .query(&sql, &[caller.org_id.as_str().into(), id.into()])
        .await
        .map_err(failed)?;
    let all: Vec<Value> = rows
        .iter()
        .map(thought_json)
        .collect::<Result<_, _>>()
        .map_err(failed)?;
    Ok(json!({ "thoughts": all }))
}

/// The stretches of a talk that are thoughts already, or were, as sentence numbers ("3-5, 9").
pub async fn taken(db: &impl Db, talk_id: &str, words: &str) -> Result<String, ApiError> {
    let sql =
        "SELECT start_byte, end_byte FROM idea_thoughts WHERE talk_id = ? ORDER BY start_byte";
    let rows = db.query(sql, &[talk_id.into()]).await.map_err(failed)?;
    let all = speech::sentences(words);
    let at = |byte: i64| usize::try_from(byte).unwrap_or_default();
    let mut out = Vec::new();
    for row in &rows {
        let start = at(int(row, "start_byte").map_err(failed)?);
        let end = at(int(row, "end_byte").map_err(failed)?);
        let from = all.partition_point(|s| s.end <= start) + 1;
        let to = all.partition_point(|s| s.start < end);
        out.push(if from >= to {
            from.to_string()
        } else {
            format!("{from}-{to}")
        });
    }
    Ok(out.join(", "))
}

/// The byte ranges of `picked` (`[{from, to}]`, sentence numbers), in order and apart.
fn stretches(words: &str, picked: &[Value]) -> Result<Vec<(usize, usize)>, ApiError> {
    let all = speech::sentences(words);
    let mut out = Vec::with_capacity(picked.len());
    for one in picked {
        let number = |name: &str| {
            one.get(name)
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=all.len()).contains(n))
        };
        let (Some(from), Some(to)) = (number("from"), number("to")) else {
            return Err(ApiError::invalid_request(format!(
                "{one}: from and to are sentences of the talk, 1 to {}",
                all.len()
            )));
        };
        if from > to {
            return Err(ApiError::invalid_request(format!(
                "{one}: from comes before to"
            )));
        }
        let (start, end) = (all[from - 1].start, all[to - 1].end);
        if end - start > THOUGHT_MAX_BYTES {
            return Err(ApiError::invalid_request(format!(
                "{one}: that is too long for one thought; split it where the subject changes"
            )));
        }
        out.push((start, end));
    }
    out.sort_unstable();
    out.dedup();
    if out.windows(2).any(|pair| pair[1].0 < pair[0].1) {
        return Err(ApiError::invalid_request(
            "two of these thoughts share a sentence; each sentence is in one thought at most",
        ));
    }
    Ok(out)
}

impl<D: Db> Writer<'_, D> {
    /// Keeps the thoughts `agent` picked from a talk, as `{thoughts: [{from, to}]}`: all of them or,
    /// when one makes no sense, none. Answers how many are new and how many overlapped one that is
    /// there, or was.
    pub async fn add_thoughts(
        &self,
        id: &str,
        agent: &str,
        body: &Map<String, Value>,
    ) -> Result<(u64, u64), ApiError> {
        self.caller.require(Role::Member)?;
        let talk_id = body
            .get("talk")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::invalid_request("talk is the id of a talk from idea_read"))?;
        let picked = body
            .get("thoughts")
            .and_then(Value::as_array)
            .filter(|picked| (1..=THOUGHTS_MAX).contains(&picked.len()))
            .ok_or_else(|| {
                ApiError::invalid_request(format!(
                    "thoughts is a list of 1 to {THOUGHTS_MAX} {{from, to}}"
                ))
            })?;
        let talk = talks::talk(self.db, self.caller, id, talk_id).await?;
        let words = talk["body"].as_str().unwrap_or_default();
        let picked = stretches(words, picked)?;
        let rows: Vec<Value> = picked
            .iter()
            .map(|&(start, end)| {
                let id = derived("idh", &[talk_id, &start.to_string(), &end.to_string()]);
                json!({ "id": id, "start": start, "end": end, "words": &words[start..end] })
            })
            .collect();
        // One statement, so two splits at once keep each stretch once.
        let added = self
            .db
            .execute(
                "INSERT INTO idea_thoughts (id, idea_id, talk_id, start_byte, end_byte, words, \
                 user_id, agent, created_at_ms) \
                 SELECT json_extract(n.value, '$.id'), ?1, ?2, json_extract(n.value, '$.start'), \
                 json_extract(n.value, '$.end'), json_extract(n.value, '$.words'), ?3, ?4, ?5 \
                 FROM json_each(?6) n WHERE NOT EXISTS (SELECT 1 FROM idea_thoughts o \
                 WHERE o.talk_id = ?2 AND o.start_byte < json_extract(n.value, '$.end') \
                 AND o.end_byte > json_extract(n.value, '$.start')) \
                 AND EXISTS (SELECT 1 FROM idea_talks WHERE id = ?2 AND deleted_at_ms IS NULL) \
                 ORDER BY n.key",
                &[
                    id.into(),
                    talk_id.into(),
                    self.caller.user_id.as_str().into(),
                    agent.into(),
                    self.now_ms.into(),
                    Param::Text(Value::Array(rows).to_string()),
                ],
            )
            .await
            .map_err(failed)?;
        if added > 0 {
            let detail = json!({ "talk_id": talk_id, "added": added, "agent": agent });
            self.audit("idea.thoughts_add", id, detail).await?;
        }
        Ok((added, picked.len() as u64 - added))
    }

    /// `DELETE /v1/ideas/{id}/thoughts/{thought_id}`: deletes one thought. The talk still has its
    /// words; the thought does not come back when the talk is split again.
    pub async fn delete_thought(&self, id: &str, thought_id: &str) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let wiped = self
            .db
            .execute(
                "UPDATE idea_thoughts SET words = '', deleted_by = ?3, deleted_at_ms = ?4 \
                 WHERE id = ?1 AND idea_id = ?2 AND deleted_at_ms IS NULL",
                &[
                    thought_id.into(),
                    id.into(),
                    self.caller.user_id.as_str().into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        if wiped > 0 {
            let detail = json!({ "thought_id": thought_id });
            self.audit("idea.thought_delete", id, detail).await?;
        }
        Ok(json!({ "id": thought_id, "deleted": true }))
    }

    /// `DELETE /v1/ideas/{id}/talks/{talk_id}/thoughts`: takes all the thoughts of a talk away, the
    /// deleted ones too, so that it can be split afresh.
    pub async fn clear_thoughts(&self, id: &str, talk_id: &str) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        // `404` for a talk of another idea or org.
        talks::talk(self.db, self.caller, id, talk_id).await?;
        let cleared = self
            .db
            .execute(
                "DELETE FROM idea_thoughts WHERE talk_id = ? AND idea_id = ?",
                &[talk_id.into(), id.into()],
            )
            .await
            .map_err(failed)?;
        if cleared > 0 {
            let detail = json!({ "talk_id": talk_id });
            self.audit("idea.thoughts_clear", id, detail).await?;
        }
        Ok(json!({ "talk_id": talk_id, "deleted": true }))
    }
}
