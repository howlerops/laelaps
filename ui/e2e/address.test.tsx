// M7-009b7: on the web the app takes the hub that served its page (hub.ts isHub): a real hub's
// /healthz says so; another origin, or one that answers nothing, is not a hub.
import { expect, open, test } from "nsh/test";
import { base } from "./hubapi";

async function probe(origin: string): Promise<string> {
  const app = await open("./Probe.tsx", { storage: { origin }, network: "live" });
  await app.waitFor("text:/^hub:/", { timeout: 15000 });
  return (await app.texts()).find((t: string) => t.startsWith("hub:"))!;
}

test("the local hub is a hub", async () => {
  expect(await probe(base)).toBe("hub:true");
});

test("an origin that answers nothing is not", async () => {
  expect(await probe("http://127.0.0.1:9")).toBe("hub:false");
});
