// A made-up task that changed about 300 files: a rename through a repo, told as its event log, for the tests
// of a task's steps and files. `state` is the moment the page is opened at.
import { apply, empty, type Envelope, type Transcript } from "../transcript";

export type Moment = "working" | "done" | "failed" | "noplan";

const STEPS: [string, string][] = [
  ["Rename crates and directories", "Folders and crate names go first, so that every later edit already has its final path."],
  ["Rename binaries and user-facing strings", "People still type the old command, so the old name stays as an alias for now."],
  ["Move paths and env vars, with fallbacks", "The old names have to keep working, so every variable goes through one helper."],
  ["Update install, upgrade, release and Homebrew", "The updater looks for the old asset name, so releases carry both for a while."],
  ["Update the documents", "Every name is final now."],
];
const MOVED = Array.from({ length: 9 }, (_, i) => `pub fn part_${i}() {}\n`).join("");
const FOLDERS = ["crates/core", "crates/cli", "crates/config", "app/src", "docs/guide"];

export function bigEdit(state: Moment): Transcript {
  const t = empty();
  let seq = 0;
  let call = 0;
  const start = Date.parse("2026-12-30T10:00:00Z");
  const send = (event: Envelope["event"]) => apply(t, { seq: ++seq, task_id: "tk_1", run_id: "run_1", ts: new Date(start + seq * 1000).toISOString(), event });
  const say = (text: string) => {
    const message_id = `t${++call}`;
    send({ type: "TextMessageStart", message_id });
    send({ type: "TextMessageContent", message_id, delta: text });
    send({ type: "TextMessageEnd", message_id });
  };
  const plan = (now: number) => {
    if (state === "noplan") return;
    send({ type: "Activity", activity_id: "plan", activity_type: "plan", mode: "snapshot", content: { entries: STEPS.map(([content], i) => ({ content, status: i < now ? "completed" : i === now ? "in_progress" : "pending", priority: "medium" })) } });
  };
  const tool = (kind: string, title: string, status = "completed", more: { command?: string; output?: string; diffs?: [string, string | null, string][] } = {}) => {
    const tool_call_id = `c${++call}`;
    send({ type: "ToolCallStart", tool_call_id, title, kind, status: "in_progress" });
    if (more.command) send({ type: "ToolCallArgs", tool_call_id, raw_input: { command: more.command } });
    for (const [path, old_text, new_text] of more.diffs ?? []) send({ type: "Activity", activity_id: `d${call}${path}`, activity_type: "diff", mode: "snapshot", content: { tool_call_id, path: `/workspace/teumi/${path}`, old_text, new_text } });
    if (more.output) send({ type: "ToolCallResult", tool_call_id, content: [{ type: "text", text: more.output }] });
    if (status !== "in_progress") send({ type: "ToolCallEnd", tool_call_id, status });
  };
  const edit = (diffs: [string, string | null, string][]) => tool("edit", `Write ${diffs[0]![0]}`, "completed", { diffs });
  const rename = (from: number, to: number) => {
    for (let i = from; i < to; i += 1) {
      const path = `${FOLDERS[i % 5]}/part-${Math.floor(i / 25)}/file_${i}.${i % 5 === 4 ? "md" : "rs"}`;
      edit([[path, `use modron::one;\nlet a = ${i};\n`, `use teumi::one;\nlet a = ${i};\n`]]);
    }
  };
  const own = (from: number, to: number) => {
    for (let i = from; i < to; i += 1) edit([[`${FOLDERS[i % 5]}/own_${i}.rs`, `fn dir() {\n  env("MODRON_DIR_${i}")\n}\nuse modron::x;\n`, `fn dir() {\n  legacy("TEUMI_DIR_${i}")\n    .or(home())\n}\nuse teumi::x;\n`]]);
  };
  const over = (at: number) => state === "failed" && at === 3;

  send({ type: "UserMessage", message_id: "m_1", parts: [{ type: "text", text: "Rename Modron to Teumi everywhere. Old settings have to keep working." }] });
  send({ type: "RunStarted" });
  for (let step = 0; step < STEPS.length; step += 1) {
    plan(step);
    say(STEPS[step]![1]);
    if (step === 0) {
      for (let i = 0; i < 4; i += 1) tool("search", `modron_${i}`);
      for (let i = 0; i < 17; i += 1) tool("read", `Read /workspace/teumi/crates/core/lib_${i}.rs`);
      rename(0, 200);
      edit([
        ["Cargo.lock", 'name = "modron"\nversion = "1"\n', 'name = "teumi"\nversion = "2"\n'],
        [".github/workflows/ci.yml", "run: cargo test -p modron\n", "run: cargo test -p teumi\nenv: TEUMI_OLD\n"],
      ]);
      tool("execute", "git mv", "completed", { command: "git mv crates/modron crates/teumi && git rm crates/old/Cargo.toml", output: "", diffs: [
        ["crates/old/Cargo.toml", '[package]\nname = "old"\n', ""],
        // Moved: agents tell of one that went and one that came.
        ["crates/modron/lib.rs", MOVED, ""],
        ["crates/teumi/lib.rs", null, MOVED],
      ] });
      tool("execute", "cargo check", "completed", { command: "cargo check --workspace", output: "Finished in 41s" });
    }
    if (step === 1) {
      rename(150, 221);
      own(0, 12);
    }
    if (step === 2) {
      own(12, 40);
      const fails = "test settings::reads_old_folder ... FAILED\nleft: None\ntest result: FAILED. 411 passed; 1 failed";
      tool("execute", "cargo test", "failed", { command: "cargo test --workspace", output: fails });
      own(40, 41);
      tool("execute", "cargo test", "failed", { command: "cargo test --workspace", output: fails });
      own(41, 42);
      if (state === "working") {
        tool("execute", "cargo test", "in_progress", { command: "cargo test --workspace" });
        return t;
      }
      tool("execute", "cargo test", "completed", { command: "cargo test --workspace", output: "test result: ok. 412 passed" });
    }
    if (step === 3) {
      own(42, 50);
      if (over(step)) {
        tool("execute", "sh install.sh", "failed", { command: "sh install.sh --dry-run", output: "install.sh: 31: cannot find teumi-x86_64" });
        send({ type: "RunError", message: "The model stopped answering." });
        return t;
      }
    }
    if (step === 4) rename(221, 230);
  }
  plan(5);
  say("Everything is called Teumi now, and the old names still work.");
  send({ type: "RunFinished", outcome: { type: "success" } });
  return t;
}
