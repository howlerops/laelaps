//! Interrupts: opening one for an agent request, and answering it from an `approval` command.
//!
//! `session/request_permission` becomes `Interrupt{approval}`; the elicitation module does the
//! same for `elicitation/create`. [`Bridge::approve`] resolves either kind, using the outcome
//! table of tunnel.md §3.5. An answer that does not fit the interrupt's kind answers the agent
//! `cancelled` and is reported `invalid`. A second answer, or one after cancel or expiry, finds
//! no open interrupt and is reported `unknown_interrupt` (the hub maps it to 409).

use protocol::acp::{
    CreateElicitationResponse, ElicitationAction, PermissionOptionKind, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
};
use protocol::tunnel::{CommandErrorCode, Outcome};
use serde_json::Value;
use tokio::sync::oneshot;

use super::elicitation::elicitation_response;
use super::io::{CommandSource, EventSink};
use super::{Bridge, BridgeError, PendingApproval};
use crate::acp::reattach::rfc3339;
use crate::store::{InterruptKind, PendingInterrupt};

/// An interrupt just registered: its ids and deadline.
pub(super) struct Opened {
    pub thread_id: String,
    pub interrupt_id: String,
    pub expires_at_ms: u64,
}

/// The answer a no-questions workspace gives a permission request itself (M4-014a): its allow
/// option, once before always (so nothing is remembered past this request). `None` when it has
/// none: the request is then asked as usual.
pub fn auto_answer(request: &RequestPermissionRequest) -> Option<RequestPermissionResponse> {
    // M4-014e: a write to an agent instruction file is always the person's to allow, even with
    // no questions: it steers every later run in the repo.
    if instruction_write(request).is_some() {
        return None;
    }
    let pick = |kind: PermissionOptionKind| {
        request
            .options
            .iter()
            .find(|option| option.kind == kind)
            .map(|option| option.option_id.clone())
    };
    let option = pick(PermissionOptionKind::AllowOnce)
        .or_else(|| pick(PermissionOptionKind::AllowAlways))?;
    Some(RequestPermissionResponse::new(
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option)),
    ))
}

