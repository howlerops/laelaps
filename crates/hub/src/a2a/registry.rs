//! The A2A edge in (M2-004, PLAN §1.2, §4.2): the org's registry of agents.
//!
//! An agent is `local` (a harness on one of the org's devices), `managed` (a runner the hub
//! launches, M4-007) or `byo` (an outside A2A agent, by URL). Only `byo` agents have a URL; the
//! other two reach the hub through their tunnel and skip the URL checks.
//!
//! A `byo` agent's URL goes through `a2a_edge::client::registry`: https, a public host (every
//! address it resolves to, by DNS-over-HTTPS in the Worker), redirects checked again, size and
//! time limits. Its card is fetched at add and on refresh, with the cache headers respected
//! (a refresh inside `max-age` keeps the card; an ETag is sent back) and its JWS verified when it
//! is signed: the key comes from the card's own origin, and the first key that signs it is pinned.
//!
//! Routes (admin unless said): `GET /v1/agents` (member), `POST /v1/agents` (`agent.create`),
//! `DELETE /v1/agents/{id}` (`agent.delete`), `POST /v1/agents/{id}/refresh` (`agent.refresh`).

use a2a_edge::client::registry::{
    CardFetch, CardRequest, FetchedCard, Limits, Net, RegistryError, UrlPolicy, check_url,
    fetch_card,
};
use serde_json::{Value, json};

use super::{MAX_AGENTS_PER_ORG, bad, checked_name, db_error, opt_int};
use crate::agents::relay::{Relay, covering};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::policy::OrgPolicy;
use crate::auth::token::new_id;
use crate::db::{Db, Param, Row, opt_text, text};
use crate::threads::ApiError;

/// Whether `path` is a registry route (`/v1/agents…`).
pub fn is_registry_path(path: &str) -> bool {
    let path = path.trim_matches('/');
    path == "v1/agents" || path.starts_with("v1/agents/")
}

fn refused(error: &RegistryError) -> ApiError {
    ApiError::new(error.status(), error.code(), error.to_string())
}

const COLUMNS: &str = "id, kind, name, url, device_id, relay_machine_id, card_json, card_url, \
     card_etag, card_fetched_at_ms, card_expires_at_ms, card_kid, card_alg, created_at, updated_at";

fn view(row: &Row) -> Result<Value, ApiError> {
    let card = opt_text(row, "card_json")
        .map_err(db_error)?
        .and_then(|card| serde_json::from_str::<Value>(&card).ok());
    let kid = opt_text(row, "card_kid").map_err(db_error)?;
    let signed_by =
        kid.map(|kid| json!({ "kid": kid, "alg": opt_text(row, "card_alg").ok().flatten() }));
    Ok(json!({
        "id": text(row, "id").map_err(db_error)?,
        "kind": text(row, "kind").map_err(db_error)?,
        "name": text(row, "name").map_err(db_error)?,
        "url": opt_text(row, "url").map_err(db_error)?,
        "device_id": opt_text(row, "device_id").map_err(db_error)?,
        "relay_machine_id": opt_text(row, "relay_machine_id").map_err(db_error)?,
        "card": card,
        "card_url": opt_text(row, "card_url").map_err(db_error)?,
        "card_fetched_at_ms": opt_int(row, "card_fetched_at_ms"),
        "card_expires_at_ms": opt_int(row, "card_expires_at_ms"),
        "signed_by": signed_by,
        "created_at": text(row, "created_at").map_err(db_error)?,
        "updated_at": text(row, "updated_at").map_err(db_error)?,
    }))
}

async fn row(db: &impl Db, caller: &Principal, id: &str) -> Result<Row, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM agents WHERE id = ? AND org_id = ?"),
            &[id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    rows.into_iter()
        .next()
        .ok_or_else(|| ApiError::not_found(format!("no agent {id}")))
}

