//! The room of one idea's page (binding `ROOM`, one Durable Object per idea), and the way to it.
//!
//! - What is typed is in the object's SQLite before anybody hears of it: one row a change, and now and
//!   then the whole text ([`SNAP_EVERY`]). Handlers don't `.await` between reading and writing the room,
//!   so a change is taken whole.
//! - The sockets use the hibernation API, so an open page that nobody writes on costs nothing. Who is
//!   there and where their caret stands is kept with each socket.
//! - The words become a version of the idea when nobody typed for a while ([`PAUSE_MS`]), at least every
//!   [`AT_LEAST_MS`], when somebody is done, when the last one leaves, and when the A2A Worker asks.
//! - Once the last one left and all is saved, the object forgets everything. So words that a person
//!   deletes for good later aren't kept here.
//!
//! The messages are in docs/specs/client-api.md §5.21, "Writing at once".

use std::cell::{Cell, RefCell};
use std::time::Duration;

use hub::auth::{Principal, authenticate, dev_fixtures_enabled, ticket, token::new_id};
use hub::db::{Db, Role, d1::D1};
use hub::ideas::{self, BODY_MAX_BYTES, SWITCH_VAR, Saved, TITLE_MAX_CHARS, Writer, enabled};
use hub::threads::ApiError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use shared_text::Change;
use worker::wasm_bindgen;
use worker::{
    Date, Delay, DurableObject, Env, Headers, Method, Request, RequestInit, Response, Result,
    SqlStorageValue, State, WebSocket, WebSocketIncomingMessage, WebSocketPair,
    WebSocketRequestResponsePair, durable_object,
};

use crate::room::{Entry, LOG_KEPT, No, Room};

const ROOM: &str = "ROOM";
const PING: &str = "{\"t\":\"ping\"}";
const PONG: &str = "{\"t\":\"pong\"}";
/// Nobody typed for so long: what is there becomes a version.
const PAUSE_MS: u64 = 60_000;
/// While somebody types on and on, a version is made at least this often.
const AT_LEAST_MS: u64 = 5 * 60_000;
/// A save that failed is tried again after so long.
const AGAIN_MS: u64 = 30_000;
/// Changes between two rows with the whole text.
const SNAP_EVERY: u64 = 100;
/// Most bytes of one message: a whole page put in at once, escaped.
const MESSAGE_MAX: usize = 2 * BODY_MAX_BYTES + 16 * 1024;
/// So long it is known which changes of a window were taken, also once the words are forgotten here: the
/// answer to the last one may have been lost, and it must not go in twice.
const TAKEN_KEPT_MS: u64 = 24 * 60 * 60_000;
/// Most people, or windows of theirs, in one room.
const MOST_THERE: usize = 50;

fn now_ms() -> u64 {
    Date::now().as_millis()
}

fn failure(error: &ApiError) -> Result<Response> {
    Ok(Response::from_json(&error.body())?.with_status(error.status))
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    ApiError::internal(format!("the page's room: {error}"))
}

/// The Worker's own end: checks who asks, and hands them to the room of the idea.
pub async fn route(req: Request, env: Env) -> Result<Response> {
    match answer(req, &env).await {
        Ok(response) => Ok(response),
        Err(error) => failure(&error),
    }
}

