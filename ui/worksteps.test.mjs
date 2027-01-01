// The rules for a task's steps and files (docs/ux/steps.md) against docs/ux/steps-examples.json, which
// Teumi's terminal passes too. `node --test ui/worksteps.test.mjs`.
import assert from "node:assert";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { test } from "node:test";

// The app's modules name each other without an ending, as nsh reads them.
registerHooks({
  resolve(specifier, context, next) {
    try {
      return next(specifier, context);
    } catch (error) {
      if (!specifier.startsWith(".")) throw error;
      return next(`${specifier}.ts`, context);
    }
  },
});
const { apply, blocks, empty } = await import("./transcript.ts");
const work = await import("./worksteps.ts");
const kinds = await import("./filekinds.ts");
const examples = JSON.parse(readFileSync(new URL("../docs/ux/steps-examples.json", import.meta.url), "utf8"));

/** The log of an example as the events of one turn. */
function read(example) {
  const t = empty();
  let seq = 0;
  const send = (event) => apply(t, { seq: ++seq, task_id: "t", run_id: "r", ts: new Date(seq * 1000).toISOString(), event });
  send({ type: "UserMessage", message_id: "m", parts: [{ type: "text", text: "go" }] });
  send({ type: "RunStarted" });
  example.log.forEach(([what, ...rest], n) => {
    const id = `c${n}`;
    if (what === "say") {
      send({ type: "TextMessageStart", message_id: id });
      send({ type: "TextMessageContent", message_id: id, delta: rest[0] });
    } else if (what === "plan") send({ type: "Activity", activity_type: "plan", content: { entries: rest[0].map(([content, status]) => ({ content, status })) } });
    else if (what === "helper") send({ type: "ToolCallStart", tool_call_id: id, kind: "other", title: `subagent: ${rest[0]}`, status: rest[1] });
    else {
      const [kind, title, status, files = 0] = rest;
      send({ type: "ToolCallStart", tool_call_id: id, kind, title, status });
      if (kind === "execute") send({ type: "ToolCallArgs", tool_call_id: id, raw_input: { command: title } });
      for (let i = 0; i < files; i += 1) send({ type: "Activity", activity_type: "diff", content: { tool_call_id: id, path: `${i ? `${i}/` : ""}${title}`, old_text: "a\n", new_text: "b\n" } });
    }
  });
  if (!example.running) send(example.ends === "error" ? { type: "RunError", message: "x" } : { type: "RunFinished", outcome: { type: "success" } });
  return t.items;
}

for (const example of examples.steps)
  test(example.name, () => {
    const got = work.turnSteps(read(example), example.running).map((step, i) => ({
      name: step.name,
      from: step.from,
      why: step.why,
      state: step.state,
      ...(step.looked.length > 0 ? { looked: work.lookedLine(step.looked) } : {}),
      ...(step.changed.length > 0 ? { changed: step.changed.length } : {}),
      ...(step.ran.length > 0 ? { ran: step.ran.map((ran) => `${ran.command} ${work.ranLine(ran)}`.trim()) } : {}),
      ...("notFixed" in (example.want[i] ?? {}) ? { notFixed: work.notFixed(step) } : {}),
      ...(step.helpers.length > 0 ? { helpers: step.helpers.length } : {}),
    }));
    assert.deepStrictEqual(got, example.want);
  });

for (const example of examples.files)
  test(example.name, () => {
    const { count, path, old, new: next } = example.repeat;
    const files = Array.from({ length: count }, (_, i) => ({ path: path.replace("{n}", i), hunks: [{ old, new: next }] }));
    for (const edit of example.edits) files.push({ path: edit.path, from: edit.from, deleted: edit.deleted, hunks: edit.old.length + edit.new.length > 0 ? [{ old: edit.old, new: edit.new }] : [] });
    const sorted = kinds.sortFiles(files);
    for (const [kind, want] of Object.entries(example.want)) {
      const got = kind === "first" ? [...sorted.first] : [...sorted.kinds].filter(([, k]) => k === kind).map(([p]) => p);
      if (typeof want === "number") assert.equal(got.length, want, kind);
      else assert.deepStrictEqual(got.sort(), [...want].sort(), kind);
    }
    for (const edit of example.edits) if (edit.left) assert.deepStrictEqual(kinds.withoutShared({ old: edit.old, new: edit.new }, sorted.swaps), edit.left);
  });

