//! `session_config` (tunnel.md §3.5): the thread's ACP session mode and one config option.
//!
//! The bridge checks both ids against what the session advertises (its `session/new`,
//! `session/load` or `session/resume` response, kept current by the agent's own updates). An
//! unknown mode or option, or a value the option does not take, is refused with
//! `command_result{invalid}` before any ACP call. A valid change is sent at once. It reaches the
//! hub as the agent's `current_mode_update` / `config_option_update`, which the mapper turns into
//! `StateDelta{session}`.
//!
//! A picked mode decides at once whether the bridge still answers the agent's permission questions
//! itself, and every pick is kept for the sessions attached later (see [`super::picks`]). A mode
//! looser than the machine's local mode is refused.
//!
//! The session's `StateSnapshot{session}` is emitted when this process first attaches the session
//! (see [`Bridge::session_snapshot`]) from the response, if the agent advertised modes or config options.

use std::sync::Arc;

use protocol::acp::{
    NewSessionResponse, SessionConfigId, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionValue, SessionConfigSelectOptions, SessionConfigValueId, SessionId,
    SessionModeId,
};
use protocol::mapping::acp_turn::AcpTurnMapper;
use protocol::tunnel::CommandErrorCode;
use protocol::turn_event::Envelope;
use serde_json::{Value, json};

use super::ids::SharedIds;
use super::io::{CommandSource, EventSink};
use super::picks::{self, ASKS, NO_QUESTIONS, Picks};
use super::{Bridge, BridgeError, ThreadState};
use crate::acp::reattach::ReattachError;

impl<S: EventSink, C: CommandSource> Bridge<S, C> {
    /// Applies a `session_config` command. `config` is the option id and its JSON value.
    pub(super) async fn session_config(
        &mut self,
        key: &str,
        thread_id: &str,
        mode_id: Option<String>,
        config: Option<(String, Value)>,
    ) -> Result<(), BridgeError> {
        if mode_id.is_none() && config.is_none() {
            return self
                .reject(
                    key,
                    CommandErrorCode::Invalid,
                    "session_config sets neither a mode nor a config option",
                )
                .await;
        }
        let session = match self.config_session(thread_id).await? {
            Ok(session) => session,
            Err((code, message)) => return self.reject(key, code, message).await,
        };

        // Everything is checked before the first ACP call, so a refused command changes nothing.
        let advertised = self.client.advertised(&session).unwrap_or_default();
        let options: &[SessionConfigOption] = advertised.config_options.as_deref().unwrap_or(&[]);
        let mut mode = mode_id;
        // The mode told as a config option: the same change, under the same rules.
        let mut config = config;
        if let Some((id, value)) = &config
            && let Some(option) = options.iter().find(|option| &*option.id.0 == id.as_str())
            && picks::is_mode(option)
            && let Value::String(picked) = value
        {
            if advertised.modes.is_some() {
                mode = mode.or_else(|| Some(picked.clone()));
                config = None;
            } else if picked == NO_QUESTIONS && mode.is_none() {
                // The bridge answers, so the agent has to go on asking.
                mode = Some(picked.clone());
                config = None;
            } else if !self.allows_mode(thread_id, picked) {
                let message = not_allowed(picked);
                return self.reject(key, CommandErrorCode::Invalid, message).await;
            }
        }
        if let Some(mode) = &mode {
            // The bridge's own mode needs nothing of the agent, nor does going back to asking
            // with an agent that has no modes.
            let known = mode == NO_QUESTIONS
                || advertised.modes.as_ref().map_or(mode == ASKS, |modes| {
                    modes
                        .available_modes
                        .iter()
                        .any(|available| &*available.id.0 == mode.as_str())
                });
            if !known {
                return self
                    .reject(
                        key,
                        CommandErrorCode::Invalid,
                        format!("unknown mode `{mode}`"),
                    )
                    .await;
            }
            if !self.allows_mode(thread_id, mode) {
                let message = not_allowed(mode);
                return self.reject(key, CommandErrorCode::Invalid, message).await;
            }
        }
        let config = match config {
            Some((id, value)) => {
                let Some(option) = options.iter().find(|option| &*option.id.0 == id.as_str())
                else {
                    return self
                        .reject(
                            key,
                            CommandErrorCode::Invalid,
                            format!("unknown config option `{id}`"),
                        )
                        .await;
                };
                match config_value(option, &value) {
                    Ok(set) => Some((id, value, set, picks::is_mode(option))),
                    Err(message) => {
                        return self.reject(key, CommandErrorCode::Invalid, message).await;
                    }
                }
            }
            None => None,
        };

        if let Some(mode) = mode
            && let Err(message) = self.pick_mode(thread_id, &session, mode).await?
        {
            return self.reject(key, CommandErrorCode::Invalid, message).await;
        }
        if let Some((id, value, set, is_mode)) = config {
            // Kept first when it is the mode: a session made to ask must ask after a restart too.
            let before = self.picks_of(thread_id);
            let mut picks = before.clone();
            if is_mode {
                picks.mode = value.as_str().map(str::to_owned);
            }
            picks.set_option(&id, value);
            if let Err(message) = self.keep_picks(thread_id, picks) {
                return self.reject(key, CommandErrorCode::Invalid, message).await;
            }
            if let Err(error) = self
                .client
                .set_config_option(&session, SessionConfigId::from(id), set)
                .await
            {
                if let Err(message) = self.keep_picks(thread_id, before) {
                    tracing::warn!("a refused pick stays kept: {message}");
                }
                return self
                    .reject(
                        key,
                        CommandErrorCode::Invalid,
                        format!("session/set_config_option failed: {error}"),
                    )
                    .await;
            }
        }
        Ok(())
    }