async fn answer(req: Request, env: &Env) -> std::result::Result<Response, ApiError> {
    let url = req.url().map_err(internal)?;
    let parts: Vec<&str> = url.path().trim_matches('/').split('/').collect();
    let method = req.method();
    let nothing = || ApiError::not_found("no such route");
    // Only a Worker with this one's binding gets here: it has no public URL, and the hub hands on no
    // `/internal` path.
    if let (Method::Post, ["internal", "ideas", id, what @ ("flush" | "look")]) =
        (&method, parts.as_slice())
    {
        return to_room(env, id, what, None).await;
    }
    let ["v1", "ideas", id, what] = parts.as_slice() else {
        return Err(nothing());
    };
    let header = |name: &str| req.headers().get(name).ok().flatten();
    let dev = dev_fixtures_enabled(header(hub::a2a::forward::DEV_FIXTURES_HEADER).as_deref());
    let switch = env.var(SWITCH_VAR).ok().map(|var| var.to_string());
    if !enabled(switch.as_deref(), dev) {
        return Err(nothing());
    }
    let database = env.d1("DB").map_err(internal)?;
    let db = D1::new(&database);
    let now = i64::try_from(now_ms()).unwrap_or(i64::MAX);
    match (&method, *what) {
        (Method::Post, "live-ticket") => {
            let caller = authenticate(&db, header("authorization").as_deref(), dev).await?;
            // `404` for an idea of another org, before there is a ticket for it.
            ideas::get(&db, &caller, id).await?;
            let made = ticket::mint(&db, &caller, &ticket::page_scope(id), now).await?;
            Ok(Response::from_json(&made)
                .map_err(internal)?
                .with_status(201))
        }
        (Method::Get, "live") => {
            if !header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket")) {
                return Err(ApiError::new(
                    426,
                    "upgrade_required",
                    "expected Upgrade: websocket",
                ));
            }
            let caller = match ticket::ticket_in_query(url.query()) {
                Some(ticket) => ticket::consume_page(&db, dev, ticket, id, now).await?,
                None => authenticate(&db, header("authorization").as_deref(), dev).await?,
            };
            ideas::get(&db, &caller, id).await?;
            let asked = |name: &str| {
                let pair = url.query_pairs().find(|(key, _)| key == name);
                pair.map(|(_, value)| value.into_owned())
                    .unwrap_or_default()
            };
            let (window, room) = (asked("window"), asked("room"));
            let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
            if [&window, &room]
                .iter()
                .any(|word| word.len() > 64 || !word.bytes().all(plain))
            {
                return Err(ApiError::invalid_request(
                    "window and room are at most 64 letters and digits",
                ));
            }
            let before = asked("rev")
                .parse()
                .ok()
                .filter(|_| !room.is_empty())
                .map(|rev| (room, rev));
            let there = There::new(&caller, id, &window, before)?;
            to_room(env, id, "join", Some(&there)).await
        }
        _ => Err(nothing()),
    }
}

/// The header that says who joins; this Worker writes it, over anything a client sent.
const THERE_HEADER: &str = "x-sm-there";

async fn to_room(
    env: &Env,
    id: &str,
    what: &str,
    there: Option<&There>,
) -> std::result::Result<Response, ApiError> {
    let headers = Headers::new();
    let mut init = RequestInit::new();
    if let Some(there) = there {
        headers.set("Upgrade", "websocket").map_err(internal)?;
        // A name may hold any letter, and a header may not.
        let said = json!(there).to_string();
        let plain: String = said
            .encode_utf16()
            .map(|unit| match u8::try_from(unit) {
                Ok(byte) if (0x20..0x7f).contains(&byte) => char::from(byte).to_string(),
                _ => format!("\\u{unit:04x}"),
            })
            .collect();
        headers.set(THERE_HEADER, &plain).map_err(internal)?;
        init.with_method(Method::Get);
    } else {
        init.with_method(Method::Post);
    }
    init.with_headers(headers);
    let request = Request::new_with_init(&format!("https://room.internal/{what}"), &init)
        .map_err(internal)?;
    let stub = env
        .durable_object(ROOM)
        .and_then(|rooms| rooms.get_by_name(id))
        .map_err(internal)?;
    stub.fetch_with_request(request).await.map_err(internal)
}

/// Somebody at the page: kept with their socket, and with what they wrote until it is saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Person {
    id: String,
    name: String,
    device: String,
    /// Their sign-in, which may end while they are here.
    session: Option<String>,
    org: String,
    role: String,
    idea: String,
}

impl Person {
    fn principal(&self) -> Principal {
        Principal {
            user_id: self.id.clone(),
            device_id: self.device.clone(),
            org_id: self.org.clone(),
            role: self.role.parse().unwrap_or(Role::Viewer),
            display_name: self.name.clone(),
            session_id: self.session.clone(),
        }
    }

    fn writes(&self) -> bool {
        self.role
            .parse::<Role>()
            .is_ok_and(|role| role.allows(Role::Member))
    }
}

/// One socket: who it is, and where their caret stands (`at`, after `rev` changes; none while they read).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct There {
    conn: String,
    /// The same for a window however often it connects, so that a change it sends twice is known.
    window: String,
    who: Person,
    at: Option<(usize, usize)>,
    rev: u64,
    /// The opening of the room it was in before, and the last change it heard of there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<(String, u64)>,
}

impl There {
    fn new(
        caller: &Principal,
        idea: &str,
        window: &str,
        before: Option<(String, u64)>,
    ) -> std::result::Result<Self, ApiError> {
        Ok(Self {
            conn: new_id("at")?,
            window: format!("{}:{window}", caller.user_id),
            who: Person {
                id: caller.user_id.clone(),
                name: caller.display_name.clone(),
                device: caller.device_id.clone(),
                session: caller.session_id.clone(),
                org: caller.org_id.clone(),
                role: caller.role.to_string(),
                idea: idea.to_owned(),
            },
            at: None,
            rev: 0,
            before,
        })
    }

