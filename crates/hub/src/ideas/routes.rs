//! The idea routes (wasm32 only), served by the A2A Worker and forwarded by the hub
//! (`a2a::forward`); the logic is in `mod.rs`. All of them take a person's session: an agent's
//! task token and a machine's credential are `401`.

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::any,
};
use futures_util::StreamExt;
use serde_json::{Map, Value};

use super::{
    BODY_MAX_BYTES, SWITCH_VAR, Saved, Writer, ask, builds, cloud, comments, detours, enabled,
    files, live, moments, readings, readings_net, sketch_passes, sketches, talks, thoughts,
    too_large, trash, uploads,
};
use crate::a2a::forward::{DEV_FIXTURES_HEADER, FILE_KEY_HEADER};
use crate::a2a::routes::ThreadDo;
use crate::attachments::MAX_BYTES;
use crate::attachments::routes::{R2, bucket, origin_of};
use crate::auth::{authenticate, dev_fixtures_enabled, github::parse_query};
use crate::db::d1::D1;
use crate::machines::internal::DoControl;
use crate::machines::routes::{database, request_id_of, respond};
use crate::threads::ApiError;
use crate::worker::AppState;
use crate::workspace_do::{binding::WorkspaceDoBinding, routes::limits};

/// A page grows in JSON (`\n`, `\"`), so more than its limit is read before it is refused.
const READ_LIMIT: usize = 2 * BODY_MAX_BYTES + 16 * 1024;
const TALK_READ_LIMIT: usize = 2 * talks::TALK_MAX_BYTES + 16 * 1024;

pub fn idea_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/ideas", any(run))
        .route("/v1/ideas/{*rest}", any(run))
}

fn header_of(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

async fn body(
    req: Request,
    limit: usize,
    over: fn() -> ApiError,
) -> Result<Map<String, Value>, ApiError> {
    body_if_any(req, limit, over)
        .await?
        .ok_or_else(|| ApiError::invalid_request("the body must be a JSON object"))
}

/// `None` for an empty body.
async fn body_if_any(
    req: Request,
    limit: usize,
    over: fn() -> ApiError,
) -> Result<Option<Map<String, Value>>, ApiError> {
    let bytes = axum::body::to_bytes(req.into_body(), limit)
        .await
        .map_err(|_| over())?;
    if bytes.is_empty() {
        return Ok(None);
    }
    match serde_json::from_slice(&bytes) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        _ => Err(ApiError::invalid_request("the body must be a JSON object")),
    }
}

/// `?before=<next>` of the lists.
fn cursor(query: &str) -> Result<Option<i64>, ApiError> {
    let query = parse_query(query);
    let Some((_, before)) = query.iter().find(|(name, _)| name == "before") else {
        return Ok(None);
    };
    before
        .parse()
        .map(Some)
        .map_err(|_| ApiError::invalid_request("before must be the next of an earlier answer"))
}

/// Whether the query sets `name` (`?deleted=1`, `?for_good=1`).
fn flag(query: &str, name: &str) -> bool {
    let fields = parse_query(query);
    fields
        .iter()
        .any(|(field, value)| field == name && value == "1")
}

/// The bytes of a large file, a stretch at a time: the next is read once the last is on its way.
fn stream(blobs: R2, first: Vec<u8>, rest: Vec<files::Read>) -> Body {
    let rest = futures_util::stream::iter(rest).then(move |read| {
        let blobs = blobs.clone();
        async move { read.bytes(&blobs).await.map_err(|error| error.message) }
    });
    let all = futures_util::stream::iter([Ok(first)]).chain(rest);
    match worker::Body::from_stream(all) {
        Ok(body) => Body::new(body),
        Err(_) => Body::empty(),
    }
}