/// The file names that steer an agent in a repo (M4-014e): a write to one is asked even in a
/// no-questions workspace. Compared without case.
pub const INSTRUCTION_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// The instruction file `request` would write, if any (M4-014e): a path in the tool call's
/// locations, or in its input under a path-like key, whose file name is one of
/// [`INSTRUCTION_FILES`]. A read, search, fetch or think never counts. A shell command that
/// writes one is not seen here: the agent's own rules are the guard there.
pub fn instruction_write(request: &RequestPermissionRequest) -> Option<String> {
    // Teumi 0.1.19+ marks its question itself, with the file it would write.
    if let Some(marked) = request
        .meta
        .as_ref()
        .and_then(|meta| meta.get(crate::acp::client::INSTRUCTION_WRITE_KEY))
    {
        return Some(
            marked
                .get("path")
                .or_else(|| marked.get("file"))
                .and_then(Value::as_str)
                .unwrap_or("an instruction file")
                .to_owned(),
        );
    }
    let call = serde_json::to_value(&request.tool_call).ok()?;
    if matches!(
        call.get("kind").and_then(Value::as_str),
        Some("read" | "search" | "fetch" | "think")
    ) {
        return None;
    }
    let mut paths: Vec<String> = call
        .get("locations")
        .and_then(Value::as_array)
        .map(|locations| {
            locations
                .iter()
                .filter_map(|l| l.get("path").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if let Some(input) = call.get("rawInput").and_then(Value::as_object) {
        for key in [
            "path",
            "file_path",
            "filePath",
            "notebook_path",
            "target",
            "destination",
            "new_path",
        ] {
            if let Some(path) = input.get(key).and_then(Value::as_str) {
                paths.push(path.to_owned());
            }
        }
    }
    paths.into_iter().find(|path| {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        INSTRUCTION_FILES
            .iter()
            .any(|file| name.eq_ignore_ascii_case(file))
    })
}

/// How long past its own deadline an agent's question stays open here: Teumi withdraws an
/// unanswered instruction-file question after `timeoutMs` (its no), and the run goes on. The
/// bridge's own expiry, which ends the task, waits a minute longer so that withdrawal comes first.
const AFTER_AGENT_WAIT_MS: u64 = 60_000;

/// The agent's own wait for an answer, plus [`AFTER_AGENT_WAIT_MS`], from Teumi's marker.
fn agent_wait_ms(request: &Value) -> Option<u64> {
    request
        .get("_meta")?
        .get(crate::acp::client::INSTRUCTION_WRITE_KEY)?
        .get("timeoutMs")?
        .as_u64()
        .map(|wait| wait.saturating_add(AFTER_AGENT_WAIT_MS))
}

/// What `outcome` means to a permission request: `None` when it does not fit.
fn permission_response(outcome: &Outcome) -> Option<RequestPermissionResponse> {
    let outcome = match outcome {
        Outcome::Selected { option_id } => {
            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option_id.clone()))
        }
        Outcome::Cancelled => RequestPermissionOutcome::Cancelled,
        Outcome::Submitted { .. } | Outcome::Declined => return None,
    };
    Some(RequestPermissionResponse::new(outcome))
}

impl<S: EventSink, C: CommandSource> Bridge<S, C> {
    /// Registers an interrupt for the running task of `session`: stored with its deadline and
    /// tracked until it is answered, cancelled or expires. `None` when no task is running (the
    /// caller then drops its reply, which answers the agent `cancelled`).
    pub(super) fn open_interrupt(
        &mut self,
        session: &str,
        kind: InterruptKind,
        request: Value,
        reply: oneshot::Sender<RequestPermissionResponse>,
    ) -> Result<Option<Opened>, BridgeError> {
        let thread_id = self.by_session.get(session).cloned();
        let task = thread_id
            .as_ref()
            .and_then(|id| self.threads.get(id))
            .and_then(|thread| thread.mapper.task_id().map(str::to_owned));
        let (Some(thread_id), Some(task_id)) = (thread_id, task) else {
            tracing::warn!(%session, "interrupt request outside a running task; cancelled");
            return Ok(None);
        };
        let interrupt_id = self.ids.next_id("int_");
        let ttl = u64::try_from(self.config.approval_ttl.as_millis()).unwrap_or(u64::MAX);
        let expires_at_ms = self
            .now_ms()
            .saturating_add(ttl.max(agent_wait_ms(&request).unwrap_or(0)));
        self.store.save_interrupt(&PendingInterrupt {
            interrupt_id: interrupt_id.clone(),
            thread_id: thread_id.clone(),
            task_id: task_id.clone(),
            kind,
            request,
            expires_at_ms,
        })?;
        self.approvals.insert(
            interrupt_id.clone(),
            PendingApproval {
                thread_id: thread_id.clone(),
                task_id,
                reply,
                expires_at_ms,
                permission: kind == InterruptKind::Approval,
                instruction: None,
            },
        );
        Ok(Some(Opened {
            thread_id,
            interrupt_id,
            expires_at_ms,
        }))
    }

    /// `session/request_permission`: `Interrupt{approval}` + `RunFinished{interrupt}`.
    pub(super) async fn on_permission(
        &mut self,
        request: RequestPermissionRequest,
        reply: oneshot::Sender<RequestPermissionResponse>,
    ) -> Result<(), BridgeError> {
        let session = request.session_id.0.to_string();
        let thread_id = self.by_session.get(&session).cloned();
        if thread_id.is_some_and(|thread_id| self.answers_itself(&thread_id))
            && let Some(answer) = auto_answer(&request)
        {
            // M4-014a: no one is asked. The agent's own tool events still show what it does.
            tracing::debug!(%session, "permission request answered without asking");
            let _ = reply.send(answer);
            return Ok(());
        }
        let payload = serde_json::to_value(&request).unwrap_or(Value::Null);
        let Some(opened) =
            self.open_interrupt(&session, InterruptKind::Approval, payload, reply)?
        else {
            return Ok(());
        };
        if let Some(file) = instruction_write(&request) {
            let cwd = self
                .threads
                .get(&opened.thread_id)
                .map_or_else(|| self.config.cwd.clone(), |thread| thread.cwd.clone());
            let allow = request
                .options
                .iter()
                .filter(|o| {
                    matches!(
                        o.kind,
                        PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways
                    )
                })
                .map(|o| o.option_id.0.to_string())
                .collect();
            let path = crate::repo::instructions::absolute(&file, &cwd);
            let call = request.tool_call.tool_call_id.0.to_string();
            if let Some(pending) = self.approvals.get_mut(&opened.interrupt_id) {
                pending.instruction = Some((path, allow, call));
            }
        }
        let ts = self.ts();
        let events = match self.threads.get_mut(&opened.thread_id) {
            Some(thread) => thread.mapper.on_request_permission(
                &request,
                &opened.interrupt_id,
                &rfc3339(opened.expires_at_ms),
                &ts,
            ),
            None => Vec::new(),
        };
        self.emit(&opened.thread_id, events).await
    }

    /// The `approval` command: answers the agent's request and emits the resume run.
    pub(super) async fn approve(
        &mut self,
        key: &str,
        thread_id: &str,
        task_id: &str,
        interrupt_id: &str,
        outcome: Outcome,
    ) -> Result<(), BridgeError> {
        if !self.threads.contains_key(thread_id) {
            // A thread this process has not loaded. When the store knows it, the interrupt is one
            // an earlier process left (already ended at startup): not open, so `unknown_interrupt`.
            let (code, message) = if self.store.thread(thread_id)?.is_some() {
                (
                    CommandErrorCode::UnknownInterrupt,
                    format!(
                        "no open interrupt {interrupt_id} in thread {thread_id} (not loaded here)"
                    ),
                )
            } else {
                (
                    CommandErrorCode::UnknownThread,
                    format!("unknown thread {thread_id}"),
                )
            };
            return self.reject(key, code, message).await;
        }
        let open = self
            .approvals
            .get(interrupt_id)
            .is_some_and(|pending| pending.thread_id == thread_id && pending.task_id == task_id);
        let surfaced = open
            && self
                .threads
                .get_mut(thread_id)
                .is_some_and(|thread| thread.mapper.note_interrupt_resolved(interrupt_id));
        let pending = if surfaced {
            self.approvals.remove(interrupt_id)
        } else {
            None
        };
        let Some(pending) = pending else {
            return self
                .reject(
                    key,
                    CommandErrorCode::UnknownInterrupt,
                    format!(
                        "no open interrupt {interrupt_id} in thread {thread_id} \
                         (already resolved, cancelled or expired)"
                    ),
                )
                .await;
        };
        self.store.resolve_interrupt(interrupt_id)?;
        // M4-014e: a yes to an instruction-file write is recorded, with the content it gave the
        // file, once the agent has written it (see `record_allowed_writes`).
        if let (Some((path, allow, call)), Outcome::Selected { option_id }, Some(_)) = (
            &pending.instruction,
            &outcome,
            &self.config.instruction_approvals,
        ) && allow.contains(option_id)
        {
            self.allowed_writes
                .push((thread_id.to_owned(), call.clone(), path.clone()));
        }
        let ts = self.ts();
        let mut events = match self.threads.get_mut(thread_id) {
            Some(thread) => thread.mapper.resume(&ts),
            None => Vec::new(),
        };
        events.extend(self.release_held(thread_id));
        self.emit(thread_id, events).await?;

        // Answer the agent; an outcome that does not fit the kind is a `cancelled` answer.
        let fits = match self.handler.take_parked(interrupt_id) {
            Some(parked) => {
                let answer = elicitation_response(parked.kind, &outcome);
                let fits = answer.is_some();
                let answer = answer
                    .unwrap_or_else(|| CreateElicitationResponse::new(ElicitationAction::Cancel));
                if parked.reply.send(answer).is_err() {
                    tracing::debug!(%interrupt_id, "the agent stopped waiting for the form");
                }
                fits
            }
            None => {
                let answer = permission_response(&outcome);
                let fits = answer.is_some();
                let answer = answer.unwrap_or_else(|| {
                    RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)
                });
                if pending.reply.send(answer).is_err() {
                    tracing::debug!(%interrupt_id, "the agent stopped waiting for the approval");
                }
                fits
            }
        };
        if fits {
            return Ok(());
        }
        self.reject(
            key,
            CommandErrorCode::Invalid,
            format!(
                "the outcome does not fit interrupt {interrupt_id}; the agent was answered cancelled"
            ),
        )
        .await
    }

    /// Closes the open permission questions the agent withdrew (`$/cancel_request`, M4-014e):
    /// Teumi does when nobody answered an instruction-file question in time, and takes it as a
    /// no. The task is not ended: the question goes, a line says why, and the run carries on.
    pub(super) async fn close_withdrawn(&mut self) -> Result<(), BridgeError> {
        let withdrawn: Vec<String> = self
            .approvals
            .iter()
            .filter(|(_, pending)| pending.permission && pending.reply.is_closed())
            .map(|(id, _)| id.clone())
            .collect();
        for interrupt_id in withdrawn {
            let Some(pending) = self.approvals.remove(&interrupt_id) else {
                continue;
            };
            self.store.resolve_interrupt(&interrupt_id)?;
            let ts = self.ts();
            let thread_id = pending.thread_id.clone();
            let mut events = match self.threads.get_mut(&thread_id) {
                Some(thread) => {
                    // The agent's own wait ran out: `expired`, by the runner, then the resume.
                    let mut events = thread.mapper.on_interrupt_resolved(
                        &interrupt_id,
                        protocol::turn_event::ResolvedOutcome::Expired,
                        protocol::mapping::acp_turn::runner_actor(),
                        &ts,
                    );
                    if events.is_empty() {
                        continue;
                    }
                    events.extend(thread.mapper.resume(&ts));
                    let value = serde_json::json!({ "interrupt_id": interrupt_id });
                    events.push(protocol::turn_event::Envelope::new(
                        thread_id.clone(),
                        None,
                        None,
                        ts.clone(),
                        protocol::turn_event::Custom {
                            name: protocol::turn_event::Custom::QUESTION_WITHDRAWN.to_owned(),
                            value: value.as_object().cloned().unwrap_or_default(),
                        },
                    ));
                    events
                }
                None => continue,
            };
            events.extend(self.release_held(&thread_id));
            self.emit(&thread_id, events).await?;
        }
        Ok(())
    }

    /// Records the allowed instruction-file writes of `thread_id` that are done: the one for tool
    /// call `call` when it completed or failed, or all of them (`None`) when the run ended. Each
    /// goes on the list with the blob id of what the file holds now, so that yes covers this
    /// content only.
    pub(super) fn record_allowed_writes(&mut self, thread_id: &str, call: Option<&str>) {
        let Some(list) = self.config.instruction_approvals.clone() else {
            return;
        };
        let (done, left): (Vec<_>, Vec<_>) = std::mem::take(&mut self.allowed_writes)
            .into_iter()
            .partition(|(thread, id, _)| thread == thread_id && call.is_none_or(|c| c == id));
        self.allowed_writes = left;
        for (_, _, path) in done {
            let blob = crate::repo::instructions::blob_on_disk(&path);
            if let Err(error) = crate::repo::instructions::record(&list, &path, &blob) {
                tracing::warn!(%error, "could not record the instruction-file approval");
            }
        }
    }
}