    fn json(&self) -> Value {
        json!({ "conn": self.conn, "id": self.who.id, "name": self.who.name, "at": self.at, "rev": self.rev })
    }
}

fn there(ws: &WebSocket) -> Option<There> {
    ws.deserialize_attachment().ok().flatten()
}

fn say(ws: &WebSocket, message: &Value) {
    // A socket that is on its way out hears nothing more; its close comes by itself.
    let _ = ws.send_with_str(message.to_string());
}

#[durable_object]
pub struct PageRoom {
    state: State,
    env: Env,
    room: RefCell<Option<Room>>,
    /// This opening of the room: its count of changes starts anew with each.
    opening: RefCell<String>,
    /// Who wrote what isn't saved yet, the last one last.
    wrote: RefCell<Vec<Person>>,
    typed_ms: Cell<Option<u64>>,
    /// When the first words came that aren't saved yet.
    since_ms: Cell<Option<u64>>,
    saving: Cell<bool>,
    waits: Cell<bool>,
}

impl DurableObject for PageRoom {
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            env,
            room: RefCell::new(None),
            opening: RefCell::new(String::new()),
            wrote: RefCell::new(Vec::new()),
            typed_ms: Cell::new(None),
            since_ms: Cell::new(None),
            saving: Cell::new(false),
            waits: Cell::new(false),
        }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let path = req.path();
        let done = match path.as_str() {
            "/join" => return self.join(&req).await,
            "/flush" => self.save().await,
            "/look" => self.look().await,
            _ => return failure(&ApiError::not_found("no such route")),
        };
        match done {
            Ok(()) => Response::from_json(&json!({ "ok": true })),
            Err(error) => failure(&error),
        }
    }

    async fn websocket_message(
        &self,
        ws: WebSocket,
        message: WebSocketIncomingMessage,
    ) -> Result<()> {
        let WebSocketIncomingMessage::String(said) = message else {
            return Ok(());
        };
        let Some(me) = there(&ws) else {
            return Ok(());
        };
        if said.len() > MESSAGE_MAX {
            return ws.close(Some(1009), Some("too long"));
        }
        let said: Value = serde_json::from_str(&said).unwrap_or_default();
        if let Err(error) = self.heard(&ws, me, &said).await {
            worker::console_error!("the page's room: {}", error.message);
            // Storage or the database let us down. The window comes back and sends again what it has
            // no answer to.
            self.room.replace(None);
            return ws.close(Some(1011), Some("try again"));
        }
        Ok(())
    }

    async fn websocket_close(&self, ws: WebSocket, _: usize, _: String, _: bool) -> Result<()> {
        // Complete the close handshake, or the window waits for it. 1005/1006 cannot be sent.
        let _ = ws.close(Some(1000), Some("bye"));
        self.left(&ws).await
    }

    async fn websocket_error(&self, ws: WebSocket, _: worker::Error) -> Result<()> {
        self.left(&ws).await
    }

    async fn alarm(&self) -> Result<Response> {
        self.waits.set(false);
        let now = now_ms();
        let quiet = self
            .typed_ms
            .get()
            .is_none_or(|at| now.saturating_sub(at) + 1000 >= PAUSE_MS);
        let long = self
            .since_ms
            .get()
            .is_none_or(|at| now.saturating_sub(at) >= AT_LEAST_MS);
        if quiet || long || self.state.get_websockets().is_empty() {
            if let Err(error) = self.save().await {
                worker::console_error!("the page's room: {}", error.message);
                self.wait(AGAIN_MS).await;
            } else {
                self.forget_if_empty(None).await?;
            }
        } else {
            if let Err(error) = self.check_people().await {
                worker::console_error!("the page's room: {}", error.message);
            }
            self.wait(PAUSE_MS / 3).await;
        }
        Response::ok("")
    }
}

impl PageRoom {
    // ---- storage --------------------------------------------------------------------------------

    fn sql<T: serde::de::DeserializeOwned>(
        &self,
        query: &str,
        with: Vec<SqlStorageValue>,
    ) -> std::result::Result<Vec<T>, ApiError> {
        let rows = self
            .state
            .storage()
            .sql()
            .exec(query, Some(with))
            .map_err(internal)?;
        rows.to_array().map_err(internal)
    }

