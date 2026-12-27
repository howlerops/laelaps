//! IDEA-020: when something in a talk was said (client-api.md §5.21), so that a person can hear it.
//!
//! Only a talk that came of a recording knows it: its reading keeps, per stretch the reader heard as
//! one, when that stretch begins and ends in the recording and where its words stand in the talk
//! (`idea_readings.marks`). A stretch is a few seconds long. Within one, speech is taken to be even.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::{failed, speech, talks};
use crate::auth::Principal;
use crate::db::{Db, opt_text, text};
use crate::threads::ApiError;

/// `[start_ms, end_ms, start_byte, end_byte]` of the stretches of a talk, in order.
#[derive(Default)]
pub struct Marks(Vec<[i64; 4]>);

impl Marks {
    /// From what the reading keeps. What makes no sense is left out: the talk then has no sound there.
    fn read(kept: &str) -> Self {
        Self(serde_json::from_str(kept).unwrap_or_default())
    }

    /// When `byte` of the talk was said. `end` asks where the words before it stop, not where the ones
    /// after it begin: with a pause between the two, that is not the same moment.
    fn when(&self, byte: i64, end: bool) -> Option<i64> {
        let next = self
            .0
            .partition_point(|mark| mark[2] < byte || (!end && mark[2] == byte));
        let [from_ms, to_ms, from, to] = *self.0.get(next.checked_sub(1)?)?;
        let (within, bytes) = ((byte - from).clamp(0, to - from), (to - from).max(1));
        Some(from_ms + (to_ms - from_ms) * within / bytes)
    }

    /// When the words from `start` to `end` were said, as `[from_ms, to_ms]`.
    pub fn of(&self, start: i64, end: i64) -> Option<(i64, i64)> {
        Some((self.when(start, false)?, self.when(end, true)?))
    }
}

/// The marks of the talks of an idea that came of a recording and have thoughts, by the talk's id.
pub async fn of_idea(db: &impl Db, id: &str) -> Result<HashMap<String, Marks>, ApiError> {
    let sql = "SELECT r.talk_id, r.marks FROM idea_readings r WHERE r.idea_id = ? AND EXISTS \
         (SELECT 1 FROM idea_thoughts h WHERE h.talk_id = r.talk_id AND h.deleted_at_ms IS NULL)";
    by_talk(db.query(sql, &[id.into()]).await.map_err(failed)?)
}

fn by_talk(rows: Vec<crate::db::Row>) -> Result<HashMap<String, Marks>, ApiError> {
    rows.iter()
        .map(|row| {
            let marks = opt_text(row, "marks").map_err(failed)?;
            let marks = marks.as_deref().map(Marks::read).unwrap_or_default();
            Ok((text(row, "talk_id").map_err(failed)?, marks))
        })
        .collect()
}

/// The marks of one talk; none if nobody recorded it.
pub async fn of_talk(db: &impl Db, talk_id: &str) -> Result<Marks, ApiError> {
    let sql = "SELECT talk_id, marks FROM idea_readings WHERE talk_id = ?";
    let found = by_talk(db.query(sql, &[talk_id.into()]).await.map_err(failed)?)?;
    Ok(found.into_values().next().unwrap_or_default())
}

/// `GET /v1/ideas/{id}/talks/{talk_id}`: a talk with its words, and its `sentences` as `[start, end,
/// from_ms, to_ms]`: the bytes of its text (UTF-8), and when they were said, or `null` twice.
pub async fn talk(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    talk_id: &str,
) -> Result<Value, ApiError> {
    let mut talk = talks::talk(db, caller, id, talk_id).await?;
    let marks = of_talk(db, talk_id).await?;
    let at = |byte: usize| i64::try_from(byte).unwrap_or(i64::MAX);
    let sentences: Vec<Value> = speech::sentences(talk["body"].as_str().unwrap_or_default())
        .into_iter()
        .map(|range| {
            let said = marks.of(at(range.start), at(range.end));
            json!([
                range.start,
                range.end,
                said.map(|(from_ms, _)| from_ms),
                said.map(|(_, to_ms)| to_ms)
            ])
        })
        .collect();
    talk["sentences"] = sentences.into();
    Ok(talk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_is_found_within_its_stretch() {
        // "One two. Three." for four seconds, a pause of three, and "Four."
        let marks = Marks::read("[[1000,5000,0,15],[8000,9000,17,22]]");
        assert_eq!(marks.of(0, 8), Some((1000, 1000 + 4000 * 8 / 15)));
        assert_eq!(marks.of(9, 15), Some((3400, 5000)));
        assert_eq!(marks.of(17, 22), Some((8000, 9000)));
        // A sentence over a pause goes from the one stretch into the other.
        assert_eq!(marks.of(9, 22), Some((3400, 9000)));
        // The space between two stretches belongs to the first.
        assert_eq!(marks.of(16, 17), Some((5000, 5000)));
    }

    #[test]
    fn without_marks_nothing_can_be_heard() {
        assert_eq!(Marks::default().of(0, 5), None);
        // An earlier form, and rubbish.
        assert_eq!(Marks::read("[[0,0],[2100,14]]").of(0, 5), None);
        assert_eq!(Marks::read("no").of(0, 5), None);
        assert_eq!(Marks::read("[[1000,5000,4,4]]").of(0, 2), None);
        assert_eq!(
            Marks::read("[[1000,5000,4,4]]").of(4, 9),
            Some((1000, 1000))
        );
    }
}
