// M1A-017f: where a repository's CI-file switch is off and GitHub refused a push for a CI file,
// the task page offers to allow that one change and push again. Only a `ci_files` refusal after
// the last run offers it; the hub's answer says whether the yes was needed.
import { expect, test } from "nsh/test";
import { apply, ciAllowNote, ciRefused, empty, PUSH_AGAIN, type Envelope } from "../transcript";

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
      event: { type: "Custom", name: "pr_failed", value: { task_id: "tk_1", repo: "acme/api", branch: "sm/add-ci", reason: "refused", code } },
    } as Envelope,
  ])
    apply(t, e);
  return t;
}

test("only a push refused for a CI file offers the yes, until a later run", () => {
  expect(ciRefused(refused("ci_files"))).toBe("acme/api");
  expect(ciRefused(refused(null))).toBe(undefined);
  const t = refused("ci_files");
  apply(t, env(5, { type: "UserMessage", message_id: "m2", parts: [{ type: "text", text: PUSH_AGAIN }] }, "tk_2"));
  apply(t, env(6, { type: "RunStarted" }, "tk_2"));
  apply(t, env(7, { type: "RunFinished", outcome: { type: "success" } }, "tk_2"));
  expect(ciRefused(t)).toBe(undefined);
  const note = refused("ci_files").items.find((item) => item.kind === "note");
  expect(note?.code).toBe("ci_files");
  expect(note?.text).toContain("allow this CI change below");
});

test("the hub's answer: allowed for an hour, or the App lacks the permission", () => {
  expect(ciAllowNote({ needed: true })).toContain("for an hour");
  expect(ciAllowNote({ needed: false })).toContain("Workflows permission");
});