    fn tables(&self) -> std::result::Result<(), ApiError> {
        for table in [
            "CREATE TABLE IF NOT EXISTS kept (id INTEGER PRIMARY KEY CHECK (id = 1), json TEXT NOT NULL)",
            "CREATE TABLE IF NOT EXISTS log (rev INTEGER PRIMARY KEY, change TEXT NOT NULL, \
             came TEXT NOT NULL, n INTEGER NOT NULL, who TEXT NOT NULL)",
            "CREATE TABLE IF NOT EXISTS taken (came TEXT PRIMARY KEY, n INTEGER NOT NULL, at_ms INTEGER NOT NULL)",
        ] {
            self.sql::<Value>(table, Vec::new())?;
        }
        Ok(())
    }

    /// The room as it stands, from storage if the object slept; false when nobody has written here.
    fn wake(&self) -> std::result::Result<bool, ApiError> {
        if self.room.borrow().is_some() {
            return Ok(true);
        }
        #[derive(Deserialize)]
        struct Kept {
            json: String,
        }
        #[derive(Deserialize)]
        struct Logged {
            rev: i64,
            change: String,
            came: String,
            n: i64,
            who: String,
        }
        self.tables()?;
        let kept: Vec<Kept> = self.sql("SELECT json FROM kept", Vec::new())?;
        let Some(kept) = kept.first() else {
            return Ok(false);
        };
        let kept: Value = serde_json::from_str(&kept.json).map_err(internal)?;
        let from = kept["room"]["rev"].as_i64().unwrap_or_default();
        let mut wrote: Vec<Person> =
            serde_json::from_value(kept["wrote"].clone()).map_err(internal)?;
        let rows: Vec<Logged> = self.sql(
            "SELECT rev, change, came, n, who FROM log ORDER BY rev",
            Vec::new(),
        )?;
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for row in rows {
            let change: Value = serde_json::from_str(&row.change).map_err(internal)?;
            let change =
                Change::from_json(&change).map_err(|_| internal("a stored change is broken"))?;
            let entry = Entry {
                change,
                from: row.came,
                n: u64::try_from(row.n).unwrap_or_default(),
            };
            if row.rev <= from {
                before.push(entry);
            } else {
                after.push(entry);
                if let Ok(who) = serde_json::from_str(&row.who) {
                    note(&mut wrote, who);
                }
            }
        }
        let mut room = Room::from_kept(&kept["room"], before)
            .ok_or_else(|| internal("the kept page is broken"))?;
        if !after.into_iter().all(|entry| room.replay(entry)) {
            return Err(internal("a stored change doesn't fit the kept page"));
        }
        self.room.replace(Some(room));
        self.opening
            .replace(kept["opening"].as_str().unwrap_or_default().to_owned());
        self.wrote.replace(wrote);
        Ok(true)
    }

    /// Keeps the whole text, and drops the changes that nobody can be behind on any more.
    fn keep(&self) -> std::result::Result<(), ApiError> {
        let room = self.room.borrow();
        let Some(room) = room.as_ref() else {
            return Ok(());
        };
        let json = json!({ "room": room.kept_json(), "opening": &*self.opening.borrow(),
            "wrote": &*self.wrote.borrow() })
        .to_string();
        self.sql::<Value>(
            "INSERT INTO kept (id, json) VALUES (1, ?) ON CONFLICT (id) DO UPDATE SET json = excluded.json",
            vec![json.into()],
        )?;
        let old = i64::try_from(room.rev.saturating_sub(LOG_KEPT as u64)).unwrap_or_default();
        self.sql::<Value>(
            "DELETE FROM log WHERE rev <= ?",
            vec![SqlStorageValue::Integer(old)],
        )?;
        Ok(())
    }

    /// Keeps one change that the room just took.
    fn log(
        &self,
        rev: u64,
        entry: &Entry,
        who: Option<&Person>,
    ) -> std::result::Result<(), ApiError> {
        let number = |n: u64| SqlStorageValue::Integer(i64::try_from(n).unwrap_or(i64::MAX));
        self.sql::<Value>(
            "INSERT INTO log (rev, change, came, n, who) VALUES (?, ?, ?, ?, ?)",
            vec![
                number(rev),
                entry.change.to_json().to_string().into(),
                entry.from.as_str().into(),
                number(entry.n),
                json!(who).to_string().into(),
            ],
        )?;
        if !entry.from.is_empty() {
            self.sql::<Value>(
                "INSERT INTO taken (came, n, at_ms) VALUES (?, ?, ?) ON CONFLICT (came) \
                 DO UPDATE SET n = max(n, excluded.n), at_ms = excluded.at_ms",
                vec![
                    entry.from.as_str().into(),
                    number(entry.n),
                    number(now_ms()),
                ],
            )?;
        }
        if rev.is_multiple_of(SNAP_EVERY) {
            self.keep()
        } else {
            Ok(())
        }
    }

