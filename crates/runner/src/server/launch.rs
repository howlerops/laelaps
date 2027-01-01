//! M4-007b (a sandbox made from repos): the first prompts wait for the clones, and the first
//! prompt of the thread a workspace is launched with gets the repos' issues.
//!
//! The hub queues the launch thread's `dispatch` while the sandbox starts, so it can reach the
//! runner before `sidecar::repo` has cloned the repos. [`Launch`] holds every `dispatch` and
//! `prompt` (and, to keep each thread's order, every later command of a thread it holds) until
//! the clones are done, then hands them on in the order they came. It waits [`HOLD_BOUND`] at
//! most: after that the commands go on anyway, the log says so, and the first prompt says so to
//! the agent. Once the gate has opened, or the bound has passed, nothing more is held.
//!
//! A workspace started ahead of its task (M7-020) has its clones ready and on no branch of the task's.
//! The first task then waits once more, for `launch_branch::settle`.
//!
//! The issue seed (`<state dir>/repos/seed.md`) goes before the text of the launch thread's first
//! `dispatch` (the thread the hub names in `SM_LAUNCH_THREAD`), once: `sidecar::repo::take_seed`
//! records the task it went to in the runner's state, so a `dispatch` delivered again after a
//! restart or a wake gets the same text and no other task gets it. A workspace made without a
//! task has no launch thread; its seed goes to the first task the sandbox is given.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use protocol::tunnel::{Command, ContentPart};
use sidecar::bridge::IncomingCommand;
use sidecar::repo::Readiness;
use tokio::time::Instant;

/// The longest a prompt waits for the repos.
pub(super) const HOLD_BOUND: Duration = Duration::from_secs(10 * 60);

/// What the first prompt let through at the bound says to the agent.
pub(super) const NOT_READY_NOTE: &str = "Note: this workspace's repos were still being cloned \
after 10 minutes, so some may be missing or incomplete under /workspace.";

/// Looks for the branch a task brought to a workspace that was there before it, and moves the clones
/// to it ([`crate::launch_branch::settle`]). `None`: there is none (any more).
pub(super) type Settle = Box<dyn FnMut() -> Option<Readiness> + Send + Sync>;

pub(super) struct Launch {
    ready: Readiness,
    /// Where `seed.md` and `seed.used` are (`<state dir>/repos`).
    meta: PathBuf,
    bound: Duration,
    held: VecDeque<IncomingCommand>,
    held_threads: HashSet<String>,
    /// When the first held command came.
    since: Option<Instant>,
    /// The gate opened or the bound passed: nothing more is held.
    open: bool,
    /// The only thread whose first task gets the seed. `None`: the first task to ask.
    launch_thread: Option<String>,
    settle: Option<Settle>,
}

fn thread_of(command: &Command) -> &str {
    match command {
        Command::Prompt { thread_id, .. }
        | Command::Approval { thread_id, .. }
        | Command::Dispatch { thread_id, .. }
        | Command::Cancel { thread_id, .. }
        | Command::SessionConfig { thread_id, .. }
        | Command::Steer { thread_id, .. } => thread_id,
    }
}

fn parts_of(command: &mut Command) -> Option<&mut Vec<ContentPart>> {
    match command {
        Command::Prompt { parts, .. } | Command::Dispatch { parts, .. } => Some(parts),
        _ => None,
    }
}

fn prepend(command: &mut Command, text: String) {
    if let Some(parts) = parts_of(command) {
        ContentPart::insert_note(parts, text);
    }
}

impl Launch {
    pub(super) fn new(
        ready: Readiness,
        meta: PathBuf,
        bound: Duration,
        launch_thread: Option<String>,
    ) -> Self {
        Self {
            ready,
            meta,
            bound,
            held: VecDeque::new(),
            held_threads: HashSet::new(),
            since: None,
            open: false,
            launch_thread,
            settle: None,
        }
    }

    /// Runs `settle` between the clones and the first task (M7-020).
    pub(super) fn settling(mut self, settle: Settle) -> Self {
        self.settle = Some(settle);
        self
    }