    /// Whether the machine lets a remote command put a session in `mode`.
    fn allows_mode(&mut self, thread_id: &str, mode: &str) -> bool {
        let home = self.picks_of(thread_id).home;
        may_pick(self.config.allowed_modes.as_deref(), home.as_deref(), mode)
    }

    /// What was picked for `thread_id`'s session, here or before a restart. A kept mode the
    /// machine no longer allows is left out.
    fn picks_of(&mut self, thread_id: &str) -> Picks {
        if let Some(picks) = self.picks.get(thread_id) {
            return picks.clone();
        }
        let file = self.config.picks_file.as_deref();
        let mut picks = file.and_then(Picks::load).unwrap_or_default();
        let (allowed, home) = (self.config.allowed_modes.as_deref(), picks.home.as_deref());
        picks.mode = picks.mode.filter(|mode| may_pick(allowed, home, mode));
        self.picks.insert(thread_id.to_owned(), picks.clone());
        picks
    }

    /// Keeps `picks` for the thread, in the file first. `Err` leaves the earlier ones.
    fn keep_picks(&mut self, thread_id: &str, picks: Picks) -> Result<(), String> {
        if let Some(file) = &self.config.picks_file {
            picks
                .save(file)
                .map_err(|error| format!("the pick could not be kept: {error}"))?;
        }
        self.picks.insert(thread_id.to_owned(), picks);
        Ok(())
    }

    /// Whether the bridge answers the permission questions of `thread_id`'s agent itself: as the
    /// machine started it, until a person picks a mode.
    pub(super) fn answers_itself(&mut self, thread_id: &str) -> bool {
        match self.picks_of(thread_id).mode {
            Some(mode) => mode == NO_QUESTIONS,
            None => self.config.auto_approve,
        }
    }

    /// Puts the running session in `mode`. The inner `Err` is why it could not; the session is
    /// then as it was.
    async fn pick_mode(
        &mut self,
        thread_id: &str,
        session: &SessionId,
        mode: String,
    ) -> Result<Result<(), String>, BridgeError> {
        let before = self.picks_of(thread_id);
        let answered = self.answers_itself(thread_id);
        let picks = Picks {
            mode: Some(mode.clone()),
            ..before.clone()
        };
        // Until the agent has taken the mode, the stricter of the two holds: a session that is
        // made to ask asks from here on, and one that is to go without questions still asks.
        let answers = mode == NO_QUESTIONS;
        if !answers && let Err(message) = self.keep_picks(thread_id, picks.clone()) {
            return Ok(Err(message));
        }
        if let Err(message) = self.tell_mode(thread_id, session, &mode).await {
            if !answers && let Err(error) = self.keep_picks(thread_id, before) {
                tracing::warn!("a refused mode stays kept: {error}");
            }
            return Ok(Err(message));
        }
        if answers && let Err(message) = self.keep_picks(thread_id, picks) {
            return Ok(Err(message));
        }
        self.moded.insert(session.0.to_string());
        if answered || answers {
            // The agent may report nothing (it was in this mode all along), so the change is told
            // here; its own report, if one comes, then changes nothing.
            self.drain_updates().await?;
            let update = json!({
                "sessionId": session,
                "update": { "sessionUpdate": "current_mode_update", "currentModeId": mode },
            });
            self.on_update(update).await?;
        }
        Ok(Ok(()))
    }

    /// `session/set_mode` for `mode`: an agent the bridge answers for is put in the mode it asks
    /// in. Nothing is sent when the agent does not have that mode.
    async fn tell_mode(
        &mut self,
        thread_id: &str,
        session: &SessionId,
        mode: &str,
    ) -> Result<(), String> {
        let told = if mode == NO_QUESTIONS {
            self.asking_mode(thread_id)
        } else {
            mode.to_owned()
        };
        if !self.has_mode(session, &told) {
            return Ok(());
        }
        self.client
            .set_mode(session, SessionModeId::from(told))
            .await
            .map_err(|error| format!("session/set_mode failed: {error}"))
    }