    /// The count of the last change of `window` that was taken, 0 for none.
    fn taken(&self, window: &str) -> std::result::Result<i64, ApiError> {
        #[derive(Deserialize)]
        struct Last {
            n: i64,
        }
        let last: Vec<Last> =
            self.sql("SELECT n FROM taken WHERE came = ?", vec![window.into()])?;
        Ok(last.first().map_or(0, |last| last.n))
    }

    /// Nobody is here and all is saved: the words are the idea's alone again.
    async fn forget_if_empty(&self, leaving: Option<&str>) -> Result<()> {
        let someone = self
            .state
            .get_websockets()
            .iter()
            .filter_map(there)
            .any(|t| Some(t.conn.as_str()) != leaving);
        let unsaved = self
            .room
            .borrow()
            .as_ref()
            .is_some_and(|room| room.unsaved().is_some());
        if someone || unsaved {
            return Ok(());
        }
        self.room.replace(None);
        self.wrote.replace(Vec::new());
        self.waits.set(false);
        self.state.storage().delete_alarm().await?;
        if self
            .forget_words()
            .map_err(|e| worker::Error::RustError(e.message))?
        {
            return self.state.storage().delete_all().await;
        }
        // Not through `wait`: what is typed from now on is saved as soon as ever.
        let day = Duration::from_millis(TAKEN_KEPT_MS + 60_000);
        self.state.storage().set_alarm(day).await
    }

    /// Forgets the words, and the counts that nobody comes back for any more; true if that is all there was.
    fn forget_words(&self) -> std::result::Result<bool, ApiError> {
        #[derive(Deserialize)]
        struct Left {
            n: i64,
        }
        let old = i64::try_from(now_ms().saturating_sub(TAKEN_KEPT_MS)).unwrap_or_default();
        // They are gone with the idea, if that was deleted.
        self.tables()?;
        self.sql::<Value>("DELETE FROM kept", Vec::new())?;
        self.sql::<Value>("DELETE FROM log", Vec::new())?;
        self.sql::<Value>(
            "DELETE FROM taken WHERE at_ms <= ?",
            vec![SqlStorageValue::Integer(old)],
        )?;
        let left: Vec<Left> = self.sql("SELECT count(*) AS n FROM taken", Vec::new())?;
        Ok(left.first().is_none_or(|left| left.n == 0))
    }

    async fn wait(&self, ms: u64) {
        if self.waits.replace(true) {
            return;
        }
        if let Err(error) = self
            .state
            .storage()
            .set_alarm(Duration::from_millis(ms))
            .await
        {
            worker::console_error!("the page's room: no alarm: {error}");
            self.waits.set(false);
        }
    }

    // ---- people ---------------------------------------------------------------------------------

    fn tell(&self, message: &Value, but: Option<&str>) {
        for ws in self.state.get_websockets() {
            if there(&ws).is_some_and(|t| Some(t.conn.as_str()) != but) {
                say(&ws, message);
            }
        }
    }