    /// Whether the clones have to move first: the gate is then closed until they have.
    fn moves(&mut self) -> bool {
        let Some(moving) = self.settle.as_mut().and_then(|settle| settle()) else {
            return false;
        };
        tracing::info!("moving the clones to the task's work branch");
        self.ready = moving;
        true
    }

    /// Whether commands wait to be handed on.
    pub(super) fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// Takes `incoming` to hold it (`None`), or gives it back to be handled now.
    pub(super) fn admit(&mut self, incoming: IncomingCommand) -> Option<IncomingCommand> {
        if self.open {
            return Some(incoming);
        }
        let starts_a_task = matches!(
            incoming.command,
            Command::Dispatch { .. } | Command::Prompt { .. }
        );
        if self.ready.is_ready() && self.held.is_empty() {
            if !starts_a_task {
                return Some(incoming);
            }
            if !self.moves() {
                self.open = true;
                return Some(incoming);
            }
        }
        let thread_id = thread_of(&incoming.command);
        if !starts_a_task && !self.held_threads.contains(thread_id) {
            return Some(incoming);
        }
        if self.since.is_none() {
            self.since = Some(Instant::now());
            tracing::info!("holding the first prompt until the workspace's repos are cloned");
        }
        self.held_threads.insert(thread_id.to_owned());
        self.held.push_back(incoming);
        None
    }

    /// Waits until the repos are ready or the bound has passed since the first held command,
    /// then gives back everything held, in the order it came. Pends while nothing is held.
    pub(super) async fn released(&mut self) -> Vec<IncomingCommand> {
        let Some(since) = self.since.filter(|_| !self.held.is_empty()) else {
            return std::future::pending().await;
        };
        let in_time = loop {
            let in_time = tokio::time::timeout_at(since + self.bound, self.ready.wait())
                .await
                .is_ok();
            // The clones came after the task did: they still have to move.
            if !in_time || !self.moves() {
                break in_time;
            }
        };
        self.open = true;
        let mut held: Vec<IncomingCommand> = self.held.drain(..).collect();
        self.held_threads.clear();
        if !in_time {
            tracing::warn!(
                held = held.len(),
                "the workspace's repos were not ready after {:?}; going ahead",
                self.bound
            );
            if let Some(first) = held.iter_mut().find(|incoming| {
                matches!(
                    incoming.command,
                    Command::Dispatch { .. } | Command::Prompt { .. }
                )
            }) {
                prepend(&mut first.command, NOT_READY_NOTE.to_owned());
            }
        }
        held
    }

    /// The `dispatch` with the issue seed before its text, when the seed is this task's: a task
    /// of the launch thread (any thread when there is none) that `sidecar::repo::take_seed`
    /// gives it to. Any other command is unchanged.
    #[cfg(test)]
    pub(super) fn seeded(&self, command: Command) -> Command {
        self.seeded_with_failures(command).0
    }

    /// Dec 30: a dispatch whose folder is missing because its repo could not be cloned (the one
    /// repo of a workspace whose clone failed). The plain reason the task ends with, and the
    /// `repo_clone_failed` event that tells the person which repo and why. `None` for a folder
    /// that is missing for another reason.
    pub(super) fn missing_clone(
        &self,
        thread_id: &str,
        task_id: &str,
        dir: &std::path::Path,
    ) -> Option<(String, protocol::turn_event::Envelope)> {
        let name = dir.file_name()?.to_str()?;
        let (repo, reason) = sidecar::repo::failed_clone_at(&self.meta, name)?;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let event =
            crate::pulls::clone_failed_event(thread_id, Some(task_id), &repo, &reason, now_ms);
        let message =
            format!("the repo {repo} could not be cloned, so this task could not start: {reason}");
        Some((message, event))
    }

    /// [`Self::seeded`], and the events that tell the person which repos could not be cloned
    /// (`repo_clone_failed`, Dec 29), when the seed went to this task: the same task asking again
    /// gets them again, and the page shows each repo once.
    pub(super) fn seeded_with_failures(
        &self,
        mut command: Command,
    ) -> (Command, Vec<protocol::turn_event::Envelope>) {
        let mut events = Vec::new();
        if let Command::Dispatch {
            thread_id, task_id, ..
        } = &command
            && self
                .launch_thread
                .as_deref()
                .is_none_or(|launch| launch == thread_id)
            && let Some(seed) = sidecar::repo::take_seed(&self.meta, thread_id, task_id)
        {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            events = sidecar::repo::failed_clones(&self.meta)
                .iter()
                .map(|(repo, reason)| {
                    crate::pulls::clone_failed_event(thread_id, Some(task_id), repo, reason, now_ms)
                })
                .collect();
            prepend(&mut command, seed);
        }
        (command, events)
    }
}

