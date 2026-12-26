//! IDEA-006: a talk split into thoughts (client-api.md §5.21), each in the speaker's own words.
//!
//! An agent picks them, by the numbers of the sentences ([`super::speech`]), or a person marks one
//! (IDEA-020); the hub copies the words out of the talk, so a thought always reads as it was said. A
//! stretch of a talk is one thought at most, also one that a person deleted: splitting again adds only
//! what is new. A person can mark a deleted one again.

use serde_json::{Map, Value, json};

use super::moments::{self, Marks};
use super::{Writer, derived, failed, get, speech, talks};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// Most thoughts of one talk, and so in one call.
pub const THOUGHTS_MAX: usize = 500;
/// Most bytes in a thought, about 700 words: more than that is a talk, not a thought.
const THOUGHT_MAX_BYTES: usize = 4 * 1024;

const COLUMNS: &str = "h.id, h.talk_id, t.title AS talk_title, h.words, h.start_byte, h.end_byte, \
     h.user_id, h.agent, u.display_name AS by_name, h.created_at_ms";
const TABLES: &str = "idea_thoughts h \
     JOIN idea_talks t ON t.id = h.talk_id AND t.deleted_at_ms IS NULL \
     JOIN ideas i ON i.id = h.idea_id AND i.deleted_at_ms IS NULL AND i.org_id = ? \
     JOIN users u ON u.id = h.user_id \
     WHERE h.idea_id = ? AND h.deleted_at_ms IS NULL";

/// `said` is `[from_ms, to_ms]` in the talk's recording, or `null`.
fn thought_json(row: &Row, marks: Option<&Marks>) -> Result<Value, DbError> {
    let mut by = json!({ "id": text(row, "user_id")?, "name": text(row, "by_name")? });
    if let Some(agent) = opt_text(row, "agent")? {
        by["agent"] = agent.into();
    }
    let (start, end) = (int(row, "start_byte")?, int(row, "end_byte")?);
    let said = marks.and_then(|marks| marks.of(start, end));
    Ok(json!({
        "id": text(row, "id")?,
        "talk_id": text(row, "talk_id")?,
        "talk_title": text(row, "talk_title")?,
        "words": text(row, "words")?,
        "start": start,
        "end": end,
        "said": said.map(|(from_ms, to_ms)| [from_ms, to_ms]),
        "by": by,
        "created_at_ms": int(row, "created_at_ms")?,
    }))
}