/// Runs one gated registry route. `policy` (UrlPolicy) allows loopback in dev runs only.
#[allow(clippy::too_many_arguments)]
pub async fn handle(
    db: &impl Db,
    net: &impl Net,
    relay: &impl Relay,
    urls: &UrlPolicy,
    caller: &Principal,
    policy: &OrgPolicy,
    method: &str,
    path: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let target = policy.target.as_deref().unwrap_or_default();
    let refresh = path.trim_matches('/').ends_with("/refresh");
    match (method, policy.target.is_some(), refresh) {
        ("GET", false, _) => Ok((200, list(db, caller).await?)),
        ("POST", false, _) => create(db, net, relay, urls, caller, body, now_ms, request_id).await,
        ("DELETE", true, _) => Ok((200, delete(db, caller, target, request_id).await?)),
        ("POST", true, true) => {
            let answer = refresh_card(
                db, net, relay, urls, caller, target, body, now_ms, request_id,
            );
            Ok((200, answer.await?))
        }
        _ => Err(ApiError::not_found(format!("no route for {method} {path}"))),
    }
}

async fn list(db: &impl Db, caller: &Principal) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM agents WHERE org_id = ? ORDER BY name, id"),
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let agents = rows.iter().map(view).collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "agents": agents }))
}

/// When a card fetched at `now_ms` with this `max-age` goes stale.
fn expires_at(now_ms: i64, max_age_s: u64) -> i64 {
    let age_ms = i64::try_from(max_age_s)
        .unwrap_or(i64::MAX)
        .saturating_mul(1000);
    now_ms.saturating_add(age_ms)
}

/// The card columns a fetch sets, in `store_card`'s order.
fn card_params(card: &FetchedCard, now_ms: i64) -> Vec<Param> {
    let expires = expires_at(now_ms, card.cache.max_age_s);
    vec![
        card.card.to_string().into(),
        card.url.as_str().into(),
        Param::opt(card.etag.clone()),
        now_ms.into(),
        expires.into(),
    ]
}