#[cfg(test)]
mod tests {
    use protocol::tunnel::{Actor, ActorKind, Workspace};
    use sidecar::bridge::Origin;

    use super::*;

    fn author() -> Actor {
        Actor {
            kind: ActorKind::User,
            id: "u_ann".to_owned(),
            name: None,
            device_id: None,
        }
    }

    fn dispatch(thread: &str, task: &str, text: &str) -> Command {
        Command::Dispatch {
            thread_id: thread.to_owned(),
            task_id: task.to_owned(),
            agent: "omp".to_owned(),
            workspace: Workspace {
                path: "/workspace".to_owned(),
                branch: None,
                spawn: Some("same_dir".to_owned()),
            },
            permission_mode: "default".to_owned(),
            message_id: "msg_1".to_owned(),
            parts: vec![ContentPart::Text {
                text: text.to_owned(),
            }],
            author: author(),
            fleet_token: None,
            parent_thread_id: None,
            again: false,
        }
    }

    fn prompt(thread: &str, task: &str, text: &str) -> Command {
        Command::Prompt {
            thread_id: thread.to_owned(),
            task_id: task.to_owned(),
            message_id: "msg_2".to_owned(),
            parts: vec![ContentPart::Text {
                text: text.to_owned(),
            }],
            author: author(),
            fleet_token: None,
        }
    }

    fn cancel(thread: &str) -> Command {
        Command::Cancel {
            thread_id: thread.to_owned(),
            task_id: "tk_1".to_owned(),
        }
    }

    fn incoming(seq: u64, command: Command) -> IncomingCommand {
        IncomingCommand {
            seq,
            idempotency_key: format!("k{seq}"),
            command,
            origin: Origin::Hub,
        }
    }