/// The bytes of a file, or the part of them a player asked for (`206`), or `416` past the end.
fn answer(blobs: R2, found: files::Content) -> Response {
    let (status, range) = match found.wanted {
        files::Wanted::Whole | files::Wanted::Known => (StatusCode::OK, None),
        files::Wanted::Part(offset, length) => (
            StatusCode::PARTIAL_CONTENT,
            Some(format!(
                "bytes {offset}-{}/{}",
                (offset + length).saturating_sub(1),
                found.size
            )),
        ),
        files::Wanted::Nothing => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            Some(format!("bytes */{}", found.size)),
        ),
    };
    let status = match found.wanted {
        files::Wanted::Known => StatusCode::NOT_MODIFIED,
        _ => status,
    };
    let body = match found.rest.is_empty() {
        true => Body::from(found.bytes),
        false => stream(blobs, found.bytes, found.rest),
    };
    let mut response = (status, body).into_response();
    let mut set = |name: header::HeaderName, value: &str| {
        if let Ok(value) = HeaderValue::from_str(value) {
            response.headers_mut().insert(name, value);
        }
    };
    // What a phone or an editor writes today is UTF-8; without the word a browser guesses.
    match found.mime_type.as_str() {
        "text/plain" => set(header::CONTENT_TYPE, "text/plain; charset=utf-8"),
        mime => set(header::CONTENT_TYPE, mime),
    }
    set(header::ETAG, &format!("\"{}\"", found.id));
    set(header::ACCEPT_RANGES, "bytes");
    set(header::CACHE_CONTROL, "private, no-cache");
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    let disposition = files::disposition(&found.name, &found.mime_type);
    set(header::CONTENT_DISPOSITION, &disposition);
    if !files::shown(&found.mime_type) {
        set(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        );
    }
    if let Some(range) = range {
        set(header::CONTENT_RANGE, &range);
    }
    response
}