    async fn join(&self, req: &Request) -> Result<Response> {
        let me: Option<There> = req
            .headers()
            .get(THERE_HEADER)?
            .and_then(|said| serde_json::from_str(&said).ok());
        let Some(me) = me else {
            return failure(&ApiError::invalid_request("nobody joins"));
        };
        if self.state.get_websockets().len() >= MOST_THERE {
            return failure(&ApiError::new(429, "rate_limited", "the page is full"));
        }
        if let Err(error) = self.open(&me.who).await {
            return failure(&error);
        }
        let pair = WebSocketPair::new()?;
        self.state.accept_web_socket(&pair.server);
        pair.server.serialize_attachment(&me)?;
        self.state
            .set_websocket_auto_response(&WebSocketRequestResponsePair::new(PING, PONG)?);
        // A window that was away gets what it missed, so that what it typed meanwhile goes in exactly.
        let before = me
            .before
            .as_ref()
            .filter(|before| before.0 == *self.opening.borrow());
        let mut hello = match self.room.borrow().as_ref() {
            Some(room) => match before.and_then(|before| room.missed(&me.window, before.1)) {
                Some(missed) => {
                    json!({ "missed": missed, "version": room.base, "title": room.title,
                    "saved": room.unsaved().is_none() })
                }
                None => {
                    let mut page = room.page_json();
                    page["took"] = match self.taken(&me.window) {
                        Ok(n) => n.into(),
                        Err(error) => return failure(&error),
                    };
                    page
                }
            },
            None => return failure(&internal("no page")),
        };
        hello["room"] = self.opening.borrow().as_str().into();
        hello["t"] = "page".into();
        hello["you"] = me.conn.as_str().into();
        hello["writes"] = me.who.writes().into();
        let all = self.state.get_websockets();
        // Where the others stand in the text as it is now.
        let stands = |mut t: There| {
            if let Some(room) = self.room.borrow().as_ref() {
                t.at = t.at.and_then(|at| room.stands(at, t.rev));
                t.rev = room.rev;
            }
            t.json()
        };
        hello["there"] = all
            .iter()
            .filter_map(there)
            .filter(|t| t.conn != me.conn)
            .map(stands)
            .collect();
        say(&pair.server, &hello);
        self.tell(&json!({ "t": "came", "who": me.json() }), Some(&me.conn));
        Response::from_websocket(pair.client)
    }

    /// The room with the newest words of the idea in it.
    async fn open(&self, who: &Person) -> std::result::Result<(), ApiError> {
        if self.wake()? {
            return self.look().await;
        }
        let database = self.env.d1("DB").map_err(internal)?;
        let now = ideas::get(&D1::new(&database), &who.principal(), &who.idea).await?;
        // Somebody else may have joined while the idea was read.
        if self.wake()? {
            return self.look().await;
        }
        self.opening.replace(new_id("open")?);
        self.room.replace(Some(Room::open(
            now["version"].as_i64().unwrap_or_default(),
            now["title"].as_str().unwrap_or_default(),
            now["body"].as_str().unwrap_or_default(),
        )));
        self.keep()
    }

    async fn left(&self, ws: &WebSocket) -> Result<()> {
        let conn = there(ws).map(|t| t.conn).unwrap_or_default();
        self.tell(&json!({ "t": "left", "conn": conn }), Some(&conn));
        let others = self.state.get_websockets();
        if others.iter().filter_map(there).any(|t| t.conn != conn) {
            return Ok(());
        }
        if let Err(error) = self.save().await {
            worker::console_error!("the page's room: {}", error.message);
            self.wait(AGAIN_MS).await;
            return Ok(());
        }
        self.forget_if_empty(Some(&conn)).await
    }

