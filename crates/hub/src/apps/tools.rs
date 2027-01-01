//! The tool an agent shows its app with. It is there for a task that runs in a cloud workspace and is
//! about no idea: whoever answers questions about an idea builds nothing.

use serde_json::{Value, json};

use super::failed;
use super::folder::{self, Shell};
use super::views::{self, Showing};
use crate::attachments::store::Blobs;
use crate::auth::Principal;
use crate::db::{Db, DbError, Role, opt_text, text};
use crate::threads::ApiError;
use crate::workspace_do::credential::sandbox_machine_id;

/// The machines of cloud workspaces (`sandbox_machine_id`).
const CLOUD: &str = "mch_ws_";

/// Whether a task runs in a cloud workspace: what the hub asks before it offers the tool.
pub async fn in_cloud(db: &impl Db, thread_id: &str) -> Result<bool, DbError> {
    let sql = "SELECT machine_id FROM thread_hosts WHERE thread_id = ?";
    let rows = db.query(sql, &[thread_id.into()]).await?;
    Ok(rows.iter().any(|row| {
        row["machine_id"]
            .as_str()
            .is_some_and(|id| id.starts_with(CLOUD))
    }))
}

/// What a task may show: from which workspace, and for whom.
#[derive(Debug, Clone)]
pub struct Grant {
    pub thread_id: String,
    pub workspace_id: String,
    /// The workspace's repos, as its row has them.
    pub repos: Option<String>,
    pub person: Principal,
}

/// The workspace a task of `org_id` runs in, and its owner, unless they left.
pub async fn grant(db: &impl Db, org_id: &str, thread_id: &str) -> Result<Grant, ApiError> {
    let none = || ApiError::not_found("this task runs in no cloud workspace of yours");
    let sql = "SELECT machine_id FROM thread_hosts WHERE thread_id = ? AND org_id = ?";
    let rows = db
        .query(sql, &[thread_id.into(), org_id.into()])
        .await
        .map_err(failed)?;
    let machine = rows.first().ok_or_else(none)?;
    let machine = text(machine, "machine_id").map_err(failed)?;
    let sql = "SELECT w.id, w.repos, w.owner_user_id, m.role, u.display_name FROM workspaces w \
         JOIN members m ON m.org_id = w.org_id AND m.user_id = w.owner_user_id \
         JOIN users u ON u.id = w.owner_user_id \
         WHERE w.org_id = ? AND w.kind = 'cloud' AND w.archived_at IS NULL";
    let rows = db.query(sql, &[org_id.into()]).await.map_err(failed)?;
    let row = rows
        .iter()
        .find(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| sandbox_machine_id(org_id, id) == machine)
        })
        .ok_or_else(none)?;
    let field = |name: &str| text(row, name).map_err(failed);
    let role = field("role")?;
    let role = role
        .parse::<Role>()
        .map_err(|_| ApiError::internal(format!("apps: no role named {role}")))?;
    Ok(Grant {
        thread_id: thread_id.to_owned(),
        workspace_id: field("id")?,
        repos: opt_text(row, "repos").map_err(failed)?,
        person: Principal {
            user_id: field("owner_user_id")?,
            device_id: String::new(),
            org_id: org_id.to_owned(),
            role,
            display_name: field("display_name")?,
            session_id: None,
        },
    })
}