/// One handler for every route (one axum handler keeps the bundle small).
#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let method = req.method().as_str().to_owned();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or_default().to_owned();
    let headers = req.headers().clone();
    let uri = req.uri().clone();
    let mut ok = StatusCode::OK;
    let mut content = None;
    let result = async {
        let dev = dev_fixtures_enabled(header_of(&headers, DEV_FIXTURES_HEADER).as_deref());
        let var = env.var(SWITCH_VAR).ok().map(|var| var.to_string());
        if !enabled(var.as_deref(), dev) {
            return Err(ApiError::not_found("no such route"));
        }
        let database = database(&env)?;
        let db = D1::new(&database);
        let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        let links = || {
            let key = header_of(&headers, FILE_KEY_HEADER).unwrap_or_default();
            files::Links::new(&key, origin_of(&uri)?, now_ms)
        };
        // Where sketches open; without it no link can be turned on.
        let address = || {
            env.var(sketches::ADDRESS_VAR)
                .map(|var| var.to_string())
                .unwrap_or_default()
        };
        let parts: Vec<&str> = path
            .strip_prefix("/v1/ideas")
            .unwrap_or(&path)
            .split('/')
            .collect();
        // A player or an `<img>` sends no session: the link itself is the credential.
        if let ("GET", ["", id, "files", file_id, "content"]) = (method.as_str(), parts.as_slice())
        {
            let range = header_of(&headers, header::RANGE.as_str());
            let known = header_of(&headers, header::IF_NONE_MATCH.as_str());
            let blobs = bucket(&env)?;
            let at = (*id, *file_id);
            let (range, known) = (range.as_deref(), known.as_deref());
            let found = files::content(&db, &blobs, &links()?, at, &query, range, known).await?;
            content = Some(answer(blobs, found));
            return Ok(Value::Null);
        }
        let desk = readings_net::desk(&env);
        // The reader (TALK-003) sends none either: it signs what it says, and its link is signed.
        if let (_, ["", "readings", id, what]) = (method.as_str(), parts.as_slice()) {
            let desk = desk.ok_or_else(|| ApiError::not_found("no such route"))?;
            match (method.as_str(), *what) {
                ("GET", "recording") => {
                    let at = readings::recording(&db, &desk, id, &query, now_ms).await?;
                    let blobs = bucket(&env)?;
                    let at = (at.0.as_str(), at.1.as_str());
                    let found = files::bytes(&db, &blobs, at, None, None).await?;
                    content = Some(answer(blobs, found));
                    return Ok(Value::Null);
                }
                ("POST", "report") => {
                    let said = axum::body::to_bytes(req.into_body(), readings::REPORT_MAX_BYTES)
                        .await
                        .map_err(|_| ApiError::new(413, "too_large", "a report is small"))?;
                    let signed = |name| header_of(&headers, name).unwrap_or_default();
                    let (time, signature) = (
                        signed(readings::TIME_HEADER),
                        signed(readings::SIGNATURE_HEADER),
                    );
                    desk.check(&time, &signature, &said, now_ms)?;
                    return readings::report(&db, id, &said, &request_id_of(&headers), now_ms)
                        .await;
                }
                _ => return Err(ApiError::not_found("no such route")),
            }
        }
        let auth = header_of(&headers, header::AUTHORIZATION.as_str());
        let caller = authenticate(&db, auth.as_deref(), dev).await?;
        let request_id = request_id_of(&headers);
        let writer = Writer {
            db: &db,
            caller: &caller,
            request_id: &request_id,
            now_ms,
        };
        // What people are typing on the page is part of it for the agent that starts on it now, and for
        // a change that somebody accepts.
        if let ("POST", ["", id, "ask" | "builds"] | ["", id, "comments", _, "accept"]) =
            (method.as_str(), parts.as_slice())
        {
            live::ask_room(&env, id, live::FLUSH).await;
        }
        let answer = match (method.as_str(), parts.as_slice()) {
            ("GET", [""]) if flag(&query, "deleted") => trash::list(&db, &caller).await,
            ("GET", [""]) => super::list(&db, &caller, cursor(&query)?).await,
            ("POST", [""]) => {
                ok = StatusCode::CREATED;
                let key = header_of(&headers, "idempotency-key");
                let page = body(req, READ_LIMIT, too_large).await?;
                writer.create(key.as_deref(), &page).await
            }
            ("GET", ["", id]) => super::get(&db, &caller, id).await,
            ("GET", ["", id, "versions"]) => {
                super::versions(&db, &caller, id, cursor(&query)?).await
            }
            ("POST", ["", id, "versions"]) => {
                let page = body(req, READ_LIMIT, too_large).await?;
                match writer.save(id, &page).await? {
                    Saved::Kept(idea) => Ok(idea),
                    Saved::Refused(answer) => {
                        ok = StatusCode::CONFLICT;
                        Ok(answer)
                    }
                }
            }
            ("GET", ["", id, "ask"]) => ask::state(&db, &caller, id).await,
            ("POST", ["", id, "ask"]) => {
                ok = StatusCode::ACCEPTED;
                let key = header_of(&headers, "idempotency-key");
                let question = body(req, READ_LIMIT, too_large).await?;
                let threads = ThreadDo(&env);
                // Files are fetched where the agent is. A cloud workspace reaches one address of this
                // hub, written down when it is made, so it is always the same one.
                let origin = match env.var(readings::HUB_VAR).map(|url| url.to_string()) {
                    Ok(url) if !url.trim().is_empty() => {
                        url.trim().trim_end_matches('/').to_owned()
                    }
                    _ => origin_of(&uri)?,
                };
                let there: Uri = origin.parse().map_err(|_| {
                    ApiError::internal(format!("{} is not an address", readings::HUB_VAR))
                })?;
                let links = || {
                    let key = header_of(&headers, FILE_KEY_HEADER).unwrap_or_default();
                    files::Links::new(&key, origin.clone(), now_ms)
                };
                let clouds = cloud::Starter {
                    db: &db,
                    machines: &DoControl { env: &env },
                    open: |object: String| WorkspaceDoBinding::new(&env, object),
                    caller: &caller,
                    limits: limits(&env),
                    host: there.host().unwrap_or_default(),
                    now_ms: u64::try_from(now_ms).unwrap_or_default(),
                    request_id: &request_id,
                };
                writer
                    .ask(&threads, &clouds, links, id, key.as_deref(), &question)
                    .await
            }
            ("GET", ["", id, "builds"]) => builds::list(&db, &caller, id).await,
            ("POST", ["", id, "builds"]) => {
                ok = StatusCode::CREATED;
                let what = body_if_any(req, READ_LIMIT, too_large).await?;
                writer.build(id, &what.unwrap_or_default()).await
            }
            ("GET", ["", id, "comments"]) => comments::list(&db, &caller, id).await,
            ("POST", ["", id, "comments"]) => {
                ok = StatusCode::CREATED;
                let key = header_of(&headers, "idempotency-key");
                let said = body(req, READ_LIMIT, too_large).await?;
                writer.comment(id, key.as_deref(), &said).await
            }
            ("POST", ["", id, "comments", comment_id, "state"]) => {
                let what = body(req, READ_LIMIT, too_large).await?;
                writer.settle_comment(id, comment_id, &what).await
            }
            ("POST", ["", id, "comments", comment_id, "accept"]) => {
                writer.accept(id, comment_id).await
            }
            ("DELETE", ["", id, "comments", comment_id]) => {
                writer.delete_comment(id, comment_id).await
            }
            ("GET", ["", id, "detours"]) => detours::list(&db, &caller, id).await,
            ("POST", ["", id, "detours"]) => {
                ok = StatusCode::CREATED;
                let key = header_of(&headers, "idempotency-key");
                let page = body(req, READ_LIMIT, too_large).await?;
                writer.go_off(id, key.as_deref(), None, &page).await
            }
            ("POST", ["", id, "detour"]) => {
                let what = body(req, READ_LIMIT, too_large).await?;
                writer.settle(id, &what).await
            }
            ("POST", ["", id, "detour", "back"]) => {
                let what = body(req, READ_LIMIT, too_large).await?;
                writer.bring_back(id, None, &what).await
            }
            ("GET", ["", id, "talks"]) => talks::list(&db, &caller, id).await,
            ("POST", ["", id, "talks"]) => {
                ok = StatusCode::CREATED;
                let key = header_of(&headers, "idempotency-key");
                let talk = body(req, TALK_READ_LIMIT, talks::too_large).await?;
                writer.add_talk(id, key.as_deref(), &talk).await
            }
            ("GET", ["", id, "talks", talk_id]) => moments::talk(&db, &caller, id, talk_id).await,
            ("DELETE", ["", id, "talks", talk_id]) => writer.delete_talk(id, talk_id).await,
            ("GET", ["", id, "files"]) => {
                let mut all = files::list(&db, &caller, &links()?, id).await?;
                all["reader"] = desk.is_some().into();
                all["arriving"] = uploads::arriving(&db, &caller, id).await?;
                Ok(all)
            }
            ("POST", ["", id, "files"]) => {
                ok = StatusCode::CREATED;
                let key = header_of(&headers, "idempotency-key");
                let mime = header_of(&headers, header::CONTENT_TYPE.as_str()).unwrap_or_default();
                let fields = parse_query(&query);
                let name = fields.iter().find(|(field, _)| field == "name");
                let limit = usize::try_from(MAX_BYTES).unwrap_or(usize::MAX);
                let bytes = axum::body::to_bytes(req.into_body(), limit)
                    .await
                    .map_err(|_| files::too_large())?;
                let file = files::Upload {
                    name: name.map(|(_, name)| name.as_str()).unwrap_or_default(),
                    mime_type: &mime,
                    bytes: Vec::from(bytes),
                };
                let blobs = bucket(&env)?;
                writer
                    .add_file(&blobs, &links()?, id, key.as_deref(), file)
                    .await
            }
            ("POST", ["", id, "uploads"]) => {
                ok = StatusCode::CREATED;
                let key = header_of(&headers, "idempotency-key");
                let file = body(req, READ_LIMIT, too_large).await?;
                writer
                    .start_upload(&links()?, id, key.as_deref(), &file)
                    .await
            }
            ("PUT", ["", id, "uploads", upload_id]) => {
                let fields = parse_query(&query);
                let at = fields.iter().find(|(field, _)| field == "at");
                let at = at.and_then(|(_, at)| at.parse().ok()).ok_or_else(|| {
                    ApiError::invalid_request("at must say where in the file these bytes go")
                })?;
                let limit = usize::try_from(uploads::PART_BYTES).unwrap_or(usize::MAX);
                let bytes = axum::body::to_bytes(req.into_body(), limit)
                    .await
                    .map_err(|_| ApiError::new(413, "too_large", "send at most part_size bytes"))?;
                let blobs = bucket(&env)?;
                writer
                    .add_bytes(&blobs, id, upload_id, at, Vec::from(bytes))
                    .await
            }
            ("POST", ["", id, "uploads", upload_id, "finish"]) => {
                let blobs = bucket(&env)?;
                let last = body_if_any(req, READ_LIMIT, too_large)
                    .await?
                    .unwrap_or_default();
                writer
                    .finish_upload(&blobs, &links()?, id, upload_id, &last)
                    .await
            }
            ("DELETE", ["", id, "uploads", upload_id]) => {
                let blobs = bucket(&env)?;
                writer.drop_upload(&blobs, id, upload_id).await
            }
            ("GET", ["", id, "files", file_id]) => {
                files::file(&db, &caller, &links()?, id, file_id).await
            }
            ("DELETE", ["", id, "files", file_id]) => match flag(&query, "for_good") {
                true => {
                    let blobs = bucket(&env)?;
                    writer.delete_file_for_good(&blobs, id, file_id).await
                }
                false => writer.delete_file(id, file_id).await,
            },
            ("POST", ["", id, "files", file_id, "read"]) => {
                ok = StatusCode::ACCEPTED;
                let at = (*id, *file_id);
                writer
                    .read_file(desk.as_ref(), &readings_net::Reader, &links()?, at)
                    .await
            }
            ("POST", ["", id, "files", file_id, "restore"]) => {
                writer.restore_file(&links()?, id, file_id).await
            }
            ("GET", ["", id, "thoughts"]) => thoughts::list(&db, &caller, id).await,
            ("POST", ["", id, "thoughts"]) => {
                ok = StatusCode::CREATED;
                let picked = body(req, READ_LIMIT, too_large).await?;
                writer.mark_thought(id, &picked).await
            }
            ("DELETE", ["", id, "thoughts", thought_id]) => {
                writer.delete_thought(id, thought_id).await
            }
            ("DELETE", ["", id, "talks", talk_id, "thoughts"]) => {
                writer.clear_thoughts(id, talk_id).await
            }
            ("GET", ["", id, "sketches"]) => sketches::list(&db, &caller, id, &address()).await,
            ("DELETE", ["", id, "sketches", sketch_id]) => {
                writer.delete_sketch(id, sketch_id).await
            }
            ("POST", ["", id, "sketches", sketch_id, "open"]) => {
                let version = body(req, READ_LIMIT, too_large).await?;
                let version = version.get("version").and_then(Value::as_i64);
                let at = (*id, *sketch_id);
                sketch_passes::open(&db, &caller, at, version, &address(), now_ms).await
            }
            ("POST", ["", id, "sketches", sketch_id, "link"]) => {
                let shown = body_if_any(req, READ_LIMIT, too_large).await?;
                let version = shown.as_ref().and_then(|shown| shown.get("version"));
                writer
                    .sketch_link(id, sketch_id, (true, version), &address())
                    .await
            }
            ("DELETE", ["", id, "sketches", sketch_id, "link"]) => {
                writer
                    .sketch_link(id, sketch_id, (false, None), &address())
                    .await
            }
            ("DELETE", ["", id]) if flag(&query, "for_good") => writer.delete_for_good(id).await,
            ("DELETE", ["", id]) => writer.delete(id).await,
            ("POST", ["", id, "restore"]) => writer.restore(id).await,
            ("DELETE", ["", id, "versions", version_id]) => {
                writer.delete_version(id, version_id).await
            }
            ("GET", ["", id, "versions", version_id]) => {
                super::version(&db, &caller, id, version_id).await
            }
            _ => Err(ApiError::new(
                405,
                "method_not_allowed",
                format!("{path} does not take {method}"),
            )),
        };
        // Whoever writes on the page sees at once what was saved past them, or that the idea is gone.
        if let (
            "POST" | "DELETE",
            ["", id] | ["", id, "versions", ..] | ["", id, "comments", _, "accept"],
        ) = (method.as_str(), parts.as_slice())
            && !id.is_empty()
            && answer.is_ok()
        {
            live::ask_room(&env, id, live::LOOK).await;
        }
        answer
    }
    .await;
    match content {
        Some(content) => content,
        None => respond(result, ok),
    }
}