    async fn heard(
        &self,
        ws: &WebSocket,
        mut me: There,
        said: &Value,
    ) -> std::result::Result<(), ApiError> {
        if !self.wake()? {
            // The page was deleted, or this is a socket of a room that was forgotten.
            return Err(internal("no page here"));
        }
        let kind = said["t"].as_str().unwrap_or_default();
        let rev = said["rev"].as_u64().unwrap_or(u64::MAX);
        match kind {
            "at" => {
                let pair = |v: &Value| Some((v[0].as_u64()? as usize, v[1].as_u64()? as usize));
                let stands = {
                    let room = self.room.borrow();
                    let Some(room) = room.as_ref() else {
                        return Ok(());
                    };
                    me.rev = room.rev;
                    pair(&said["at"]).and_then(|at| room.stands(at, rev))
                };
                if me.at == stands && stands.is_none() {
                    return Ok(());
                }
                me.at = stands;
                ws.serialize_attachment(&me).map_err(internal)?;
                self.tell(
                    &json!({ "t": "at", "conn": me.conn, "at": me.at, "rev": me.rev }),
                    Some(&me.conn),
                );
                Ok(())
            }
            "look" => self.look().await,
            _ if !me.who.writes() => {
                say(ws, &json!({ "t": "no", "why": "role", "n": said["n"] }));
                Ok(())
            }
            "change" => {
                let n = said["n"].as_u64().unwrap_or_default();
                let taken = {
                    let mut room = self.room.borrow_mut();
                    let Some(room) = room.as_mut() else {
                        return Ok(());
                    };
                    room.change(&me.window, n, rev, &said["change"], BODY_MAX_BYTES)
                };
                let taken = match taken {
                    Ok(taken) => taken,
                    Err(no) => {
                        let why = if no == No::TooLong { "long" } else { "behind" };
                        say(ws, &json!({ "t": "no", "why": why, "n": n }));
                        return Ok(());
                    }
                };
                if let Some(change) = &taken.change {
                    note(&mut self.wrote.borrow_mut(), me.who.clone());
                    let entry = Entry {
                        change: change.clone(),
                        from: me.window.clone(),
                        n,
                    };
                    self.log(taken.rev, &entry, Some(&me.who))?;
                    let message = json!({ "t": "change", "rev": taken.rev, "change": change.to_json(), "conn": me.conn });
                    self.tell(&message, Some(&me.conn));
                    self.typed().await;
                }
                say(ws, &json!({ "t": "took", "n": n, "rev": taken.rev }));
                Ok(())
            }
            "title" => {
                let title = said["title"].as_str().unwrap_or_default();
                let title: String = title.chars().take(TITLE_MAX_CHARS).collect();
                {
                    let mut room = self.room.borrow_mut();
                    let Some(room) = room.as_mut() else {
                        return Ok(());
                    };
                    if room.title == title {
                        return Ok(());
                    }
                    room.title.clone_from(&title);
                }
                note(&mut self.wrote.borrow_mut(), me.who.clone());
                self.keep()?;
                self.tell(
                    &json!({ "t": "title", "title": title, "conn": me.conn }),
                    Some(&me.conn),
                );
                self.typed().await;
                Ok(())
            }
            "save" => {
                self.save().await?;
                let saved = self
                    .room
                    .borrow()
                    .as_ref()
                    .map(|room| (room.base, room.unsaved().is_none()));
                if let Some((version, true)) = saved {
                    say(ws, &json!({ "t": "saved", "version": version }));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Somebody typed: it becomes a version later, by itself.
    async fn typed(&self) {
        let now = now_ms();
        self.typed_ms.set(Some(now));
        if self.since_ms.get().is_none() {
            self.since_ms.set(Some(now));
        }
        self.wait(PAUSE_MS).await;
    }

    // ---- versions of the idea -------------------------------------------------------------------

    /// Whoever wrote last, or else somebody who is here.
    fn somebody(&self) -> Option<Person> {
        let wrote = self.wrote.borrow().last().cloned();
        wrote.or_else(|| {
            self.state
                .get_websockets()
                .iter()
                .filter_map(there)
                .map(|t| t.who)
                .next()
        })
    }

    /// Takes in what was saved past the room.
    async fn look(&self) -> std::result::Result<(), ApiError> {
        if !self.wake()? {
            return Ok(());
        }
        let Some(who) = self.somebody() else {
            return Ok(());
        };
        let database = self.env.d1("DB").map_err(internal)?;
        let now = match ideas::get(&D1::new(&database), &who.principal(), &who.idea).await {
            Err(error) if error.status == 404 => return self.gone().await,
            now => now?,
        };
        self.merge(&now)
    }

    fn merge(&self, now: &Value) -> std::result::Result<(), ApiError> {
        let version = now["version"].as_i64().unwrap_or_default();
        let (title, body) = (
            now["title"].as_str().unwrap_or_default(),
            now["body"].as_str().unwrap_or_default(),
        );
        let (change, titled, rev, shown) = {
            let mut room = self.room.borrow_mut();
            let Some(room) = room.as_mut() else {
                return Ok(());
            };
            if room.base == version {
                return Ok(());
            }
            let (change, titled) = room.merge(version, title, body);
            (change, titled, room.rev, room.title.clone())
        };
        if let Some(change) = change {
            let entry = Entry {
                change: change.clone(),
                from: String::new(),
                n: 0,
            };
            self.log(rev, &entry, None)?;
            // Not `conn`: nobody here typed it. `by` says whose words came in.
            self.tell(
                &json!({ "t": "change", "rev": rev, "change": change.to_json(), "by": now["by"] }),
                None,
            );
        }
        if titled {
            self.tell(&json!({ "t": "title", "title": shown }), None);
        }
        self.keep()?;
        self.tell(&json!({ "t": "saved", "version": version }), None);
        Ok(())
    }

    /// Makes what isn't saved yet the next version of the idea.
    async fn save(&self) -> std::result::Result<(), ApiError> {
        if !self.wake()? {
            return Ok(());
        }
        // One save at a time: whoever asks meanwhile gets what that one saved, or saves what is left.
        for _ in 0..100 {
            if !self.saving.get() {
                break;
            }
            Delay::from(Duration::from_millis(50)).await;
        }
        if self.saving.replace(true) {
            return Err(internal("another save hasn't come back"));
        }
        let saved = self.save_now().await;
        self.saving.set(false);
        saved
    }

    async fn save_now(&self) -> std::result::Result<(), ApiError> {
        let database = self.env.d1("DB").map_err(internal)?;
        let db = D1::new(&database);
        for _ in 0..5 {
            let Some(mut draft) = self.room.borrow().as_ref().and_then(Room::unsaved) else {
                return Ok(());
            };
            let wrote = self.wrote.borrow().clone();
            let Some(who) = self.somebody() else {
                return Err(internal("nobody wrote this"));
            };
            let caller = who.principal();
            let now = match ideas::get(&db, &caller, &who.idea).await {
                Err(error) if error.status == 404 => return self.gone().await,
                now => now?,
            };
            if now["version"].as_i64() != Some(draft.base) {
                self.merge(&now)?;
                continue;
            }
            // A title that somebody is in the middle of typing: the last one stays until there is one.
            let sent_title = draft.title.clone();
            if draft.title.trim().is_empty() {
                draft.title = now["title"].as_str().unwrap_or_default().to_owned();
            }
            let others: Vec<Value> = wrote
                .iter()
                .filter(|p| p.id != who.id)
                .map(|p| json!({ "id": p.id, "name": p.name }))
                .collect();
            let others = (!others.is_empty()).then(|| Value::from(others).to_string());
            let words = Map::from_iter([
                ("base".to_owned(), draft.base.into()),
                ("title".to_owned(), draft.title.as_str().into()),
                ("body".to_owned(), draft.text.as_str().into()),
            ]);
            let request_id = new_id("req")?;
            let writer = Writer {
                db: &db,
                caller: &caller,
                request_id: &request_id,
                now_ms: i64::try_from(now_ms()).unwrap_or(i64::MAX),
            };
            let Saved::Kept(kept) = writer
                .save_with(&who.idea, others.as_deref(), &words)
                .await?
            else {
                continue;
            };
            let version = kept["version"].as_i64().unwrap_or_default();
            draft.title = sent_title;
            let all = {
                let mut room = self.room.borrow_mut();
                let Some(room) = room.as_mut() else {
                    return Ok(());
                };
                room.saved(version, draft);
                room.unsaved().is_none()
            };
            // Whoever wrote on meanwhile is the author of what is left.
            if all {
                self.wrote.borrow_mut().clear();
            }
            self.since_ms.set((!all).then(now_ms));
            self.keep()?;
            self.tell(&json!({ "t": "saved", "version": version }), None);
            self.check_people().await?;
            return Ok(());
        }
        Err(internal("others save all the time"))
    }

    /// Whoever signed out or was removed since they came in leaves, and a role that changed holds from
    /// now on. Looked at with every save and, while people type, every 20 seconds.
    async fn check_people(&self) -> std::result::Result<(), ApiError> {
        let database = self.env.d1("DB").map_err(internal)?;
        let db = D1::new(&database);
        for ws in self.state.get_websockets() {
            let Some(t) = there(&ws) else { continue };
            // Only the dev person of a dev hub has no session.
            let Some(session) = t.who.session.as_deref() else {
                continue;
            };
            let Some(now) = ticket::still(&db, session).await? else {
                let _ = ws.close(Some(4403), Some("signed out"));
                continue;
            };
            // Read again: their caret may have moved meanwhile.
            let Some(mut t) = there(&ws) else { continue };
            let role = now.role.to_string();
            if role != t.who.role {
                t.who.role = role;
                ws.serialize_attachment(&t).map_err(internal)?;
                say(&ws, &json!({ "t": "writes", "writes": t.who.writes() }));
            }
        }
        Ok(())
    }

    /// The idea was deleted: so are the words here.
    async fn gone(&self) -> std::result::Result<(), ApiError> {
        for ws in self.state.get_websockets() {
            say(&ws, &json!({ "t": "gone" }));
            let _ = ws.close(Some(1000), Some("deleted"));
        }
        self.room.replace(None);
        self.wrote.replace(Vec::new());
        self.waits.set(false);
        let storage = self.state.storage();
        storage.delete_alarm().await.map_err(internal)?;
        storage.delete_all().await.map_err(internal)
    }
}

/// `who` wrote last.
fn note(wrote: &mut Vec<Person>, who: Person) {
    wrote.retain(|p| p.id != who.id);
    wrote.push(who);
}