#[allow(clippy::too_many_arguments)]
async fn create(
    db: &impl Db,
    net: &impl Net,
    relay: &impl Relay,
    urls: &UrlPolicy,
    caller: &Principal,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let Some(object) = body.as_object() else {
        return Err(bad("the body is a JSON object"));
    };
    if let Some(field) = object.keys().find(|k| {
        !matches!(
            k.as_str(),
            "kind" | "name" | "url" | "device_id" | "via_machine_id"
        )
    }) {
        return Err(bad(format!("unknown field {field}")));
    }
    let field = |name: &str| object.get(name).and_then(Value::as_str);
    let kind = field("kind").unwrap_or_default();
    if !matches!(kind, "local" | "managed" | "byo") {
        return Err(bad("kind is local, managed or byo"));
    }
    let name = checked_name(field("name").unwrap_or_default())?;
    let url = field("url");
    let device_id = field("device_id");
    match (kind, url) {
        ("byo", None) => return Err(bad("a byo agent needs a url")),
        ("local" | "managed", Some(_)) => {
            return Err(bad(
                "only byo agents have a url: local and managed agents use their tunnel",
            ));
        }
        _ => {}
    }
    if device_id.is_some() && kind != "local" {
        return Err(bad("only local agents have a device_id"));
    }
    let via = field("via_machine_id");
    if via.is_some() && kind != "byo" {
        return Err(bad("only byo agents are relayed through a machine"));
    }
    if let Some(device) = device_id {
        let found = db
            .query(
                "SELECT id FROM devices WHERE id = ? AND org_id = ?",
                &[device.into(), caller.org_id.as_str().into()],
            )
            .await
            .map_err(db_error)?;
        if found.is_empty() {
            return Err(ApiError::not_found(format!("no device {device}")));
        }
    }
    let count = db
        .query(
            "SELECT COUNT(*) AS n FROM agents WHERE org_id = ?",
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    if count.first().and_then(|r| opt_int(r, "n")).unwrap_or(0) >= MAX_AGENTS_PER_ORG {
        return Err(ApiError::new(
            409,
            "limit_reached",
            format!("an org keeps at most {MAX_AGENTS_PER_ORG} agents"),
        ));
    }
    // A byo agent's URL is checked, and its card fetched and verified, before anything is kept.
    // A relayed one (M2B-018) only at or under a URL its machine lists, and through it.
    let (url, fetched, relayed) = match (url, via) {
        (Some(raw), None) => {
            let (url, card) = first_card(net, urls, raw).await?;
            (Some(url), Some(card), None)
        }
        (Some(raw), Some(machine)) => {
            crate::machines::owner::guard(db, caller, machine).await?;
            let listed = covering(db, &caller.org_id, machine, raw).await?;
            let policy = UrlPolicy::relayed(listed.clone());
            let net = relay.net(machine);
            let (url, card) = first_card(&net, &policy, raw).await?;
            (Some(url), Some(card), Some(listed))
        }
        (None, _) => (None, None, None),
    };
    let id = new_id("agt")?;
    let inserted = db
        .execute(
            "INSERT OR IGNORE INTO agents (id, org_id, kind, name, url, device_id, \
             relay_machine_id) VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                id.as_str().into(),
                caller.org_id.as_str().into(),
                kind.into(),
                name.into(),
                Param::opt(url.clone()),
                Param::opt(device_id),
                Param::opt(via),
            ],
        )
        .await
        .map_err(db_error)?;
    if inserted == 0 {
        return Err(ApiError::new(
            409,
            "conflict",
            format!("an agent named {name} exists"),
        ));
    }
    if let Some(card) = &fetched {
        store_card(db, &id, card, now_ms).await?;
    }
    let signature = fetched.as_ref().and_then(|card| card.signature.as_ref());
    audit::record(
        db,
        &Event::by(
            caller,
            "agent.create",
            "agent",
            &id,
            request_id,
            json!({
                "kind": kind,
                "name": name,
                "url": url,
                "kid": signature.map(|s| s.kid.as_str()),
                "relay_machine_id": via,
                "relayed": relayed,
            }),
        ),
    )
    .await?;
    let row = row(db, caller, &id).await?;
    Ok((201, json!({ "agent": view(&row)? })))
}

/// A new byo agent's URL checked, and its card fetched and verified.
async fn first_card(
    net: &impl Net,
    urls: &UrlPolicy,
    raw: &str,
) -> Result<(String, FetchedCard), ApiError> {
    let checked = check_url(raw, urls).map_err(|error| refused(&error))?;
    let request = CardRequest {
        url: checked.url.as_str(),
        etag: None,
        pinned_kid: None,
    };
    match fetch_card(net, &request, urls, &Limits::default()).await {
        Ok(CardFetch::Fresh(card)) => Ok((checked.url.to_string(), *card)),
        Ok(CardFetch::NotModified { .. }) => Err(ApiError::new(
            502,
            "fetch_failed",
            "a 304 with no ETag sent",
        )),
        Err(error) => Err(refused(&error)),
    }
}

/// Keeps a fetched card; a signed one pins its key when none is pinned yet.
async fn store_card(
    db: &impl Db,
    id: &str,
    card: &FetchedCard,
    now_ms: i64,
) -> Result<(), ApiError> {
    let mut params = card_params(card, now_ms);
    let (kid, alg) = card
        .signature
        .as_ref()
        .map_or((None, None), |s| (Some(s.kid.clone()), Some(s.alg.clone())));
    params.push(Param::opt(kid));
    params.push(Param::opt(alg));
    params.push(id.into());
    db.execute(
        "UPDATE agents SET card_json = ?, card_url = ?, card_etag = ?, card_fetched_at_ms = ?, \
         card_expires_at_ms = ?, card_kid = COALESCE(card_kid, ?), \
         card_alg = COALESCE(card_alg, ?), \
         updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        &params,
    )
    .await
    .map_err(db_error)?;
    Ok(())
}