/// The `tools/list` entries of a task in a cloud workspace.
pub fn definitions() -> Value {
    json!([{
        "name": "app_show",
        "title": "Show the app",
        "description": "Show the person the web app you built, before anything goes live. Build it \
            first, then give the folder the build writes to: plain web files with an index.html at its \
            top (scripts, styles, pictures and WebAssembly are fine). Laelaps copies the files as they \
            are now, and the person opens them with \"Open the app\" in this task; only people signed \
            in to their Laelaps can. Use it whenever you finish or change an app that runs in a \
            browser, and call it again after a change: what they have is a copy. The app runs \
            shut off: it can't call other sites, and what it stores in the browser is gone when it is \
            closed. Link its own files by relative paths (./app.js). An app that keeps something, or in \
            which people share something, has a server of its own: give that as `server`. An app without \
            one is simpler, so only then.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "folder": {
                    "type": "string",
                    "description": "The folder of the built app: a path from /workspace, or a whole one."
                },
                "title": {
                    "type": "string",
                    "description": "What the app is called, in a few words."
                },
                "server": {
                    "type": "string",
                    "description": "Only for an app with a server of its own: the folder that Cloudflare's \
                        worker-build writes to (build), with index.js and its .wasm at its top. The server \
                        is a Rust crate on workers-rs with one Durable Object class named App, which \
                        answers what the page asks under /api/ (fetch(\"/api/notes\")); every other \
                        address is a file of the app. App keeps things in its own SQLite storage, one for \
                        the whole app, new with each version you show. It gets no env, no keys and no \
                        network; cookies, redirects, WebSockets and alarms don't work, and a request holds \
                        1 MB. To build it here, Cargo.toml pins two crates with = to what is on this \
                        computer, since newer ones don't fit it: worker to the version that \
                        `worker-build --version` says and wasm-bindgen to the one that \
                        `wasm-bindgen --version` says (wasm-bindgen = \"=0.2.129\", not \"0.2.129\"). \
                        Under [package.metadata.wasm-pack.profile.release] it has wasm-opt = false, \
                        since that tool can't be downloaded. Live, such an app opens only for \
                        the people who sign in, at the root of its address, with a store that stays from \
                        version to version: change its tables only so that what is in them still fits."
                }
            },
            "required": ["folder"],
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false }
    }])
}

/// One call of the tool; `None` for a tool of another name.
pub async fn call(
    db: &impl Db,
    blobs: &impl Blobs,
    shell: &impl Shell,
    grant: &Grant,
    (name, args, agent): (&str, &Value, Option<&str>),
    now_ms: i64,
) -> Result<Option<String>, ApiError> {
    if name != "app_show" {
        return Ok(None);
    }
    let known = args.as_object().is_some_and(|args| {
        args.keys()
            .all(|key| ["folder", "title", "server"].contains(&key.as_str()))
    });
    let folder = args["folder"].as_str().filter(|_| known);
    let folder = folder.ok_or_else(|| {
        ApiError::invalid_request(
            "app_show takes folder, a path, title, a few words, and server, a path",
        )
    })?;
    let mut app = folder::read(shell, folder, folder::ROOT).await?;
    match &args["server"] {
        Value::Null => {}
        Value::String(server) => {
            app.server = folder::read_server(shell, server, folder::ROOT).await?;
        }
        _ => return Err(ApiError::invalid_request("server is a path")),
    }
    let has_server = !app.server.is_empty();
    let away = outside(&app);
    let place = views::place(grant.repos.as_deref(), &app.place, &grant.thread_id);
    let (count, bytes) = (
        app.files.len(),
        app.files.iter().map(|file| file.bytes.len()).sum::<usize>(),
    );
    let title: String = args["title"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(views::TITLE_MAX)
        .collect();
    let on = Showing {
        thread_id: &grant.thread_id,
        person: &grant.person,
        agent,
        place: &place,
        title: if title.is_empty() { "The app" } else { &title },
        now_ms,
    };
    let number = views::show(db, blobs, &on, app).await?;
    let mut words = format!(
        "Shown: it is version {number}, {count} files, {} KB. The person opens it with \"Open the app\" in \
         this task; you have no address to give. Say in a line or two what they can try in it.",
        bytes.div_ceil(1024)
    );
    if has_server {
        words.push_str(
            " Its server runs with it, and what they save stays in this version. Live, it opens only for \
             the people who sign in, and starts with an empty store of its own.",
        );
    }
    if !away.is_empty() {
        words.push_str(&format!(
            " It loads files from other sites, which it can't reach there: {}. Put them in the app \
             itself, and show it again.",
            away.join(", ")
        ));
    }
    Ok(Some(words))
}

/// The other sites its pages load scripts, styles or pictures from, a few of them.
fn outside(app: &folder::App) -> Vec<String> {
    let mut sites: Vec<String> = Vec::new();
    let pages = app.files.iter().filter(|file| file.path.ends_with(".html"));
    for page in pages {
        let Ok(text) = std::str::from_utf8(&page.bytes) else {
            continue;
        };
        for start in [
            "src=\"https://",
            "src='https://",
            "<link href=\"https://",
            "stylesheet\" href=\"https://",
        ] {
            for after in text.split(start).skip(1) {
                let host: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || ".-:".contains(*c))
                    .take(80)
                    .collect();
                if !host.is_empty() && !sites.contains(&host) && sites.len() < 5 {
                    sites.push(host);
                }
            }
        }
    }
    sites
}
