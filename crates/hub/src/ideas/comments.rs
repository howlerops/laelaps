//! IDEA-046: comments on the page of an idea, and changes that somebody suggests (client-api.md §5.21).
//!
//! - A comment is on words of the page, or on all of it. The words are kept as they were and found again
//!   by what became of it since (`shared_text::follow`), so the page can go on changing under it.
//! - A suggested change is a comment that says what its words would become. It waits until somebody accepts
//!   or declines it. Accepting writes the next version of the page, by whoever accepted it, in the one
//!   statement that also marks it: two people who press at once change the page once.
//! - Everybody who may write may do all of it, with anybody's: there is no owner of a comment.
//! - No agent starts on a comment by itself: a person sends it to their own ([`super::ask`]).
//!   What it leaves itself is marked as its work for that person.
//! - What somebody wrote is never changed, only deleted.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use shared_text::{AROUND, Place, around, follow, last, place};

use super::agent::{named, quoted, str_of};
use super::{By, Writer, derived, failed, get, no_key, words};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::{ApiError, valid_idempotency_key};

/// Most bytes in a comment, and in the words of the page that one is about or that it suggests.
const WORDS_MAX_BYTES: usize = 16 * 1024;
const QUOTE_MAX_BYTES: usize = 64 * 1024;
/// Most comments and suggested changes that are open on one idea, and most answers to one.
const OPEN_MAX: i64 = 500;
/// Most that the agents of one person leave open on a page, answers aside.
const AGENT_OPEN_MAX: i64 = 40;
/// Most comments in one answer of the list, what is open first and then the newest.
const LISTED_MAX: usize = 1000;
/// Most comments that go to an agent with one question.
pub const SENT_MAX: usize = 50;
/// Most versions looked through for the words of a change that the page didn't say when it was suggested.
const NEAR: usize = 8;
/// How often a page is read again when somebody saves it at the same moment.
const TRIES: usize = 4;
/// Most characters of the page's words in a line for the agent: it has the page.
const LINE_QUOTE: usize = 300;
/// Most characters of what somebody said there.
const LINE_WORDS: usize = 4000;
/// Most bytes of comments in what an agent is given at once.
const LINES_BYTES: usize = 16 * 1024;

const COLUMNS: &str = "c.seq, c.id, c.on_id, c.quote, c.before_quote, c.after_quote, c.words, c.change, \
     c.created_at_ms, c.state, c.user_id, u.display_name AS user_name, c.agent AS user_agent, \
     c.state_by, s.display_name AS state_by_name, c.state_at_ms, \
     c.asked_by, a.display_name AS asked_by_name, c.asked_at_ms \
     FROM idea_comments c JOIN users u ON u.id = c.user_id \
     LEFT JOIN users s ON s.id = c.state_by LEFT JOIN users a ON a.id = c.asked_by \
     WHERE c.deleted_at_ms IS NULL";

/// `{id, name, agent?}` from the columns `{of}_by_name` and `{of}_agent`.
pub(super) fn person(row: &Row, of: &str, id: Option<String>) -> Result<Value, DbError> {
    let name = opt_text(row, &format!("{of}_by_name"))?;
    let mut by = json!({ "id": id, "name": name });
    if let Some(agent) = opt_text(row, &format!("{of}_agent"))? {
        by["agent"] = agent.into();
    }
    Ok(by)
}

fn comment_json(row: &Row) -> Result<Value, DbError> {
    let mut by = json!({ "id": text(row, "user_id")?, "name": text(row, "user_name")? });
    if let Some(agent) = opt_text(row, "user_agent")? {
        by["agent"] = agent.into();
    }
    let done = |by: &str, at: &str| -> Result<Value, DbError> {
        Ok(match opt_text(row, by)? {
            Some(id) => json!({
                "by": { "id": id, "name": opt_text(row, &format!("{by}_name"))? },
                "at_ms": int(row, at)?,
            }),
            None => Value::Null,
        })
    };
    Ok(json!({
        "id": text(row, "id")?,
        "on": opt_text(row, "on_id")?,
        "quote": text(row, "quote")?,
        "before": text(row, "before_quote")?,
        "after": text(row, "after_quote")?,
        "words": text(row, "words")?,
        "change": opt_text(row, "change")?,
        "state": text(row, "state")?,
        "settled": done("state_by", "state_at_ms")?,
        "asked": done("asked_by", "asked_at_ms")?,
        "by": by,
        "created_at_ms": int(row, "created_at_ms")?,
    }))
}