    /// The mode `thread_id`'s agent asks in: the one it began in when it has none called so.
    fn asking_mode(&mut self, thread_id: &str) -> String {
        let home = self.picks_of(thread_id).home;
        home.unwrap_or_else(|| ASKS.to_owned())
    }

    fn has_mode(&self, session: &SessionId, mode: &str) -> bool {
        self.client
            .advertised(session)
            .and_then(|advertised| advertised.modes)
            .is_some_and(|modes| {
                modes
                    .available_modes
                    .iter()
                    .any(|available| &*available.id.0 == mode)
            })
    }

    /// Makes an agent's report of its mode or options say what holds here (see [`picks`]).
    pub(super) fn show_settings(&mut self, thread_id: &str, params: &mut Value) {
        let Some(update) = params.get_mut("update") else {
            return;
        };
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("current_mode_update") if self.answers_itself(thread_id) => {
                update["currentModeId"] = json!(NO_QUESTIONS);
            }
            Some("config_option_update") => {
                let has_modes = self
                    .threads
                    .get(thread_id)
                    .and_then(|thread| thread.session.as_ref())
                    .and_then(|session| self.client.advertised(session))
                    .is_some_and(|advertised| advertised.modes.is_some());
                if has_modes
                    && let Some(options) = update
                        .get_mut("configOptions")
                        .and_then(Value::as_array_mut)
                {
                    options.retain(|o| o["category"] != "mode" && o["id"] != "mode");
                }
            }
            _ => {}
        }
    }

    /// The session of a known thread. A session this process has not attached yet (the thread
    /// is idle after a restart) is attached now. `Err` is the `command_result` to send.
    async fn config_session(
        &mut self,
        thread_id: &str,
    ) -> Result<Result<SessionId, (CommandErrorCode, String)>, BridgeError> {
        if let Some(session) = self
            .threads
            .get(thread_id)
            .and_then(|thread| thread.session.clone())
        {
            return Ok(Ok(session));
        }
        let known = self.threads.contains_key(thread_id) || self.store.thread(thread_id)?.is_some();
        if !known {
            return Ok(Err((
                CommandErrorCode::UnknownThread,
                format!("unknown thread {thread_id}"),
            )));
        }
        let (harness, cwd) = self.thread_defaults(thread_id, None, None)?;
        if let Some(error) = self.ensure_agent().await? {
            return Ok(Err((
                CommandErrorCode::Invalid,
                format!("could not start the agent: {error}"),
            )));
        }
        let mcp_servers = self.mcp_servers_for(thread_id);
        let attached = match self
            .reattacher
            .attach(&self.client, thread_id, &harness, &cwd, &mcp_servers)
            .await
        {
            Ok(attached) => attached,
            Err(ReattachError::Store(error)) => return Err(error.into()),
            Err(error) => {
                return Ok(Err((
                    CommandErrorCode::Invalid,
                    format!("could not attach the session: {error}"),
                )));
            }
        };
        let session = attached.session;
        let ids = Arc::clone(&self.ids);
        self.threads
            .entry(thread_id.to_owned())
            .or_insert_with(|| ThreadState {
                harness: harness.clone(),
                cwd: cwd.clone(),
                mapper: AcpTurnMapper::new(thread_id.to_owned(), SharedIds(ids)),
                session: None,
                task: None,
            });
        self.by_session
            .insert(session.0.to_string(), thread_id.to_owned());
        if let Some(thread) = self.threads.get_mut(thread_id) {
            thread.session = Some(session.clone());
        }
        if let Some(response) = attached.response {
            let snapshot = self.session_snapshot(thread_id, response);
            self.emit(thread_id, snapshot).await?;
        }
        if let Err(message) = self.apply_initial_mode(thread_id, &session).await {
            return Ok(Err((CommandErrorCode::Invalid, message)));
        }
        Ok(Ok(session))
    }

    /// Puts a freshly attached session in the mode and options a person picked for the thread,
    /// else in [`Config::initial_mode`]. `Err` is why the mode could not be set; an option the
    /// agent no longer takes (a model that went away) is left at the agent's own.
    pub(super) async fn apply_initial_mode(
        &mut self,
        thread_id: &str,
        session: &SessionId,
    ) -> Result<(), String> {
        if self.moded.contains(&*session.0) {
            return Ok(());
        }
        let picks = self.picks_of(thread_id);
        let answers = self.answers_itself(thread_id);
        if let Some(mode) = picks
            .mode
            .clone()
            .or_else(|| self.config.initial_mode.clone())
        {
            let asks = self.asking_mode(thread_id);
            let told = if mode == NO_QUESTIONS && picks.mode.is_some() {
                &asks
            } else {
                &mode
            };
            // M4-014a: a mode the agent does not have is nothing to it while its questions are
            // answered anyway, and asking is what an agent without modes does.
            let known = self.has_mode(session, told);
            if !known && !answers && told != ASKS {
                return Err(format!(
                    "the agent does not offer the permission mode `{told}`"
                ));
            }
            if known {
                self.client
                    .set_mode(session, SessionModeId::from(told.to_owned()))
                    .await
                    .map_err(|error| {
                        format!("could not set the permission mode `{told}`: {error}")
                    })?;
            }
        }
        for (id, value) in picks.options {
            let advertised = self.client.advertised(session).unwrap_or_default();
            let options = advertised.config_options.unwrap_or_default();
            let set = options
                .iter()
                .find(|option| &*option.id.0 == id.as_str())
                .ok_or_else(|| format!("no config option `{id}` any more"))
                .and_then(|option| config_value(option, &value));
            let set = match set {
                Ok(set) => {
                    let id = SessionConfigId::from(id);
                    let set = self.client.set_config_option(session, id, set).await;
                    set.map_err(|error| error.to_string())
                }
                Err(message) => Err(message),
            };
            if let Err(message) = set {
                tracing::warn!("a picked option was left out: {message}");
            }
        }
        self.moded.insert(session.0.to_string());
        Ok(())
    }

    /// The `StateSnapshot{session}` of what the agent answered to `session/new`, `session/resume`
    /// or `session/load` (§4.6), or nothing when it advertised neither modes nor config options.
    /// Without a snapshot the mapper makes one at the session's first update, so the snapshot
    /// still comes before any delta.
    pub(super) fn session_snapshot(
        &mut self,
        thread_id: &str,
        mut response: NewSessionResponse,
    ) -> Vec<Envelope> {
        let answers = self.answers_itself(thread_id);
        let mut picks = self.picks_of(thread_id);
        if let Some(modes) = &response.modes
            && picks.home.is_none()
            && picks.mode.is_none()
            && !modes.available_modes.iter().any(|m| &*m.id.0 == ASKS)
        {
            picks.home = Some(modes.current_mode_id.0.to_string());
            if let Err(message) = self.keep_picks(thread_id, picks.clone()) {
                tracing::warn!("the mode the session began in is not kept: {message}");
            }
        }
        let (allowed, home) = (self.config.allowed_modes.as_deref(), picks.home.as_deref());
        picks::show_session(&mut response, |mode| may_pick(allowed, home, mode), answers);
        if response.modes.is_none() && response.config_options.is_none() {
            return Vec::new();
        }
        let ts = self.ts();
        match self.threads.get_mut(thread_id) {
            Some(thread) => thread.mapper.on_session_new(&response, &ts),
            None => Vec::new(),
        }
    }
}

