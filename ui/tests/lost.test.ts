// A conversation that was lost where the agent works (the hub's `message_resent`):
// one line says what the agent still has, and what the person can do.
import { expect, test } from "nsh/test";
import { apply, blocks, empty, type Envelope, lostWords, type Transcript } from "../transcript";

let seq = 0;
const env = (task: string | null, event: Envelope["event"]): Envelope => ({ seq: ++seq, task_id: task, run_id: task ? `r_${task}` : null, ts: new Date(seq * 1000).toISOString(), event }) as Envelope;
const said = (task: string) => env(task, { type: "UserMessage", message_id: `m_${task}`, parts: [{ type: "text", text: task }] });
const custom = (name: string, value: Record<string, unknown>) => env(null, { type: "Custom", name, value });
const play = (...events: Envelope[]): Transcript => {
  const t = empty();
  for (const e of events) apply(t, e);
  return t;
};
const lines = (t: Transcript, files: boolean) => t.items.filter((item) => item.lost).map((item) => lostWords(item.lost!, "Teumi", files));
const resent = (task: string, turns: number, left_out: number) => custom("message_resent", { task_id: task, turns, left_out });

test("after a computer that started anew, the line names the backup and what to do", () => {
  const t = play(
    said("t1"),
    env("t1", { type: "RunStarted" }),
    custom("runner_restarted", { machine_id: "m" }),
    env("t1", { type: "RunError", code: "runner_restarted", message: "The workspace restarted." }),
    said("t2"),
    custom("session_lost", { task_id: "t2" }),
    resent("t2", 5, 2),
  );
  expect(lines(t, true)).toEqual([
    "Teumi lost this conversation and goes on from a note of your last 5 messages. The 2 messages before are not in it, so say again what still matters. Its files come from the newest backup: look through the changed files, and ask for anything that is missing.",
  ]);
  // A task with no files of its own says nothing of them.
  expect(lines(t, false)[0]!.includes("backup")).toBe(false);
  // It stands after the message it is about.
  expect(blocks(t.items, true).map((b) => (b.kind === "item" ? b.item.kind : b.kind))).toEqual(["user", "run", "user", "note"]);
});

test("a turn that ended since the restart had its files, so the line speaks of the conversation alone", () => {
  const t = play(custom("runner_restarted", { machine_id: "m" }), said("t1"), env("t1", { type: "RunStarted" }), env("t1", { type: "RunFinished", outcome: { type: "success" } }), said("t2"), resent("t2", 1, 0));
  expect(lines(t, true)).toEqual(["Teumi lost this conversation and goes on from a note of all that was said."]);
});

test("a message that can't go again gets no line of its own: its error says what to do", () => {
  const t = play(said("t1"), custom("session_lost", { task_id: "t1" }), env("t1", { type: "RunStarted" }), env("t1", { type: "RunError", code: "unknown_thread", message: "The workspace lost its record of this conversation, so this message didn't run. Send it again to go on." }));
  expect(lines(t, true)).toEqual([]);
});

test("the words fit the numbers", () => {
  const words = (turns: number, left: number) => lostWords({ turns, left, restarted: false }, "Teumi", true);
  expect(words(0, 0)).toBe("Teumi lost this conversation and starts again from your message.");
  expect(words(1, 1)).toBe("Teumi lost this conversation and goes on from a note of your last message. The message before is not in it, so say again what still matters.");
});