/// `GET /v1/ideas/{id}/comments`: `{comments}`, the oldest first, answers too.
pub async fn list(db: &impl Db, caller: &Principal, id: &str) -> Result<Value, ApiError> {
    // `404` for an idea of another org.
    get(db, caller, id).await?;
    let sql = format!(
        "SELECT {COLUMNS} AND c.idea_id = ? ORDER BY c.state = 'open' AND (c.on_id IS NULL OR c.change IS NOT NULL) DESC, c.seq DESC LIMIT {LISTED_MAX}"
    );
    let mut rows = db.query(&sql, &[id.into()]).await.map_err(failed)?;
    rows.sort_by_key(|row| int(row, "seq").unwrap_or_default());
    let all: Vec<Value> = rows
        .iter()
        .map(comment_json)
        .collect::<Result<_, _>>()
        .map_err(failed)?;
    Ok(json!({ "comments": all }))
}

fn no_such_comment() -> ApiError {
    ApiError::not_found("no such comment on this idea; somebody may have deleted it")
}

/// One comment of an idea that the caller may read.
async fn one(db: &impl Db, id: &str, comment_id: &str) -> Result<Value, ApiError> {
    let sql = format!("SELECT {COLUMNS} AND c.idea_id = ? AND c.id = ?");
    let rows = db
        .query(&sql, &[id.into(), comment_id.into()])
        .await
        .map_err(failed)?;
    let row = rows.first().ok_or_else(no_such_comment)?;
    comment_json(row).map_err(failed)
}

/// What somebody says about a page, checked.
struct Said {
    on: Option<String>,
    quote: String,
    before: String,
    after: String,
    words: String,
    change: Option<String>,
}

impl Said {
    fn read(body: &Map<String, Value>) -> Result<Self, ApiError> {
        let field = |name: &str| match body.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(words)) => Ok(Some(words.as_str())),
            Some(_) => Err(ApiError::invalid_request(format!(
                "{name} must be a string"
            ))),
        };
        let said = Self {
            on: field("on")?.map(str::to_owned),
            quote: field("quote")?.unwrap_or_default().to_owned(),
            before: last(field("before")?.unwrap_or_default(), AROUND).to_owned(),
            after: field("after")?
                .unwrap_or_default()
                .chars()
                .take(AROUND)
                .collect(),
            words: field("words")?.unwrap_or_default().trim().to_owned(),
            change: field("change")?.map(str::to_owned),
        };
        if said.words.len() > WORDS_MAX_BYTES
            || said.quote.len() > QUOTE_MAX_BYTES
            || said
                .change
                .as_ref()
                .is_some_and(|new| new.len() > QUOTE_MAX_BYTES)
        {
            return Err(ApiError::new(
                413,
                "too_large",
                "a comment is at most 16 KB, and the words it is about or suggests 64 KB",
            ));
        }
        match &said.change {
            None if said.words.is_empty() => {
                Err(ApiError::invalid_request("words must say something"))
            }
            Some(_) if said.quote.trim().is_empty() => Err(ApiError::invalid_request(
                "a suggested change needs the words of the page that it changes, in quote",
            )),
            Some(new) if *new == said.quote => Err(ApiError::invalid_request(
                "change says the same as quote, so there is nothing to change",
            )),
            _ => Ok(said),
        }
    }
}

/// Where `quote` is, when the page has it exactly once.
fn only_one(page: &str, quote: &str) -> Option<std::ops::Range<usize>> {
    let at = page.find(quote)?;
    let next = at + page[at..].chars().next().map_or(1, char::len_utf8);
    (!page[next..].contains(quote)).then(|| at..at + quote.len())
}

