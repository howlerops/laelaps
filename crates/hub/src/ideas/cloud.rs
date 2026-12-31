//! IDEA-035: the cloud workspace a person's questions about ideas are answered in when none of
//! their computers is to (client-api.md §5.21).
//!
//! It is an ordinary cloud workspace ([`crate::workspaces`]) of the person's own, one for all their
//! ideas, made by their first question there with a copy of their sign-in. It has no repository:
//! a task in the cloud asks nobody before it acts, so there is nothing in it but Teumi, and it
//! reaches nothing but Teumi's models and this hub. It sleeps when nobody asks, and the next
//! question wakes it (`workspace_do::credential::wake_for_message`).

use std::future::Future;

use serde_json::{Map, Value, json};

use super::failed;
use crate::auth::{Principal, token::new_id};
use crate::db::{Db, Role, int, opt_text, text};
use crate::threads::ApiError;
use crate::workspace_do::credential::{
    SandboxMachines, sandbox_machine_id, wake_runner, workspace_object,
};
use crate::workspace_do::{LoginKinds, StatusRequest, WorkspaceControl, WorkspaceState};
use crate::workspaces::create::{CLAUDE_CODE_PRESET, OPENAI_PRESET, create_with};
use crate::workspaces::{Created, Limits, login, start, stop};

/// What a question names as its computer (`machine_id`) to be answered in the cloud.
pub const CLOUD: &str = "cloud";
/// What it is called where people see workspaces; a second one is "Ideas 2".
const NAME: &str = "Ideas";

/// How long one question may be making or starting the workspace before another may try: longer than
/// a start takes, for a request that was cut off half way.
const BUSY_MS: u64 = 120_000;

/// A person's workspace for ideas, unless it was archived.
#[derive(Debug, Clone, PartialEq)]
pub struct Cloud {
    pub workspace_id: String,
    pub machine_id: String,
    /// Started, and awake or asleep; not one that waits for room or was stopped.
    pub running: bool,
    /// Conversations from before then are over: it was started over, with nothing of them.
    pub since_ms: i64,
    /// Whose sign-in it copies each time it starts.
    login_from: Option<String>,
    /// It was made with the ChatGPT sign-in there, too.
    chatgpt: bool,
    /// Some question has the turn to make or start it until then; one that was cut off never gave it
    /// back. 0: nobody has.
    busy_until_ms: i64,
}

/// The caller's workspace for ideas, if they have one.
pub async fn mine(db: &impl Db, caller: &Principal) -> Result<Option<Cloud>, ApiError> {
    let sql = "SELECT w.id, w.run_state, w.login_from, w.borrows_chatgpt, c.since_ms, c.busy_until_ms FROM idea_clouds c JOIN workspaces w \
         ON w.id = c.workspace_id AND w.org_id = c.org_id AND w.owner_user_id = c.user_id \
         AND w.kind = 'cloud' AND w.status = 'active' WHERE c.org_id = ? AND c.user_id = ?";
    let who = [
        caller.org_id.as_str().into(),
        caller.user_id.as_str().into(),
    ];
    let rows = db.query(sql, &who).await.map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let workspace_id = text(row, "id").map_err(failed)?;
    Ok(Some(Cloud {
        machine_id: sandbox_machine_id(&caller.org_id, &workspace_id),
        running: opt_text(row, "run_state").map_err(failed)?.as_deref() == Some("running"),
        since_ms: int(row, "since_ms").map_err(failed)?,
        login_from: opt_text(row, "login_from").map_err(failed)?,
        chatgpt: login::flag(row.get("borrows_chatgpt")),
        busy_until_ms: int(row, "busy_until_ms").map_err(failed)?,
        workspace_id,
    }))
}

/// What a question says about the workspace it may have to make.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wants {
    /// The caller's workspace whose sign-in it copies.
    login_from: Option<String>,
    /// Teumi's test model, which needs no sign-in and uses no plan (M7-017).
    test_model: bool,
    /// The machine of the workspace that a new one is to replace: its sign-in ended, or it is too
    /// old. Sent again once that is done, it replaces nothing.
    replaces: Option<String>,
    /// It did not answer: one that is not connected is woken, or started over when it runs already.
    restart: bool,
}

impl Wants {
    pub fn read(body: &Map<String, Value>) -> Result<Self, ApiError> {
        Ok(Self {
            login_from: login::parse(body.get("login_from"))?,
            test_model: body.get("test_model").and_then(Value::as_bool) == Some(true),
            replaces: body
                .get("replaces")
                .and_then(Value::as_str)
                .map(str::to_owned),
            restart: body.get("restart").and_then(Value::as_bool) == Some(true),
        })
    }
}