/** A text of the examples: as it stands, or so many lines alike with some others among them. */
const textOf = (text) =>
  text === null || typeof text === "string" ? text : Array.from({ length: text.lines }, (_, i) => `${text.with[i + 1] ?? text.line.replaceAll("{n}", i + 1)}\n`).join("");

for (const example of examples.told)
  test(example.name, () => {
    const t = empty();
    apply(t, { seq: 1, task_id: "t", event: { type: "ToolCallStart", tool_call_id: "c1", title: "Bash", kind: "execute", status: "completed" } });
    example.told.forEach(({ path, before, after }, i) =>
      apply(t, { seq: i + 2, task_id: "t", event: { type: "Activity", activity_type: "diff", content: { tool_call_id: "c1", path: `/workspace/api/${path}`, old_text: textOf(before), new_text: textOf(after) } } }),
    );
    const files = work.filesOf(t.items, work.shorten("/workspace/api"));
    const groups = work.fileGroups(files);
    const { count, from, removed, first, ...kindsOf } = example.want;
    assert.equal(files.length, count);
    if (from) assert.deepStrictEqual(Object.fromEntries(files.flatMap((file) => (file.from ? [[file.path, file.from]] : []))), from);
    if (removed !== undefined) assert.equal(groups.removed, removed);
    if (first) assert.deepStrictEqual([...groups.sorted.first].sort(), first);
    for (const [kind, want] of Object.entries(kindsOf)) assert.deepStrictEqual(groups.kinds[kind].map((file) => file.path).sort(), want, kind);
  });

test("an edit that takes a passage out doesn't take the file away", () => {
  const edit = { id: "tool:1", key: "1", kind: "tool", seq: 1, toolKind: "edit", status: "completed", diffs: [{ path: "a.ts", oldText: "one\ntwo\nthree\nfour\nfive\n", newText: "" }, { path: "b.ts", oldText: null, newText: "one\ntwo\nthree\nfour\nfive\n" }] };
  const files = work.filesOf([edit]);
  assert.deepStrictEqual(files.map((file) => [file.path, file.gone, file.from]), [["a.ts", false, undefined], ["b.ts", false, undefined]]);
});

test("a path is told from the folder the task works in", () => {
  assert.equal(work.shorten("/workspace/api")("/workspace/api/src/a.ts"), "src/a.ts");
  assert.equal(work.shorten("/workspace")("/workspace/api/src/a.ts"), "api/src/a.ts");
  assert.equal(work.shorten("~/code/api")("/Users/ada/code/api/src/a.ts"), "src/a.ts");
  assert.equal(work.shorten("~/code/api")("/etc/hosts"), "/etc/hosts");
  assert.equal(work.shorten("")("src/a.ts"), "src/a.ts");
});

test("a long change that comes in pieces keeps both of its sides", () => {
  const t = empty();
  const piece = (seq, mode, old_text, new_text) => apply(t, { seq, task_id: "t", event: { type: "Activity", activity_type: "diff", mode, content: { tool_call_id: "c1", path: "a", old_text, new_text } } });
  piece(1, "snapshot", "one\n", "uno\n");
  piece(2, "append", "two\n", "dos\n");
  assert.deepStrictEqual(t.items[0].diffs, [{ path: "a", oldText: "one\ntwo\n", newText: "uno\ndos\n" }]);
});

test("files a command changed beyond those that were told are counted, never left out in silence", () => {
  const command = (result, diffs) => ({ id: "tool:1", key: "1", kind: "tool", seq: 1, args: { command: "git mv a b" }, toolKind: "execute", status: "completed", result, diffs });
  const told = Array.from({ length: 20 }, (_, i) => ({ path: `f${i}`, oldText: "a", newText: "b" }));
  assert.equal(work.unlistedOf([command("done\nfiles changed by this command:\na.txt:1 (+6 -6)\n... 242 more files changed\n", told)]), 230);
  assert.equal(work.unlistedOf([command("... 3 more files changed", told)]), 0);
});