fn words_twice() -> ApiError {
    let why =
        "the page says these words in more than one place that looks the same; quote more of it";
    ApiError::new(409, "words_twice", why)
}

/// `409` where the page doesn't say any more what a suggested change would change.
fn words_changed() -> ApiError {
    let why = "somebody changed these words on the page since";
    ApiError::new(409, "words_changed", why)
}

impl<D: Db> Writer<'_, D> {
    /// `POST /v1/ideas/{id}/comments` (`{words, quote?, before?, after?, change?, on?}`): a comment on
    /// `quote`, or on the whole page without one; with `change` a suggested change, which needs no words.
    /// `on` answers a comment, which is open again then. A retry with the same key finds the first.
    pub async fn comment(
        &self,
        id: &str,
        key: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let key = key
            .filter(|key| valid_idempotency_key(key))
            .ok_or_else(no_key)?;
        let id_of = derived("idc", &[id, &self.caller.user_id, key]);
        let mut said = Said::read(body)?;
        // Without what stood around the words, nobody could tell them from others later.
        if !said.quote.is_empty() && said.before.is_empty() && said.after.is_empty() {
            let idea = get(self.db, self.caller, id).await?;
            let page = str_of(&idea, "body");
            match only_one(page, &said.quote) {
                Some(at) => (said.before, said.after) = around(page, &at),
                None if said.change.is_none() => {}
                None if page.contains(&said.quote) => return Err(words_twice()),
                None => return Err(words_changed()),
            }
        }
        self.say(id, &id_of, None, said).await
    }

    async fn say(
        &self,
        id: &str,
        comment_id: &str,
        agent: Option<&str>,
        said: Said,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let idea = get(self.db, self.caller, id).await?;
        // The version that says these words where they are meant: they are followed from there. None does
        // while the page is being written and isn't saved yet.
        let found = place(
            str_of(&idea, "body"),
            &said.quote,
            &said.before,
            &said.after,
        );
        if said.change.is_some() && found == Place::Many {
            return Err(words_twice());
        }
        let version = match found {
            Place::At(_) => idea["version"].as_i64(),
            _ => None,
        };
        // An answer to an answer is one to the comment that both are on.
        let on = match &said.on {
            Some(on) => {
                let on = one(self.db, id, on).await?;
                Some(match on["on"].as_str() {
                    Some(first) => first.to_owned(),
                    None => str_of(&on, "id").to_owned(),
                })
            }
            None => None,
        };
        let sql = "INSERT INTO idea_comments (id, idea_id, on_id, quote, before_quote, after_quote, \
             words, change, user_id, agent, created_at_ms, version) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?13 \
             WHERE (SELECT COUNT(*) FROM idea_comments WHERE idea_id = ?2 AND state = 'open' \
             AND deleted_at_ms IS NULL AND on_id IS ?3) < ?12 \
             AND (?3 IS NULL OR EXISTS (SELECT 1 FROM idea_comments \
             WHERE id = ?3 AND deleted_at_ms IS NULL)) ON CONFLICT DO NOTHING";
        let params = [
            comment_id.into(),
            id.into(),
            Param::opt(on.as_deref()),
            said.quote.as_str().into(),
            said.before.as_str().into(),
            said.after.as_str().into(),
            said.words.as_str().into(),
            Param::opt(said.change.as_deref()),
            self.caller.user_id.as_str().into(),
            Param::opt(agent),
            self.now_ms.into(),
            OPEN_MAX.into(),
            version.map_or(Param::Null, Param::from),
        ];
        let added = self.db.execute(sql, &params).await.map_err(failed)? > 0;
        let made = match one(self.db, id, comment_id).await {
            Err(error) if error.status == 404 && !added => {
                return Err(ApiError::new(
                    409,
                    "comment_not_added",
                    "it was not added: this page has 500 open comments, or this one or the one it answers was deleted",
                ));
            }
            made => made?,
        };
        if added {
            // What a person calls done, no agent opens again.
            if let (Some(on), None) = (&on, agent) {
                self.reopen(on).await?;
            }
            let detail = json!({ "comment_id": comment_id, "on": on, "agent": agent,
                "suggests": said.change.is_some() });
            self.audit("idea.comment", id, detail).await?;
        } else if made["words"] != said.words.as_str() || made["change"] != json!(said.change) {
            return Err(super::other_words());
        }
        Ok(made)
    }

    /// Somebody said more, so a comment that was done is not.
    async fn reopen(&self, comment_id: &str) -> Result<(), ApiError> {
        let sql = "UPDATE idea_comments SET state = 'open', state_by = NULL, state_at_ms = NULL \
             WHERE id = ? AND state = 'done' AND deleted_at_ms IS NULL";
        self.db
            .execute(sql, &[comment_id.into()])
            .await
            .map(drop)
            .map_err(failed)
    }

    /// `POST /v1/ideas/{id}/comments/{comment_id}/state` (`{state}`): `done` for a comment, `declined` for a
    /// suggested change, and `open` for either again. What was accepted is on the page, and is taken back
    /// there.
    pub async fn settle_comment(
        &self,
        id: &str,
        comment_id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let now = one(self.db, id, comment_id).await?;
        let suggests = !now["change"].is_null();
        let state = str_of(&Value::Object(body.clone()), "state").to_owned();
        let fits = match state.as_str() {
            "open" => true,
            "done" => !suggests && now["on"].is_null(),
            "declined" => suggests,
            _ => false,
        };
        if !fits {
            return Err(ApiError::invalid_request(
                "state is open, done for a comment, or declined for a suggested change",
            ));
        }
        let sql = "UPDATE idea_comments SET state = ?2, \
             state_by = CASE ?2 WHEN 'open' THEN NULL ELSE ?3 END, \
             state_at_ms = CASE ?2 WHEN 'open' THEN NULL ELSE ?4 END \
             WHERE id = ?1 AND state <> ?2 AND state <> 'accepted' AND deleted_at_ms IS NULL";
        let params = [
            comment_id.into(),
            state.as_str().into(),
            self.caller.user_id.as_str().into(),
            self.now_ms.into(),
        ];
        let changed = self.db.execute(sql, &params).await.map_err(failed)?;
        let now = one(self.db, id, comment_id).await?;
        if now["state"] != state.as_str() {
            return Err(ApiError::new(
                409,
                "accepted",
                "this change is on the page already; undo it there",
            ));
        }
        if changed > 0 {
            let detail = json!({ "comment_id": comment_id, "state": state });
            self.audit("idea.comment_state", id, detail).await?;
        }
        Ok(now)
    }

    /// `POST /v1/ideas/{id}/comments/{comment_id}/accept`: puts a suggested change on the page as its next
    /// version, and answers `{comment, idea}`. Accepted already, by whoever, it changes nothing more. `409
    /// words_changed` where the page doesn't have the words any more that it would change, `409 not_open`
    /// once it was declined.
    pub async fn accept(&self, id: &str, comment_id: &str) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        for _ in 0..TRIES {
            let idea = get(self.db, self.caller, id).await?;
            let comment = one(self.db, id, comment_id).await?;
            let Some(change) = comment["change"].as_str() else {
                return Err(ApiError::invalid_request("this comment suggests no change"));
            };
            match str_of(&comment, "state") {
                "open" => {}
                "accepted" => return Ok(json!({ "comment": comment, "idea": idea })),
                _ => {
                    return Err(ApiError::new(
                        409,
                        "not_open",
                        "somebody declined this change meanwhile",
                    ));
                }
            }
            let page = str_of(&idea, "body");
            let at = self.now_at(id, &comment, page).await?;
            let at = at.ok_or_else(words_changed)?;
            let next = format!("{}{change}{}", &page[..at.start], &page[at.end..]);
            let next = json!({ "title": idea["title"], "body": next });
            let (title, next) = words(next.as_object().ok_or_else(no_such_comment)?)?;
            let base = idea["version"].as_i64().unwrap_or_default();
            let by = By {
                suggestion: Some(comment_id),
                ..By::default()
            };
            if let Some(idea) = self.next(id, base, &title, &next, by).await? {
                let comment = one(self.db, id, comment_id).await?;
                return Ok(json!({ "comment": comment, "idea": idea }));
            }
        }
        Err(ApiError::new(
            409,
            "conflict",
            "somebody is saving this page right now; try again",
        ))
    }

    /// Where the words of `comment` are on `page` now.
    async fn now_at(
        &self,
        id: &str,
        comment: &Value,
        page: &str,
    ) -> Result<Option<std::ops::Range<usize>>, ApiError> {
        // The version that it was made on. Where that one didn't say the words yet, or not any more, because
        // somebody was writing just then, one from around that time does.
        let sql = format!(
            "SELECT v.body FROM idea_comments c JOIN idea_versions v ON v.idea_id = c.idea_id \
             WHERE c.id = ? AND c.idea_id = ? AND v.deleted_at_ms IS NULL \
             AND (c.version IS NULL OR v.number = c.version) \
             ORDER BY ABS(v.created_at_ms - c.created_at_ms), v.number DESC LIMIT {NEAR}"
        );
        let params = [str_of(comment, "id").into(), id.into()];
        let (before, after) = (str_of(comment, "before"), str_of(comment, "after"));
        for was in self.db.query(&sql, &params).await.map_err(failed)? {
            let was = text(&was, "body").map_err(failed)?;
            if let Place::At(at) = place(&was, str_of(comment, "quote"), before, after) {
                return Ok(follow(&was, &at, page));
            }
        }
        Ok(None)
    }

    /// `DELETE /v1/ideas/{id}/comments/{comment_id}`: its words are gone for good, and those of its answers.
    pub async fn delete_comment(&self, id: &str, comment_id: &str) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let sql = "UPDATE idea_comments SET words = '', quote = '', before_quote = '', after_quote = '', \
             change = CASE WHEN change IS NULL THEN NULL ELSE '' END, deleted_by = ?3, deleted_at_ms = ?4 \
             WHERE idea_id = ?2 AND (id = ?1 OR on_id = ?1) AND deleted_at_ms IS NULL";
        let params = [
            comment_id.into(),
            id.into(),
            self.caller.user_id.as_str().into(),
            self.now_ms.into(),
        ];
        if self.db.execute(sql, &params).await.map_err(failed)? > 0 {
            let detail = json!({ "comment_id": comment_id });
            self.audit("idea.comment_delete", id, detail).await?;
        }
        Ok(json!({ "id": comment_id, "deleted": true }))
    }

    /// The comments `ids` are with the caller's agent now.
    pub(super) async fn sent_comments(&self, id: &str, ids: &[String]) -> Result<(), ApiError> {
        if ids.is_empty() {
            return Ok(());
        }
        let sql = "UPDATE idea_comments SET asked_by = ?3, asked_at_ms = ?4 WHERE idea_id = ?1 \
             AND deleted_at_ms IS NULL AND id IN (SELECT value FROM json_each(?2))";
        let params = [
            id.into(),
            json!(ids).to_string().into(),
            self.caller.user_id.as_str().into(),
            self.now_ms.into(),
        ];
        self.db
            .execute(sql, &params)
            .await
            .map(drop)
            .map_err(failed)
    }

    /// `idea_suggest` and `idea_comment`: what `agent` leaves on the page for the caller. Words that it
    /// quotes have to be there exactly once as they are, so that what it means is what people see. The same
    /// call again (`key`) is the same comment.
    pub(super) async fn comment_as(
        &self,
        id: &str,
        agent: &str,
        thread_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let mut said = Said::read(args)?;
        if !said.quote.is_empty() {
            let idea = get(self.db, self.caller, id).await?;
            let page = str_of(&idea, "body");
            match only_one(page, &said.quote) {
                Some(at) => (said.before, said.after) = around(page, &at),
                None if page.contains(&said.quote) => {
                    return Err(ApiError::invalid_request(
                        "these words are on the page more than once; quote more of what stands around the \
                         place you mean",
                    ));
                }
                None => {
                    return Err(ApiError::invalid_request(
                        "the page doesn't say that; read it again with idea_read and quote its words \
                         exactly, marks like ** and line ends too",
                    ));
                }
            }
        }
        // An agent that goes round in circles doesn't fill the page for everybody.
        let sql = "SELECT COUNT(*) AS n FROM idea_comments WHERE idea_id = ? AND user_id = ? \
             AND agent IS NOT NULL AND state = 'open' AND deleted_at_ms IS NULL AND on_id IS NULL";
        let params = [id.into(), self.caller.user_id.as_str().into()];
        let left = self.db.query(sql, &params).await.map_err(failed)?;
        let left = left
            .first()
            .map_or(Ok(0), |row| int(row, "n"))
            .map_err(failed)?;
        if said.on.is_none() && left >= AGENT_OPEN_MAX {
            return Err(ApiError::invalid_request(
                "too many of your comments and suggestions are open on this page already; leave no more, and \
                 say so",
            ));
        }
        let same = Value::Object(args.clone()).to_string();
        let comment_id = derived("idc", &[thread_id, &same]);
        self.say(id, &comment_id, Some(agent), said).await
    }
}

