// Needs the mock hub running (spikes/nsh/run.sh starts it): it replays a turn, goes live, then
// streams one more delta, which the screen must show without a reload.
import { open, test } from "nsh/test";

test("catches up, goes live and shows a streamed reply", async () => {
  // The hub is a real local server, so the app gets the live network.
  const app = await open("./App.tsx", { network: "live" });
  await app.waitFor("Connection: live");
  await app.waitFor("You: Add a health route");
  await app.waitFor("Run: running");
  await app.waitFor("Agent: Adding the route now. Done.");
  await app.waitFor("Run: finished");
  await app.waitFor("Connection: closed", { state: "gone" });
});