/// Where cloud workspaces run: the Worker's, a stand-in in tests.
pub trait Clouds {
    /// Has the caller's workspace for ideas started, and answers its machine. One that sleeps
    /// counts: what is sent to it wakes it.
    fn up(&self, wants: &Wants) -> impl Future<Output = Result<String, ApiError>>;
}

/// The workspaces of `caller`, reached with `open` by the name of their object.
pub struct Starter<'a, D, M, F> {
    pub db: &'a D,
    pub machines: &'a M,
    pub open: F,
    pub caller: &'a Principal,
    pub limits: Limits,
    /// This hub as the workspace reaches it, for the files that go with a question.
    pub host: &'a str,
    pub now_ms: u64,
    pub request_id: &'a str,
}

/// A turn that is over for everybody, and still says that a start may have been cut off.
const CUT_OFF: i64 = 1;

/// How long one that was started has to connect before it may be started over.
const SETTLED_MS: i64 = 60_000;

fn starting() -> ApiError {
    ApiError::new(
        409,
        "cloud_starting",
        "your cloud computer is still starting; ask again in half a minute",
    )
}

impl<D, M, W, F> Clouds for Starter<'_, D, M, F>
where
    D: Db,
    M: SandboxMachines,
    W: WorkspaceControl,
    F: Fn(String) -> W,
{
    async fn up(&self, wants: &Wants) -> Result<String, ApiError> {
        // Also for one that is there: it wakes only for someone who may start it.
        self.caller.require(Role::Admin)?;
        let mut cut_off = false;
        if let Some(cloud) = mine(self.db, self.caller).await? {
            if cloud.busy_until_ms > self.now() {
                // It may look started already, and that start can still fail, or have been cut off:
                // what is sent there now could stay unanswered.
                return Err(starting());
            }
            cut_off = cloud.busy_until_ms != 0;
            if self.ready(&cloud, wants, cut_off).await? {
                if cut_off {
                    self.leave(cloud.busy_until_ms, 0).await?;
                }
                return Ok(cloud.machine_id);
            }
        }
        let until = self.take().await?;
        let up = self.bring(wants, cut_off, until).await;
        // Whether its machine was ever started is still not known then: the next question looks again.
        let unsure = cut_off && up.is_err();
        self.leave(until, if unsure { CUT_OFF } else { 0 }).await?;
        up
    }
}