test("a step's end names every file it changed: those without lines are listed as such, and only the rest is counted", () => {
  const t = empty();
  const send = (seq, event) => apply(t, { seq, task_id: "t", run_id: "r", ts: new Date(seq * 1000).toISOString(), event });
  send(1, { type: "ToolCallStart", tool_call_id: "c1", kind: "execute", title: "sed", status: "in_progress" });
  send(2, { type: "ToolCallArgs", tool_call_id: "c1", raw_input: { command: "sed -i s/a/b/ *" } });
  send(3, { type: "Activity", activity_type: "diff", mode: "snapshot", content: { tool_call_id: "c1", path: "/workspace/src/a.rs", old_text: "a\n", new_text: "b\n" } });
  send(4, { type: "ToolCallResult", tool_call_id: "c1", content: [{ type: "text", text: "files changed by this command:\na.rs\n... 242 more files changed" }] });
  send(5, { type: "ToolCallEnd", tool_call_id: "c1", status: "completed", files: { files: [{ path: "a.rs" }, { path: "src/a.rs" }, { path: "src/b.rs" }, { path: "NEW.md", new: true }], more: 7 } });
  const files = work.filesOf(t.items, work.shorten("/workspace"));
  assert.deepStrictEqual(files.map((f) => [f.path, f.unseen ?? null, f.diffs.length]), [["src/a.rs", null, 1], ["a.rs", "changed", 0], ["src/b.rs", "changed", 0], ["NEW.md", "new", 0]]);
  // The 242 of the old count are named now; only those past the names stay unlisted.
  assert.equal(work.unlistedOf(t.items), 7);
  const groups = work.fileGroups(files);
  assert.equal(groups.count, 4);
  assert.equal(groups.added, 1);
});

test("names alone, with no lines at all, are still named from the task's folder", () => {
  const named = work.namedFiles([{ path: "/workspace/x.rs", diffs: [], added: 0, removed: 0, unseen: "changed" }], work.shorten("/workspace"));
  assert.deepStrictEqual(named.map((f) => f.path), ["x.rs"]);
});

test("a thought belongs to the call it led to, and a step without words says what it did", () => {
  const item = (id, fields) => ({ id, key: id, seq: 1, ...fields });
  const [step] = work.turnSteps([item("user:m", { kind: "user", text: "go" }), item("reasoning:1", { kind: "reasoning", text: "Hm" }), item("tool:1", { kind: "tool", toolKind: "execute", args: { command: "ls" }, status: "completed" })], false);
  assert.equal(step.name, "Ran ls");
  assert.equal(step.thought.length, 1);
});

test("a change counts only once it is made: not while it runs or waits for a yes, and not after a no", () => {
  const t = empty();
  let seq = 0;
  const send = (event) => apply(t, { seq: ++seq, task_id: "t", run_id: "r", ts: new Date(seq * 1000).toISOString(), event });
  const paths = () => work.filesOf(t.items).map((file) => file.path);
  const answer = () => blocks(t.items, false).filter((b) => b.kind === "changed").flatMap((b) => b.files.map((file) => file.path));
  const write = (id, path) => {
    send({ type: "ToolCallStart", tool_call_id: id, kind: "edit", title: `Write ${path}`, status: "pending" });
    send({ type: "Activity", activity_type: "diff", mode: "snapshot", content: { tool_call_id: id, path, old_text: null, new_text: "one line\n" } });
  };
  send({ type: "UserMessage", message_id: "m", parts: [{ type: "text", text: "go" }] });
  send({ type: "RunStarted" });
  write("c1", "AGENTS.md");
  // It asks: the lines are there for the question, and nothing is written.
  assert.equal(t.items.find((item) => item.key === "c1").diffs.length, 1);
  assert.deepStrictEqual([paths(), answer()], [[], []]);
  assert.equal(work.turnSteps(t.items, true).at(-1).name, "Changing a file");
  send({ type: "ToolCallEnd", tool_call_id: "c1", status: "failed" });
  assert.deepStrictEqual([paths(), answer()], [[], []]);
  write("c2", "notes.md");
  send({ type: "ToolCallStart", tool_call_id: "c2", status: "in_progress" });
  assert.deepStrictEqual([paths(), answer()], [[], []]);
  send({ type: "ToolCallEnd", tool_call_id: "c2", status: "completed" });
  assert.deepStrictEqual([paths(), answer()], [["notes.md"], ["notes.md"]]);
  assert.equal(work.turnSteps(t.items, true).at(-1).name, "Changed 1 file");
  // A second change of that file that waits adds no lines to it.
  write("c3", "notes.md");
  assert.equal(work.filesOf(t.items)[0].added, 1);
});
