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
const { apply, empty } = await import("./transcript.ts");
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

test("a thought belongs to the call it led to, and a step without words says what it did", () => {
  const item = (id, fields) => ({ id, key: id, seq: 1, ...fields });
  const [step] = work.turnSteps([item("user:m", { kind: "user", text: "go" }), item("reasoning:1", { kind: "reasoning", text: "Hm" }), item("tool:1", { kind: "tool", toolKind: "execute", args: { command: "ls" }, status: "completed" })], false);
  assert.equal(step.name, "Ran ls");
  assert.equal(step.thought.length, 1);
});
