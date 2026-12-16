//! The `run` and `judge` steps (M5C-006): a command through a `WorkspaceExec` (here a local
//! process, as the runner's exec is in production) with its exit code and cut, redacted output;
//! and a judge whose `{verdict, notes}` answer drives a loop.

use std::future::Future;
use std::pin::pin;
use std::process::Command;
use std::task::{Context, Poll, Waker};

use flow::Flow;
use flow::engine::{Effects, Engine, MemoryFlowStore, RunStatus, StartStep, StepOutcome};
use flow::steps::agent::{self, Candidate, Reply, SchemaSource};
use flow::steps::judge;
use flow::steps::run::{self, ExecError, ExecRequest, ExecResult, MAX_STREAM_BYTES, WorkspaceExec};
use serde_json::{Map, Value, json};

const T0: u64 = 1_800_000_000_000;

fn flow(yaml: &str) -> Flow {
    Flow::from_yaml(yaml).unwrap_or_else(|e| panic!("flow: {:?}", e.problems()))
}

/// The futures here finish without waiting, so one poll each is enough.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}

/// The test's workspace: `sh -c` in a local process.
#[derive(Default)]
struct LocalProcess {
    ran: Vec<ExecRequest>,
}

impl WorkspaceExec for LocalProcess {
    fn exec(
        &mut self,
        request: &ExecRequest,
    ) -> impl Future<Output = Result<ExecResult, ExecError>> {
        self.ran.push(request.clone());
        let mut command = Command::new("sh");
        command.arg("-c").arg(&request.command).envs(&request.env);
        if let Some(cwd) = &request.cwd {
            command.current_dir(cwd);
        }
        let result = command
            .output()
            .map_err(|error| ExecError::Unavailable(error.to_string()))
            .map(|out| ExecResult {
                exit_code: i64::from(out.status.code().unwrap_or(-1)),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        std::future::ready(result)
    }
}

/// A workspace that is not there.
struct Gone(ExecError);

impl WorkspaceExec for Gone {
    fn exec(&mut self, _: &ExecRequest) -> impl Future<Output = Result<ExecResult, ExecError>> {
        std::future::ready(Err(self.0.clone()))
    }
}

fn started<'a>(effects: &'a Effects, id: &str) -> &'a StartStep {
    effects
        .start
        .iter()
        .find(|s| s.step_ref.step_id == id)
        .unwrap_or_else(|| panic!("{id} was not started: {effects:?}"))
}

fn fields(outcome: &StepOutcome) -> &Map<String, Value> {
    match outcome {
        StepOutcome::Succeeded(fields) => fields,
        StepOutcome::Failed(failure) => panic!("failed: {failure:?}"),
    }
}

fn no_redact(text: &str) -> String {
    text.to_owned()
}