/// The open ones of `all` that stand for themselves, each with its answers, and how many there are.
fn threads(all: &Value) -> (Vec<&Value>, HashMap<&str, Vec<&Value>>) {
    let mut answers: HashMap<&str, Vec<&Value>> = HashMap::new();
    let mut first = Vec::new();
    for comment in all["comments"].as_array().into_iter().flatten() {
        match comment["on"].as_str() {
            Some(on) => answers.entry(on).or_default().push(comment),
            None => first.push(comment),
        }
    }
    (first, answers)
}

fn cut(words: &str, most: usize) -> String {
    match words.chars().count() > most {
        true => format!("{}…", words.chars().take(most).collect::<String>()),
        false => words.to_owned(),
    }
}

/// One comment and its answers, as lines for an agent.
fn lines_of(comment: &Value, answers: &[&Value]) -> String {
    let who = |one: &Value| {
        let name = named(str_of(&one["by"], "name"));
        match one["by"]["agent"].as_str() {
            Some(agent) => format!("{agent} for {name}"),
            None => name.to_string(),
        }
    };
    let says = |one: &Value| {
        let mut out = String::new();
        if let Some(change) = one["change"].as_str() {
            let quote = Value::from(cut(str_of(one, "quote"), LINE_QUOTE));
            out.push_str(&format!(
                "suggests {} in place of {quote} ({})",
                Value::from(cut(change, LINE_QUOTE)),
                str_of(one, "state")
            ));
        }
        if !str_of(one, "words").is_empty() {
            let gap = if out.is_empty() { "" } else { ": " };
            out.push_str(&format!(
                "{gap}{}",
                Value::from(cut(str_of(one, "words"), LINE_WORDS))
            ));
        }
        out
    };
    let quote = str_of(comment, "quote");
    let on = match quote.is_empty() {
        true => "on the whole page".to_owned(),
        false => format!("on {}", Value::from(cut(quote, LINE_QUOTE))),
    };
    let mut out = format!(
        "- {} {on}, {} {}\n",
        str_of(comment, "id"),
        who(comment),
        says(comment)
    );
    // Where they don't all fit, the newest do: that is what nobody answered yet.
    let (mut lines, mut size) = (Vec::new(), out.len());
    for answer in answers.iter().rev() {
        if size > LINES_BYTES {
            break;
        }
        let line = format!(
            "  - {} answer, {} {}\n",
            str_of(answer, "id"),
            who(answer),
            says(answer)
        );
        size += line.len();
        lines.push(line);
    }
    if lines.len() < answers.len() {
        let left = answers.len() - lines.len();
        out.push_str(&format!("  - {left} older answers are left out here\n"));
    }
    out.extend(lines.into_iter().rev());
    out
}