impl<D, M, W, F> Starter<'_, D, M, F>
where
    D: Db,
    M: SandboxMachines,
    W: WorkspaceControl,
    F: Fn(String) -> W,
{
    fn workspace(&self, id: &str) -> W {
        (self.open)(workspace_object(&self.caller.org_id, id))
    }

    fn now(&self) -> i64 {
        i64::try_from(self.now_ms).unwrap_or_default()
    }

    /// Whether what is sent to its machine gets there, or wakes it. A container that stopped on its own
    /// sleeps, by what its workspace says of it, and wakes the same way.
    async fn ready(&self, cloud: &Cloud, wants: &Wants, cut_off: bool) -> Result<bool, ApiError> {
        if !cloud.running || wants.replaces.as_ref() == Some(&cloud.machine_id) {
            return Ok(false);
        }
        // Its machine may be written down and never have been started.
        if cut_off && !self.there(cloud).await? {
            return Ok(false);
        }
        let sql = "SELECT presence FROM machines WHERE id = ? AND revoked_at IS NULL";
        let machine = [cloud.machine_id.as_str().into()];
        let rows = self.db.query(sql, &machine).await.map_err(failed)?;
        let Some(machine) = rows.first() else {
            return Ok(false);
        };
        if !wants.restart || text(machine, "presence").map_err(failed)? == "online" {
            return Ok(true);
        }
        // One that was started or woken just now is on its way: asked twice, it starts over once.
        let recent = |at: i64| self.now() - at < SETTLED_MS;
        if recent(cloud.since_ms) {
            return Ok(true);
        }
        let workspace = self.workspace(&cloud.workspace_id);
        let status = workspace.status(StatusRequest {}).await.map_err(|error| {
            ApiError::new(error.code.http_status(), error.code.as_str(), error.message)
        })?;
        // Without a time it is waking right now.
        let started = |at: Option<u64>| at.is_none_or(|at| recent(at as i64));
        Ok(status.state == WorkspaceState::Running && started(status.started_at))
    }

    async fn there(&self, cloud: &Cloud) -> Result<bool, ApiError> {
        let workspace = self.workspace(&cloud.workspace_id);
        workspace.there().await.map_err(|error| {
            ApiError::new(error.code.http_status(), error.code.as_str(), error.message)
        })
    }

    /// Of a person's questions at the same moment, one makes or starts their workspace.
    async fn take(&self) -> Result<i64, ApiError> {
        let now = self.now();
        let until = now + BUSY_MS as i64;
        let sql = "INSERT INTO idea_clouds (org_id, user_id, busy_until_ms) VALUES (?1, ?2, ?3) \
             ON CONFLICT (org_id, user_id) DO UPDATE SET busy_until_ms = ?3 WHERE busy_until_ms <= ?4";
        let params = [
            self.caller.org_id.as_str().into(),
            self.caller.user_id.as_str().into(),
            until.into(),
            now.into(),
        ];
        match self.db.execute(sql, &params).await.map_err(failed)? {
            0 => Err(starting()),
            _ => Ok(until),
        }
    }

    async fn leave(&self, until: i64, now: i64) -> Result<(), ApiError> {
        let sql = "UPDATE idea_clouds SET busy_until_ms = ? \
             WHERE org_id = ? AND user_id = ? AND busy_until_ms = ?";
        let params = [
            now.into(),
            self.caller.org_id.as_str().into(),
            self.caller.user_id.as_str().into(),
            until.into(),
        ];
        self.db.execute(sql, &params).await.map_err(failed)?;
        Ok(())
    }

    async fn bring(&self, wants: &Wants, cut_off: bool, until: i64) -> Result<String, ApiError> {
        let Some(cloud) = mine(self.db, self.caller).await? else {
            let logins = self.logins(wants).await?;
            return self.make(wants, logins, until).await;
        };
        if self.ready(&cloud, wants, cut_off).await? {
            return Ok(cloud.machine_id);
        }
        if wants.replaces.as_ref() == Some(&cloud.machine_id) {
            return self.replace(&cloud, wants, until).await;
        }
        if cloud.running {
            // Its wake failed, or its start was cut off: it counts as running, with no machine.
            let workspace = self.workspace(&cloud.workspace_id);
            let woken = wake_runner(
                self.db,
                self.machines,
                &workspace,
                self.caller,
                &cloud.workspace_id,
                self.now_ms,
                self.request_id,
            )
            .await;
            match woken {
                Ok(_) => return Ok(cloud.machine_id),
                Err(error) if error.code != "invalid_state" => return Err(error),
                // Not asleep either: started over.
                Err(_) => self.stop(&cloud, false).await?,
            }
        }
        // Asked before it starts: `start` puts it in the line for room first, where it would stay.
        if let Some(source) = &cloud.login_from
            && let Err(error) = login::owned_source(self.db, self.caller, source).await
        {
            // The workspace its sign-in came from is gone: another takes its place.
            return match wants.login_from {
                Some(_) => self.replace(&cloud, wants, until).await,
                None => Err(ApiError::new(409, "invalid_state", error.message)),
            };
        }
        match self.again(&cloud).await {
            Err(error) if error.code == "invalid_state" => {
                let now = mine(self.db, self.caller).await?;
                if now.is_some_and(|now| now.running) {
                    // Somebody started it from its own page meanwhile.
                    return Err(starting());
                }
                if wants.login_from.is_none() {
                    return Err(error);
                }
                // Stopped, it holds nothing to lose. One with the sign-ins there are now takes its place
                // when those are others than it was made with, or when it runs although it is written
                // down as stopped. Otherwise a new one would be refused the same way: it waits.
                let kinds = self.logins(wants).await?;
                let others = cloud.login_from != wants.login_from
                    || kinds.is_some_and(|kinds| kinds.chatgpt != cloud.chatgpt);
                if others || self.there(&cloud).await? {
                    return self.replace(&cloud, wants, until).await;
                }
                Err(error)
            }
            started => started,
        }
    }

    async fn replace(&self, cloud: &Cloud, wants: &Wants, until: i64) -> Result<String, ApiError> {
        // Nothing is given up before there is a sign-in for the next one.
        let logins = self.logins(wants).await?;
        self.stop(cloud, true).await?;
        self.make(wants, logins, until).await
    }

    /// Starts one that was stopped. It starts empty: what its agent knew of a conversation is gone.
    async fn again(&self, cloud: &Cloud) -> Result<String, ApiError> {
        let sql = "UPDATE idea_clouds SET since_ms = ? WHERE org_id = ? AND user_id = ?";
        let params = [
            self.now().into(),
            self.caller.org_id.as_str().into(),
            self.caller.user_id.as_str().into(),
        ];
        self.db.execute(sql, &params).await.map_err(failed)?;
        let created = start(
            self.db,
            self.machines,
            &self.workspace(&cloud.workspace_id),
            self.caller,
            &cloud.workspace_id,
            self.limits,
            None,
            self.now_ms,
            self.request_id,
        )
        .await?;
        self.started(&created, cloud).await
    }

    /// The machine of a workspace that started. One that waits for room is no place to ask, and does
    /// not stay in the line: the others behind it would wait for a question nobody may ask again.
    async fn started(&self, created: &Created, cloud: &Cloud) -> Result<String, ApiError> {
        match created {
            Created::Started(_) => Ok(cloud.machine_id.clone()),
            Created::Queued { .. } => {
                self.stop(cloud, false).await?;
                Err(ApiError::new(
                    429,
                    "cloud_full",
                    "there is no room for another cloud computer right now",
                ))
            }
        }
    }

    async fn stop(&self, cloud: &Cloud, archive: bool) -> Result<(), ApiError> {
        stop(
            self.db,
            self.machines,
            &self.workspace(&cloud.workspace_id),
            self.caller,
            &cloud.workspace_id,
            archive,
            self.request_id,
        )
        .await
        .map(drop)
    }

    /// The sign-in a new one copies, which is there and the caller's; none for a test.
    async fn logins(&self, wants: &Wants) -> Result<Option<LoginKinds>, ApiError> {
        if wants.test_model {
            return Ok(None);
        }
        let none = || {
            ApiError::new(
                409,
                "no_sign_in",
                "sign in to Claude or ChatGPT first, for Teumi to answer in the cloud",
            )
        };
        let source = wants.login_from.as_ref().ok_or_else(none)?;
        // One made for ideas holds a copy itself, and may be the one that is about to go.
        let sql = "SELECT 1 AS n FROM idea_clouds WHERE workspace_id = ?";
        let copies = self.db.query(sql, &[source.as_str().into()]).await;
        if !copies.map_err(failed)?.is_empty() {
            return Err(none());
        }
        login::owned_source(self.db, self.caller, source).await?;
        let kinds = login::require_logins(&self.workspace(source), Some(super::ask::AGENT)).await?;
        Ok(Some(kinds))
    }

    async fn make(
        &self,
        wants: &Wants,
        logins: Option<LoginKinds>,
        until: i64,
    ) -> Result<String, ApiError> {
        let id = new_id("ws")?;
        let chatgpt = logins.as_ref().is_some_and(|kinds| kinds.chatgpt);
        // Written down before it is made, so that none is ever made that nobody finds again; and only
        // by who still has the turn.
        let sql = "UPDATE idea_clouds SET workspace_id = ?, since_ms = ? \
             WHERE org_id = ? AND user_id = ? AND busy_until_ms = ?";
        let params = [
            id.as_str().into(),
            self.now().into(),
            self.caller.org_id.as_str().into(),
            self.caller.user_id.as_str().into(),
            until.into(),
        ];
        if self.db.execute(sql, &params).await.map_err(failed)? == 0 {
            return Err(starting());
        }
        let mut body = json!({
            "egress": [CLAUDE_CODE_PRESET, OPENAI_PRESET, self.host],
            "test_model": wants.test_model,
        });
        if logins.is_some() {
            body["login_from"] = json!(wants.login_from);
            // The settings of another workspace can name servers and rules meant for code.
            body["copy_setup"] = json!(false);
        }
        let workspace = self.workspace(&id);
        let mut tries = 0;
        let created = loop {
            body["name"] = json!(self.name().await?);
            let made = create_with(
                self.db,
                self.machines,
                &workspace,
                self.caller,
                &body,
                self.limits,
                crate::credentials::Sources::default(),
                &id,
                self.now_ms,
                self.request_id,
                logins,
            )
            .await;
            tries += 1;
            match made {
                // Somebody else's was given that name a moment ago.
                Err(error) if error.code == "conflict" && tries < 3 => {}
                made => break made?,
            }
        };
        let cloud = Cloud {
            machine_id: sandbox_machine_id(&self.caller.org_id, &id),
            workspace_id: id,
            running: true,
            since_ms: self.now(),
            login_from: wants.login_from.clone(),
            chatgpt,
            busy_until_ms: until,
        };
        self.started(&created, &cloud).await
    }

    /// A name that no workspace of the org has: names are never used twice, archived ones too.
    async fn name(&self) -> Result<String, ApiError> {
        let sql = "SELECT name FROM workspaces WHERE org_id = ? AND name LIKE ?";
        let like = format!("{NAME}%");
        let rows = self
            .db
            .query(
                sql,
                &[self.caller.org_id.as_str().into(), like.as_str().into()],
            )
            .await
            .map_err(failed)?;
        let taken = |name: &str| rows.iter().any(|row| row.get("name") == Some(&json!(name)));
        Ok((1..)
            .map(|n| match n {
                1 => NAME.to_owned(),
                n => format!("{NAME} {n}"),
            })
            .find(|name| !taken(name))
            .unwrap_or_else(|| NAME.to_owned()))
    }
}