/// `GET /v1/ideas/{id}/thoughts`: `{thoughts}`, the newest talk's first, each talk's in the order
/// they were said.
pub async fn list(db: &impl Db, caller: &Principal, id: &str) -> Result<Value, ApiError> {
    get(db, caller, id).await?;
    let sql = format!(
        "SELECT {COLUMNS} FROM {TABLES} ORDER BY t.seq DESC, h.start_byte LIMIT {}",
        2 * THOUGHTS_MAX
    );
    let rows = db
        .query(&sql, &[caller.org_id.as_str().into(), id.into()])
        .await
        .map_err(failed)?;
    if rows.is_empty() {
        return Ok(json!({ "thoughts": [] }));
    }
    let marks = moments::of_idea(db, id).await?;
    let mut all = Vec::with_capacity(rows.len());
    for row in &rows {
        let marks = marks.get(&text(row, "talk_id").map_err(failed)?);
        all.push(thought_json(row, marks).map_err(failed)?);
    }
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

fn thought_id(talk_id: &str, (start, end): (usize, usize)) -> String {
    derived("idh", &[talk_id, &start.to_string(), &end.to_string()])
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
        let added = self.keep(id, talk_id, words, &picked, Some(agent)).await?;
        Ok((added, picked.len() as u64 - added))
    }

    /// `POST /v1/ideas/{id}/thoughts` (`{talk, from, to}`, sentences of the talk from 1): the caller marks
    /// a thought themselves, and it is the answer. Marking it again answers the same one; `409` where
    /// another thought has some of it.
    pub async fn mark_thought(
        &self,
        id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let talk_id = body
            .get("talk")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::invalid_request("talk is the id of a talk"))?;
        let talk = talks::talk(self.db, self.caller, id, talk_id).await?;
        let words = talk["body"].as_str().unwrap_or_default();
        let picked = stretches(
            words,
            &[json!({ "from": body.get("from"), "to": body.get("to") })],
        )?;
        let (start, end) = picked[0];
        let at = |byte: usize| i64::try_from(byte).unwrap_or(i64::MAX);
        // A deleted one stays, so that no agent brings it back, but it does not stand in a person's way:
        // the new one takes its place, and what it had after that stays deleted.
        let sql = "SELECT end_byte, deleted_by, deleted_at_ms FROM idea_thoughts \
             WHERE talk_id = ? AND start_byte = ? AND end_byte > ? AND deleted_at_ms IS NOT NULL";
        let params = [talk_id.into(), at(start).into(), at(end).into()];
        let longer = self.db.query(sql, &params).await.map_err(failed)?;
        let added = self.keep(id, talk_id, words, &picked, None).await?;
        if let Some(gone) = longer.first().filter(|_| added > 0) {
            let last = int(gone, "end_byte").map_err(failed)?;
            let rest = (end, usize::try_from(last).unwrap_or(end));
            let sql = "INSERT INTO idea_thoughts (id, idea_id, talk_id, start_byte, end_byte, words, \
                 user_id, created_at_ms, deleted_by, deleted_at_ms) \
                 VALUES (?, ?, ?, ?, ?, '', ?, ?, ?, ?) ON CONFLICT DO NOTHING";
            let params = [
                thought_id(talk_id, rest).into(),
                id.into(),
                talk_id.into(),
                at(end).into(),
                last.into(),
                self.caller.user_id.as_str().into(),
                self.now_ms.into(),
                text(gone, "deleted_by").map_err(failed)?.into(),
                int(gone, "deleted_at_ms").map_err(failed)?.into(),
            ];
            self.db.execute(sql, &params).await.map_err(failed)?;
        }
        let sql = format!("SELECT {COLUMNS} FROM {TABLES} AND h.id = ?");
        let params = [
            self.caller.org_id.as_str().into(),
            id.into(),
            thought_id(talk_id, (start, end)).into(),
        ];
        let rows = self.db.query(&sql, &params).await.map_err(failed)?;
        let Some(row) = rows.first() else {
            return Err(ApiError::new(
                409,
                "thought_there",
                "some of this is in a thought already",
            ));
        };
        let marks = moments::of_talk(self.db, talk_id).await?;
        thought_json(row, Some(&marks)).map_err(failed)
    }

    /// Keeps `picked` stretches of a talk whose words are `words`, those that no thought has a part of,
    /// and answers how many. For an agent, a deleted thought counts too.
    async fn keep(
        &self,
        id: &str,
        talk_id: &str,
        words: &str,
        picked: &[(usize, usize)],
        agent: Option<&str>,
    ) -> Result<u64, ApiError> {
        let rows: Vec<Value> = picked
            .iter()
            .map(|&(start, end)| {
                let id = thought_id(talk_id, (start, end));
                json!({ "id": id, "start": start, "end": end, "words": &words[start..end] })
            })
            .collect();
        // One statement, so two splits at once keep each stretch once. Only a deleted one can be where a
        // person's begins, and that one is replaced.
        let how = agent.map_or("INSERT OR REPLACE", |_| "INSERT");
        let added = self
            .db
            .execute(
                &format!(
                    "{how} INTO idea_thoughts (id, idea_id, talk_id, start_byte, end_byte, words, \
                 user_id, agent, created_at_ms) \
                 SELECT json_extract(n.value, '$.id'), ?1, ?2, json_extract(n.value, '$.start'), \
                 json_extract(n.value, '$.end'), json_extract(n.value, '$.words'), ?3, ?4, ?5 \
                 FROM json_each(?6) n WHERE NOT EXISTS (SELECT 1 FROM idea_thoughts o \
                 WHERE o.talk_id = ?2 AND o.start_byte < json_extract(n.value, '$.end') \
                 AND o.end_byte > json_extract(n.value, '$.start') \
                 AND (?4 IS NOT NULL OR o.deleted_at_ms IS NULL)) \
                 AND EXISTS (SELECT 1 FROM idea_talks WHERE id = ?2 AND deleted_at_ms IS NULL) \
                 ORDER BY n.key"
                ),
                &[
                    id.into(),
                    talk_id.into(),
                    self.caller.user_id.as_str().into(),
                    agent.map_or(Param::Null, Param::from),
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
        Ok(added)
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