/// As many of `some` as fit in what an agent is given at once, and how many didn't.
fn fitting(some: &[&Value], answers: &HashMap<&str, Vec<&Value>>) -> (String, usize) {
    let mut out = String::new();
    for (n, comment) in some.iter().enumerate() {
        let none = Vec::new();
        let more = lines_of(comment, answers.get(str_of(comment, "id")).unwrap_or(&none));
        if n > 0 && out.len() + more.len() > LINES_BYTES {
            return (out, some.len() - n);
        }
        out.push_str(&more);
    }
    (out, 0)
}

/// What is open on the page, for `idea_read`; nothing when nothing is.
pub fn comment_lines(all: &Value) -> String {
    let (first, answers) = threads(all);
    let open: Vec<&Value> = first
        .into_iter()
        .filter(|comment| comment["state"] == "open" || waits(comment, &answers))
        .collect();
    if open.is_empty() {
        return String::new();
    }
    let (lines, left) = fitting(&open, &answers);
    let left = match left {
        0 => String::new(),
        left => format!("\n{left} newer ones are not listed here."),
    };
    format!(
        "\nComments and suggested changes that are open on it, the oldest first:\n{}{left}",
        quoted(lines.trim_end())
    )
}

/// Whether a change is still on offer among its answers.
fn waits(comment: &Value, answers: &HashMap<&str, Vec<&Value>>) -> bool {
    answers
        .get(str_of(comment, "id"))
        .into_iter()
        .flatten()
        .any(|one| !one["change"].is_null() && one["state"] == "open")
}