async fn delete(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    let row = row(db, caller, id).await?;
    db.execute(
        "DELETE FROM agents WHERE id = ? AND org_id = ?",
        &[id.into(), caller.org_id.as_str().into()],
    )
    .await
    .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "agent.delete",
            "agent",
            id,
            request_id,
            json!({ "kind": text(&row, "kind").ok(), "name": text(&row, "name").ok() }),
        ),
    )
    .await?;
    Ok(json!({ "deleted": id }))
}

/// Fetches a byo agent's card again: inside its `max-age` the kept card stands (unless
/// `{"force": true}`); otherwise the URL is checked again, the ETag sent back, and a signed card
/// must still be signed by the pinned key.
#[allow(clippy::too_many_arguments)]
async fn refresh_card(
    db: &impl Db,
    net: &impl Net,
    relay: &impl Relay,
    urls: &UrlPolicy,
    caller: &Principal,
    id: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<Value, ApiError> {
    let force = match body {
        Value::Null => false,
        Value::Object(object) => {
            if let Some(field) = object.keys().find(|k| k.as_str() != "force") {
                return Err(bad(format!("unknown field {field}")));
            }
            match object.get("force") {
                None => false,
                Some(Value::Bool(force)) => *force,
                Some(_) => return Err(bad("force is true or false")),
            }
        }
        _ => return Err(bad("the body is a JSON object")),
    };
    let row = row(db, caller, id).await?;
    let Some(url) = opt_text(&row, "url").map_err(db_error)? else {
        return Err(bad(
            "only byo agents have a card to fetch: local and managed agents use their tunnel",
        ));
    };
    let fresh_until = opt_int(&row, "card_expires_at_ms").unwrap_or(0);
    if !force && now_ms < fresh_until {
        return Ok(json!({ "agent": view(&row)?, "fetched": false, "changed": false }));
    }
    let etag = opt_text(&row, "card_etag").map_err(db_error)?;
    let pinned = opt_text(&row, "card_kid").map_err(db_error)?;
    let request = CardRequest {
        url: &url,
        // A 304 is only taken when a card is kept.
        etag: etag
            .as_deref()
            .filter(|_| row.get("card_json").is_some_and(|c| !c.is_null())),
        pinned_kid: pinned.as_deref(),
    };
    // A relayed agent is fetched through its machine, if the machine still lists its URL.
    let answer = match opt_text(&row, "relay_machine_id").map_err(db_error)? {
        None => fetch_card(net, &request, urls, &Limits::default()).await,
        Some(machine) => {
            let listed = covering(db, &caller.org_id, &machine, &url).await?;
            let policy = UrlPolicy::relayed(listed);
            let net = relay.net(&machine);
            fetch_card(&net, &request, &policy, &Limits::default()).await
        }
    }
    .map_err(|error| refused(&error))?;
    let changed = match &answer {
        CardFetch::NotModified { cache } => {
            let expires = expires_at(now_ms, cache.max_age_s);
            db.execute(
                "UPDATE agents SET card_fetched_at_ms = ?, card_expires_at_ms = ?, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
                &[now_ms.into(), expires.into(), id.into()],
            )
            .await
            .map_err(db_error)?;
            false
        }
        CardFetch::Fresh(card) => {
            let before = opt_text(&row, "card_json").ok().flatten();
            store_card(db, id, card, now_ms).await?;
            before.as_deref() != Some(card.card.to_string().as_str())
        }
    };
    let kid = match &answer {
        CardFetch::Fresh(card) => card.signature.as_ref().map(|s| s.kid.clone()),
        CardFetch::NotModified { .. } => pinned,
    };
    audit::record(
        db,
        &Event::by(
            caller,
            "agent.refresh",
            "agent",
            id,
            request_id,
            json!({ "changed": changed, "kid": kid }),
        ),
    )
    .await?;
    let row = self::row(db, caller, id).await?;
    Ok(json!({ "agent": view(&row)?, "fetched": true, "changed": changed }))
}
