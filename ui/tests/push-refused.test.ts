// Dec 27: GitHub refused a push that added a CI file. The page showed the reason cut off mid-address,
// the task as Done, and two of the agent's messages run together ("Actions page.Not finished").
import { expect, test } from "nsh/test";
import { apply, empty, joinText, notPushed, type Envelope } from "../transcript";

const env = (seq: number, event: Envelope["event"], task = "tk_1"): Envelope => ({ seq, task_id: task, run_id: `r_${task}`, ts: new Date(seq * 1000).toISOString(), event });

function refused(code: string | null) {
  const t = empty();
  for (const e of [
    env(1, { type: "UserMessage", message_id: "m1", parts: [{ type: "text", text: "add CI" }] }),
    env(2, { type: "RunStarted" }),
    env(3, { type: "RunFinished", outcome: { type: "success" } }),
    {
      seq: 4,
      ts: new Date(4000).toISOString(),
      event: { type: "Custom", name: "pr_failed", value: { task_id: "tk_1", repo: "acme/api", branch: "sm/add-ci", reason: "GitHub doesn't let Laelaps change CI files", code } },
    } as Envelope,
  ])
    apply(t, e);
  return t;
}

test("a push refused for a CI file says why in plain words, and where the work is", () => {
  const t = refused("ci_files");
  const note = t.items.find((item) => item.kind === "note");
  expect(note?.text).toContain("GitHub didn't let Laelaps change CI files (.github/workflows) in acme/api");
  expect(note?.text).toContain("sm/add-ci");
  expect(note?.text).toContain("take the CI file out");
  expect(note?.text).toContain("allow this CI change below");
  expect(note?.status).toBe("error");
});

test("a task whose last run could not push is not done", () => {
  expect(notPushed(refused("ci_files"))).toBe("acme/api");
  expect(notPushed(refused(null))).toBe("acme/api");
  // A later run that pushed is done again.
  const t = refused(null);
  apply(t, env(5, { type: "UserMessage", message_id: "m2", parts: [{ type: "text", text: "again" }] }, "tk_2"));
  apply(t, env(6, { type: "RunStarted" }, "tk_2"));
  apply(t, env(7, { type: "RunFinished", outcome: { type: "success" } }, "tk_2"));
  expect(notPushed(t)).toBe(undefined);
});

test("two messages streamed as one start a new paragraph, but a sentence's own pieces do not", () => {
  expect(joinText("Once it's pushed, see the Actions page.", "Not finished: the README")).toBe("Once it's pushed, see the Actions page.\n\nNot finished: the README");
  expect(joinText("It ran.", " Then it")).toBe("It ran. Then it");
  expect(joinText("Use a tool, e.g.", "Rust")).toBe("Use a tool, e.g.Rust");
  expect(joinText("version 1.", "2")).toBe("version 1.2");
});