    fn texts(command: &Command) -> Vec<String> {
        match command {
            Command::Prompt { parts, .. } | Command::Dispatch { parts, .. } => parts
                .iter()
                .map(|part| match part {
                    ContentPart::Text { text } => text.clone(),
                    ContentPart::File { name, .. } => format!("file {name}"),
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn launch(ready: Readiness, bound: Duration) -> (Launch, tempfile::TempDir) {
        launch_of(ready, bound, None)
    }

    fn launch_of(
        ready: Readiness,
        bound: Duration,
        launch_thread: Option<&str>,
    ) -> (Launch, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().unwrap();
        let launch = Launch::new(
            ready,
            dir.path().to_owned(),
            bound,
            launch_thread.map(str::to_owned),
        );
        (launch, dir)
    }

    fn write_seed(dir: &tempfile::TempDir) {
        std::fs::write(
            dir.path().join(sidecar::repo::SEED_FILE),
            "Work on this GitHub issue.\n",
        )
        .unwrap();
    }

    #[tokio::test]
    async fn with_the_repos_ready_nothing_is_held() {
        let (mut launch, _dir) = launch(Readiness::ready(), HOLD_BOUND);
        let first = launch.admit(incoming(1, dispatch("th_1", "tk_1", "go")));
        assert!(first.is_some());
        assert!(!launch.is_holding());
    }

    /// A settle that hands out `moves` once, as the hub's file is there once (M7-020).
    fn settling(launch: Launch, moves: Readiness) -> Launch {
        let mut moves = Some(moves);
        launch.settling(Box::new(move || moves.take()))
    }

    #[tokio::test]
    async fn the_first_task_of_an_early_workspace_waits_for_its_branch() {
        let (launch, _dir) = launch(Readiness::ready(), HOLD_BOUND);
        let (signal, moves) = Readiness::pending();
        let mut launch = settling(launch, moves);
        // What starts nothing passes, and the move still waits for the task.
        assert!(launch.admit(incoming(1, cancel("th_9"))).is_some());
        assert!(
            launch
                .admit(incoming(2, dispatch("th_1", "tk_1", "go")))
                .is_none()
        );
        let early = tokio::time::timeout(Duration::from_millis(50), launch.released()).await;
        assert!(early.is_err(), "not before the clones are on its branch");
        drop(signal);
        assert_eq!(launch.released().await.len(), 1);
        assert!(
            launch
                .admit(incoming(3, prompt("th_1", "tk_2", "next")))
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_task_that_came_before_the_clones_waits_for_both() {
        let (cloned, ready) = Readiness::pending();
        let (launch, _dir) = launch(ready, HOLD_BOUND);
        let (moved, moves) = Readiness::pending();
        let mut launch = settling(launch, moves);
        assert!(
            launch
                .admit(incoming(1, dispatch("th_1", "tk_1", "go")))
                .is_none()
        );
        drop(cloned);
        let early = tokio::time::timeout(Duration::from_millis(50), launch.released()).await;
        assert!(early.is_err(), "the clones are there, but not moved");
        drop(moved);
        assert_eq!(launch.released().await.len(), 1);
    }

    #[tokio::test]
    async fn prompts_wait_for_the_repos_and_go_on_in_order() {
        let (signal, ready) = Readiness::pending();
        let (mut launch, _dir) = launch(ready, HOLD_BOUND);
        assert!(
            launch
                .admit(incoming(1, dispatch("th_1", "tk_1", "go")))
                .is_none()
        );
        // A cancel of the held thread waits behind it; another thread's cancel does not.
        assert!(launch.admit(incoming(2, cancel("th_1"))).is_none());
        assert!(launch.admit(incoming(3, cancel("th_2"))).is_some());
        assert!(
            launch
                .admit(incoming(4, prompt("th_2", "tk_5", "more")))
                .is_none()
        );
        assert!(launch.is_holding());

        let released = tokio::time::timeout(Duration::from_millis(50), launch.released()).await;
        assert!(released.is_err(), "nothing goes before the repos are ready");

        drop(signal);
        let released = launch.released().await;
        let seqs: Vec<u64> = released.iter().map(|i| i.seq).collect();
        assert_eq!(seqs, [1, 2, 4]);
        assert_eq!(texts(&released[0].command), ["go"]);
        assert!(!launch.is_holding());
        // Open from now on.
        assert!(
            launch
                .admit(incoming(5, prompt("th_1", "tk_2", "next")))
                .is_some()
        );
    }

    #[tokio::test]
    async fn at_the_bound_they_go_on_anyway_and_the_first_prompt_says_so() {
        let (_signal, ready) = Readiness::pending();
        let (mut launch, _dir) = launch(ready, Duration::from_millis(40));
        assert!(launch.admit(incoming(1, cancel("th_9"))).is_some());
        assert!(
            launch
                .admit(incoming(2, dispatch("th_1", "tk_1", "go")))
                .is_none()
        );
        assert!(
            launch
                .admit(incoming(3, prompt("th_1", "tk_2", "then")))
                .is_none()
        );
        let released = tokio::time::timeout(Duration::from_secs(5), launch.released())
            .await
            .expect("released at the bound");
        assert_eq!(released.len(), 2);
        assert_eq!(texts(&released[0].command), [NOT_READY_NOTE, "go"]);
        assert_eq!(texts(&released[1].command), ["then"]);
        // The repos are still not ready, but nothing more is held.
        assert!(
            launch
                .admit(incoming(4, prompt("th_1", "tk_3", "x")))
                .is_some()
        );
    }

    #[tokio::test]
    async fn released_pends_while_nothing_is_held() {
        let (_signal, ready) = Readiness::pending();
        let (mut launch, _dir) = launch(ready, Duration::from_millis(1));
        let waited = tokio::time::timeout(Duration::from_millis(30), launch.released()).await;
        assert!(waited.is_err());
    }

    #[test]
    fn the_seed_goes_before_the_launch_threads_first_prompt_once() {
        let (launch, dir) = launch_of(Readiness::ready(), HOLD_BOUND, Some("th_1"));
        write_seed(&dir);
        // Another thread that reaches the sandbox first gets no seed: it is the launch thread's.
        assert_eq!(texts(&launch.seeded(dispatch("th_0", "tk_0", "a"))), ["a"]);
        // A prompt is never seeded.
        assert_eq!(texts(&launch.seeded(prompt("th_1", "tk_0", "hi"))), ["hi"]);
        let first = launch.seeded(dispatch("th_1", "tk_1", "Fix it"));
        assert_eq!(texts(&first), ["Work on this GitHub issue.\n", "Fix it"]);
        // Delivered again after a restart: the same text, the seed once.
        let again = launch.seeded(dispatch("th_1", "tk_1", "Fix it"));
        assert_eq!(texts(&again), texts(&first));
        // Another thread's first prompt, or the next task: no seed.
        assert_eq!(texts(&launch.seeded(dispatch("th_2", "tk_7", "b"))), ["b"]);
        assert_eq!(texts(&launch.seeded(dispatch("th_1", "tk_2", "c"))), ["c"]);
    }

    #[test]
    fn without_a_launch_thread_the_first_task_gets_the_seed() {
        let (launch, dir) = launch(Readiness::ready(), HOLD_BOUND);
        write_seed(&dir);
        let first = launch.seeded(dispatch("th_5", "tk_5", "go"));
        assert_eq!(texts(&first), ["Work on this GitHub issue.\n", "go"]);
        assert_eq!(texts(&launch.seeded(dispatch("th_6", "tk_6", "b"))), ["b"]);
    }

    #[test]
    fn the_seed_survives_a_restart_once() {
        // A new runner over the same state (a restart or a wake) seeds the same task the same
        // way and no other.
        let (first, dir) = launch_of(Readiness::ready(), HOLD_BOUND, Some("th_1"));
        write_seed(&dir);
        let seeded = first.seeded(dispatch("th_1", "tk_1", "Fix it"));
        let again = Launch::new(
            Readiness::ready(),
            dir.path().to_owned(),
            HOLD_BOUND,
            Some("th_1".to_owned()),
        );
        assert_eq!(
            texts(&again.seeded(dispatch("th_1", "tk_1", "Fix it"))),
            texts(&seeded)
        );
        assert_eq!(texts(&again.seeded(dispatch("th_1", "tk_2", "c"))), ["c"]);
    }

    #[test]
    fn repos_that_failed_to_clone_go_to_the_person_with_the_seed() {
        let (launch, dir) = launch_of(Readiness::ready(), HOLD_BOUND, Some("th_1"));
        std::fs::write(
            dir.path().join(sidecar::repo::SEED_FILE),
            "Laelaps could not clone these repos\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join(sidecar::repo::REPORT_FILE),
            r#"{"repos":[{"repo":"acme/app","dir":"app","status":"cloned"},
               {"repo":"acme/private","dir":"private","status":"failed","reason":"fatal: repository not found"}]}"#,
        )
        .unwrap();
        let (_, none) = launch.seeded_with_failures(dispatch("th_0", "tk_0", "a"));
        assert!(none.is_empty(), "not the launch thread");
        let (command, events) = launch.seeded_with_failures(dispatch("th_1", "tk_1", "go"));
        assert_eq!(
            texts(&command),
            ["Laelaps could not clone these repos\n", "go"]
        );
        assert_eq!(events.len(), 1);
        let json = serde_json::to_value(&events[0]).unwrap();
        assert_eq!(json["thread_id"], "th_1");
        assert_eq!(json["event"]["name"], "repo_clone_failed");
        assert_eq!(json["event"]["value"]["repo"], "acme/private");
        assert_eq!(json["event"]["value"]["task_id"], "tk_1");
        assert_eq!(
            json["event"]["value"]["reason"],
            "fatal: repository not found"
        );
        // The next task: nothing again.
        let (_, later) = launch.seeded_with_failures(dispatch("th_1", "tk_2", "c"));
        assert!(later.is_empty());
    }

    #[test]
    fn without_a_seed_the_dispatch_is_unchanged() {
        let (launch, _dir) = launch(Readiness::ready(), HOLD_BOUND);
        let command = dispatch("th_1", "tk_1", "Fix it");
        assert_eq!(launch.seeded(command.clone()), command);
    }
}