/// How many are open, in a line that goes with every question; nothing when nothing is.
pub async fn count_line(db: &impl Db, id: &str) -> Result<String, ApiError> {
    let sql = "SELECT COUNT(*) FILTER (WHERE change IS NULL AND on_id IS NULL) AS comments, \
         COUNT(change) AS changes FROM idea_comments \
         WHERE idea_id = ? AND state = 'open' AND deleted_at_ms IS NULL";
    let rows = db.query(sql, &[id.into()]).await.map_err(failed)?;
    let n = |of: &str| {
        rows.first()
            .map_or(Ok(0), |row| int(row, of))
            .map_err(failed)
    };
    Ok(match (n("comments")?, n("changes")?) {
        (0, 0) => String::new(),
        (comments, changes) => format!(
            "Open on the page: {comments} comments, {changes} suggested changes. idea_read lists them.\n"
        ),
    })
}

/// The comments `ids` of `all`, each by the one that it is on, and what an agent does with them. `404`
/// when none of them is there any more.
pub fn sent(all: &Value, ids: &[&str]) -> Result<(Vec<String>, String), ApiError> {
    let (first, answers) = threads(all);
    let some: Vec<&Value> = first
        .into_iter()
        .filter(|comment| {
            let on = answers.get(str_of(comment, "id")).into_iter().flatten();
            let mut all = on.chain([comment]);
            all.any(|one| ids.contains(&str_of(one, "id")))
        })
        .collect();
    if some.is_empty() {
        return Err(no_such_comment());
    }
    let (lines, left) = fitting(&some, &answers);
    let some = &some[..some.len() - left];
    let out = format!(
        "\nThey sent you {} of the comments on the page, the oldest first. Some may be other people's, who \
         will read your answers there. Go through every one of them:\n\
         - Where one asks for other words, or you have better ones for what it says, offer them with \
         idea_suggest, with on = its id. Leave the page itself as it is: each change waits for somebody's yes.\n\
         - Where one asks something, answer it with idea_comment and on = its id, in a line or two.\n\
         - Where you can't tell what is meant, ask that there, as one question.\n\
         - Comments can disagree. Then say so on one of them and offer what fits both, or ask which holds.\n\
         Then say here in a line or two what you did, and name what still needs them.\n{}\n",
        some.len(),
        quoted(lines.trim_end())
    );
    let sent = some.iter().map(|one| str_of(one, "id").to_owned());
    Ok((sent.collect(), out))
}