/// Whether a session may be put in `mode` where `allowed` are the machine's modes (all when
/// `None`) and `home` is the one its agent began in.
fn may_pick(allowed: Option<&[String]>, home: Option<&str>, mode: &str) -> bool {
    home == Some(mode) || allowed.is_none_or(|allowed| allowed.iter().any(|known| known == mode))
}

/// Why a mode the machine's local mode does not allow is refused.
fn not_allowed(mode: &str) -> String {
    format!("this machine does not allow the mode `{mode}` from here")
}

/// The ACP value for `value` of `option`: a boolean for a boolean option, a listed value id for
/// a select option. `Err` is the reason the value does not fit.
fn config_value(
    option: &SessionConfigOption,
    value: &Value,
) -> Result<SessionConfigOptionValue, String> {
    match (&option.kind, value) {
        (SessionConfigKind::Boolean(_), Value::Bool(flag)) => {
            Ok(SessionConfigOptionValue::boolean(*flag))
        }
        (SessionConfigKind::Select(select), Value::String(text))
            if select_values(&select.options)
                .iter()
                .any(|known| &*known.0 == text.as_str()) =>
        {
            Ok(SessionConfigOptionValue::value_id(text.clone()))
        }
        (SessionConfigKind::Select(_), Value::String(text)) => Err(format!(
            "`{text}` is not a value of config option `{}`",
            option.id.0
        )),
        _ => Err(format!(
            "the value does not fit config option `{}`",
            option.id.0
        )),
    }
}

/// Every value id a select option lists, grouped or not.
fn select_values(options: &SessionConfigSelectOptions) -> Vec<&SessionConfigValueId> {
    match options {
        SessionConfigSelectOptions::Ungrouped(options) => {
            options.iter().map(|option| &option.value).collect()
        }
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter().map(|option| &option.value))
            .collect(),
        // The schema marks the enum non-exhaustive; an unknown shape lists nothing.
        _ => Vec::new(),
    }
}
