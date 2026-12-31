// A run that ended in an error (TASK-006): what the page says for each way the cloud's runner ends a
// session, in its exact words, and what it offers.
import { expect, open, test } from "nsh/test";
import { failureOf } from "../transcript";

const READ = "the agent's session ended before it read this: ";
const ANSWERED = "the agent's session ended before it answered this: ";
const NONE = "the agent isn't signed in in this workspace. Sign in again here, then send your message again.";
const REFUSED = "the agent's sign-in was refused or has expired. Sign in again in this workspace, then send your message again.";
const LATE = "the agent did not start in time. Send it again to try once more.";
const STOPPED = "the agent stopped. Send it again to try once more.";

test("each way a session ends reads in plain words, whatever stands before it", () => {
  for (const before of [READ, ANSWERED, "", `harness_missing: ${READ}`, `harness_missing: ${ANSWERED}`]) {
    const says = (ending: string) => failureOf({ message: before + ending }, "Teumi");
    expect(says(NONE)).toMatchObject({ title: "Teumi isn't signed in", signin: true, again: true, told: true });
    expect(says(REFUSED)).toMatchObject({ title: "Teumi's sign-in has ended", signin: true, again: true, told: true });
    expect(says(LATE)).toMatchObject({ title: "Teumi didn't start in time", signin: false, again: true, told: true });
    expect(says(STOPPED)).toMatchObject({ title: "Teumi stopped by itself", signin: false, again: true, told: true });
    for (const ending of [NONE, REFUSED, LATE, STOPPED]) expect(says(ending).meaning).toContain("saved");
  }
  expect(failureOf({ message: `could not attach: ${REFUSED}` }, "Teumi")).toMatchObject({ title: "Teumi's sign-in has ended", signin: true });
  expect(failureOf({ message: `its own long story: ${STOPPED}` }, "Teumi")).toMatchObject({ title: "Teumi stopped by itself", told: false });
  // One that never read the message did nothing with it.
  expect(failureOf({ message: `harness_missing: ${READ}${STOPPED}` }, "Teumi").meaning).toContain("It never began on your message");
  expect(failureOf({ message: READ + STOPPED }, "Teumi").meaning).toContain("It never began on your message");
  expect(failureOf({ message: STOPPED }, "Teumi").meaning).toContain("what it did so far");
  // Teumi without a sign-in may only be known to have stopped.
  expect(failureOf({ message: READ + STOPPED }, "Teumi")).toMatchObject({ start: true, signin: false });
  expect(failureOf({ message: STOPPED }, "Teumi").start).toBe(false);
});

test("a turn whose computer started anew says so, and offers the message again", () => {
  const said = failureOf({ message: "The workspace restarted before this turn finished, so it stopped. Send your message again to go on." }, "Teumi");
  expect(said).toMatchObject({ title: "Its computer restarted", signin: false, again: true, told: true });
});

test("a computer that couldn't be woken is never the agent's fault, whatever the cause says", () => {
  for (const cause of ["the wake failed (503): no capacity", "the wake failed (500): container could not start", "the wake failed (429): too many requests", "the wake failed (403): forbidden", "the wake failed (401): unauthorized", "the wake could not be asked for"]) {
    const said = failureOf({ message: `Laelaps could not wake this workspace, so this message did not run: ${cause}. Send it again to try once more.` }, "Teumi");
    expect(said).toMatchObject({ title: "Laelaps couldn't wake its computer", signin: false, again: true });
    // The cause is worth reading: it stays under the headline.
    expect(said.told).toBe(undefined);
    expect(said.start).toBe(undefined);
  }
  expect(failureOf({ message: "this workspace was archived or deleted, so this message did not run." }, "Teumi")).toMatchObject({ title: "Its computer is gone", told: true });
  const owner = failureOf({ message: "this workspace's owner can no longer start it, so this message did not run." }, "Teumi");
  expect(owner).toMatchObject({ title: "Its computer can't be started", told: true });
  expect(owner.again).toBe(undefined);
});

test("a failed request alone is no missing sign-in, and an ending nobody knows keeps its own words", () => {
  for (const message of ["request failed", "anthropic: request failed", "error: cannot start: anthropic: request failed"]) expect(failureOf({ message }, "Teumi").signin).toBe(false);
  expect(failureOf({ message: "error: cannot start: anthropic: request failed" }, "Teumi")).toMatchObject({ title: "Teumi didn't start", start: true, again: true });
  const unknown = failureOf({ message: `${READ}something new` }, "Teumi");
  expect(unknown).toMatchObject({ title: "Teumi didn't start", again: true });
  expect(unknown.told).toBe(undefined);
});

test("a missing sign-in offers it, then the message once more; a stop only the message", async () => {
  const app = await open("./FailureAlone.tsx", { width: 900, height: 700 });
  for (const [press, says] of [["signed-out-signin", "sign in"], ["send-again", "again"], ["signed-out-again", "restart"]] as const) {
    await app.press(`id:${press}`);
    await app.waitFor(`text:Pressed: ${says}`);
  }
  // A copy that can't be signed in by itself starts over with the new sign-in.
  await app.press("id:here");
  await app.waitFor("id:send-again", { state: "gone" });
  expect(app.shows("id:signed-out-again")).toBe(true);
  // On a person's own computer nothing here signs it in.
  await app.press("id:cloud");
  await app.waitFor("id:signed-out", { state: "gone" });
  expect(app.shows("id:send-again")).toBe(true);
  await app.press("id:cloud");
  await app.press("id:stopped");
  await app.waitFor("id:signed-out", { state: "gone" });
  expect(app.shows("id:send-again")).toBe(true);
  expect(app.shows("id:not-started-signin")).toBe(false);
  await app.press("id:unsaid");
  await app.press("id:not-started-signin");
  await app.waitFor("text:Pressed: check");
  // Nothing helps at once against a limit.
  await app.press("id:limit");
  await app.waitFor("id:send-again", { state: "gone" });
});