fn inputs(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

#[test]
fn a_run_step_runs_its_command_with_each_input_one_word() {
    let yaml = r#"
flow: echo
inputs:
  goal: string
steps:
  - id: say
    run: 'printf "[%s]" {{inputs.goal}}'
  - id: after
    when: 'steps.say.exit_code == 0'
    run: 'echo {{steps.say.stdout}}'
"#;
    let mut e = Engine::new(MemoryFlowStore::default());
    // An input that would be three commands if it were pasted into the line as it is.
    let goal = "it's a b; echo pwned $(id)";
    let effects = e
        .start("run_1", flow(yaml), &inputs(json!({"goal": goal})), T0)
        .unwrap();
    let say = started(&effects, "say").clone();
    let mut exec = LocalProcess::default();
    let outcome = block_on(run::run(&mut exec, &say, no_redact));
    let out = fields(&outcome);
    assert_eq!(out["exit_code"], 0);
    assert_eq!(
        out["stdout"],
        format!("[{goal}]"),
        "one argument, untouched"
    );
    assert_eq!(out["stderr"], "");
    assert_eq!(exec.ran[0].idempotency_key, say.idempotency_key);

    let next = e.complete(&say.step_ref, outcome, T0 + 1).unwrap();
    let after = started(&next, "after");
    let command = run::request(after).unwrap().command;
    assert!(command.starts_with("echo '[it'\\''s a b;"), "{command}");
}

#[test]
fn a_command_that_exits_non_zero_is_a_finished_step_with_its_exit_code() {
    let yaml = r#"
flow: oops
steps:
  - id: check
    run: 'echo out; echo oops >&2; exit 3'
  - id: fix
    when: 'steps.check.exit_code != 0'
    run: 'echo {{steps.check.stderr}}'
"#;
    let mut e = Engine::new(MemoryFlowStore::default());
    let effects = e.start("run_2", flow(yaml), &Map::new(), T0).unwrap();
    let check = started(&effects, "check").clone();
    let outcome = block_on(run::run(&mut LocalProcess::default(), &check, no_redact));
    assert_eq!(
        fields(&outcome).clone(),
        inputs(json!({"exit_code": 3, "stdout": "out\n", "stderr": "oops\n"}))
    );
    let next = e.complete(&check.step_ref, outcome, T0 + 1).unwrap();
    started(&next, "fix");
}

#[test]
fn cwd_and_env_reach_the_command() {
    let dir = std::env::temp_dir();
    let dir = dir.to_str().unwrap();
    let yaml = r#"
flow: where
inputs:
  dir: string
  name: string
steps:
  - id: here
    timeout: 30s
    run:
      command: 'pwd; printf "%s" "$GREETING"'
      cwd: '{{inputs.dir}}'
      env: { GREETING: 'hi {{inputs.name}}' }
"#;
    let mut e = Engine::new(MemoryFlowStore::default());
    let effects = e
        .start(
            "run_3",
            flow(yaml),
            &inputs(json!({"dir": dir, "name": "Sam's"})),
            T0,
        )
        .unwrap();
    let here = started(&effects, "here");
    let request = run::request(here).unwrap();
    assert_eq!(request.cwd.as_deref(), Some(dir));
    assert_eq!(
        request.env["GREETING"], "hi Sam's",
        "env values are not shell-quoted"
    );
    assert_eq!(request.timeout_ms, Some(30_000));
    let outcome = block_on(run::run(&mut LocalProcess::default(), here, no_redact));
    let stdout = fields(&outcome)["stdout"].as_str().unwrap().to_owned();
    let canonical = std::fs::canonicalize(dir).unwrap();
    let first = stdout.lines().next().unwrap();
    assert_eq!(std::fs::canonicalize(first).unwrap(), canonical, "{stdout}");
    assert!(stdout.ends_with("hi Sam's"), "{stdout}");
}

#[test]
fn output_keeps_its_end_and_hides_secrets() {
    let yaml = r#"
flow: loud
steps:
  - id: loud
    run:
      command: 'head -c 40000 /dev/zero | tr "\0" x; echo; echo "token=$API_TOKEN key=sk-live-abc"; echo END'
      env: { API_TOKEN: 'tok_123456', COLOR: 'blue' }
"#;
    let mut e = Engine::new(MemoryFlowStore::default());
    let effects = e.start("run_4", flow(yaml), &Map::new(), T0).unwrap();
    let loud = started(&effects, "loud");
    let host_redact = |text: &str| text.replace("sk-live-abc", "[redacted:api_key]");
    let outcome = block_on(run::run(&mut LocalProcess::default(), loud, host_redact));
    let stdout = fields(&outcome)["stdout"].as_str().unwrap().to_owned();
    assert!(stdout.starts_with("[... "), "{}", &stdout[..40]);
    assert!(stdout.len() <= MAX_STREAM_BYTES + 32, "{}", stdout.len());
    assert!(
        stdout.ends_with("token=[redacted:API_TOKEN] key=[redacted:api_key]\nEND\n"),
        "{}",
        &stdout[stdout.len() - 80..]
    );
    assert!(!stdout.contains("tok_123456"));
    // A value under a plain name is left as it is.
    assert_eq!(run::clip("blue"), "blue");
}

#[test]
fn a_workspace_that_cannot_run_the_command_fails_the_attempt_for_a_retry() {
    let yaml = "flow: gone\nsteps:\n  - id: t\n    retries: 1\n    run: cargo test\n";
    let mut e = Engine::new(MemoryFlowStore::default());
    let effects = e.start("run_5", flow(yaml), &Map::new(), T0).unwrap();
    let t = started(&effects, "t");
    for (error, words) in [
        (ExecError::Unavailable("no machine".into()), "no machine"),
        (ExecError::TimedOut, "timeout"),
    ] {
        match block_on(run::run(&mut Gone(error), t, no_redact)) {
            StepOutcome::Failed(failure) => {
                assert!(failure.retryable);
                assert!(failure.message.contains(words), "{}", failure.message);
            }
            other => panic!("expected a failure: {other:?}"),
        }
    }
}

fn reviewer() -> Candidate {
    Candidate {
        id: "agt_reviewer".into(),
        labels: vec!["reviewer".into()],
        skills: vec![],
        harnesses: vec!["omp".into()],
        available: true,
    }
}

/// What the host does for a judge: its schema joined with the verdict shape, the task, the
/// answer read with one correction, and `verdict` and `notes` lifted out.
fn judge_task(start: &StartStep) -> agent::AgentTask {
    let spec = start.step.judge.as_ref().expect("a judge");
    let own = match judge::source(spec).unwrap() {
        SchemaSource::Inline(schema) => schema,
        SchemaSource::Named(name) => panic!("named: {name}"),
    };
    let schema = judge::schema(spec, own);
    let selection = agent::selection(start.step.agent.as_ref().unwrap()).unwrap();
    agent::task(start, &selection, &reviewer(), Some(&schema)).unwrap()
}

fn answer(task: &agent::AgentTask, text: &str) -> StepOutcome {
    match agent::reply(task, text, 0) {
        Reply::Done(outcome) => judge::lift(outcome),
        Reply::Correct { message } => panic!("asked to correct: {message}"),
    }
}

const REVIEW_LOOP: &str = r#"
flow: review-loop
steps:
  - id: rounds
    loop: { until: "steps.review.verdict == 'approve'", max_iterations: 3 }
    steps:
      - id: fix
        run: 'echo attempt {{iteration}}'
      - id: review
        agent: 'label:reviewer'
        prompt: 'Review this: {{steps.fix.stdout}}'
        judge:
          schema: '{"type":"object","properties":{"severity":{"enum":["low","high"]}}}'
          verdicts: [approve, changes]
  - id: ship
    when: "steps.review.verdict == 'approve'"
    run: 'echo ship after {{steps.rounds.iterations}}'
"#;

#[test]
fn a_judge_drives_a_loop_until_it_approves() {
    let mut e = Engine::new(MemoryFlowStore::default());
    let mut effects = e
        .start("run_6", flow(REVIEW_LOOP), &Map::new(), T0)
        .unwrap();
    let mut exec = LocalProcess::default();
    let answers = [
        r#"Needs work. {"verdict": "changes", "notes": "add a test", "severity": "high"}"#,
        r#"```json
{"verdict": "approve", "notes": "good", "severity": "low"}
```"#,
    ];
    for (round, text) in answers.iter().enumerate() {
        let fix = started(&effects, "fix").clone();
        let done = block_on(run::run(&mut exec, &fix, no_redact));
        effects = e
            .complete(&fix.step_ref, done, T0 + 10 * round as u64)
            .unwrap();

        let review = started(&effects, "review").clone();
        let prompt = review.prompt.clone().unwrap();
        assert!(prompt.starts_with("Review this: attempt "), "{prompt}");
        let task = judge_task(&review);
        assert!(
            task.prompt.contains("\"verdict\""),
            "the schema is in the prompt"
        );
        let outcome = answer(&task, text);
        let out = fields(&outcome);
        assert_eq!(
            out["verdict"],
            if round == 0 { "changes" } else { "approve" }
        );
        assert!(out["notes"].is_string());
        assert!(out["output"]["severity"].is_string());
        effects = e
            .complete(&review.step_ref, outcome, T0 + 10 * round as u64 + 5)
            .unwrap();
    }
    let ship = started(&effects, "ship").clone();
    assert_eq!(run::request(&ship).unwrap().command, "echo ship after '2'");
    let done = block_on(run::run(&mut exec, &ship, no_redact));
    let end = e.complete(&ship.step_ref, done, T0 + 100).unwrap();
    assert_eq!(end.status, RunStatus::Succeeded);
    assert_eq!(exec.ran.len(), 3, "two fixes and the ship");
}

#[test]
fn a_judge_answer_must_have_a_listed_verdict_and_notes() {
    let mut e = Engine::new(MemoryFlowStore::default());
    let mut effects = e
        .start("run_7", flow(REVIEW_LOOP), &Map::new(), T0)
        .unwrap();
    let fix = started(&effects, "fix").clone();
    let done = block_on(run::run(&mut LocalProcess::default(), &fix, no_redact));
    effects = e.complete(&fix.step_ref, done, T0 + 1).unwrap();
    let task = judge_task(started(&effects, "review"));

    for (text, problem) in [
        (r#"{"notes": "fine"}"#, "verdict"),
        (r#"{"verdict": "maybe", "notes": "?"}"#, "/verdict"),
        (r#"{"verdict": "approve"}"#, "notes"),
        (
            r#"{"verdict": "approve", "notes": "ok", "severity": "huge"}"#,
            "/severity",
        ),
    ] {
        match agent::reply(&task, text, 0) {
            Reply::Correct { message } => assert!(message.contains(problem), "{message}"),
            other => panic!("{text}: expected a correction, got {other:?}"),
        }
        let Reply::Done(StepOutcome::Failed(failure)) = agent::reply(&task, text, 1) else {
            panic!("{text}: a second miss fails");
        };
        assert!(failure.retryable);
    }
}

#[test]
fn a_judge_with_no_verdicts_takes_any_word() {
    let spec = flow::schema::JudgeSpec {
        schema: "verdict.json".into(),
        verdicts: vec![],
    };
    assert_eq!(
        judge::source(&spec).unwrap(),
        SchemaSource::Named("verdict.json")
    );
    let schema = judge::schema(&spec, Map::new());
    assert!(agent::validate(&schema, &json!({"verdict": "ship", "notes": ""})).is_empty());
    assert!(!agent::validate(&schema, &json!({"verdict": "", "notes": ""})).is_empty());
}
