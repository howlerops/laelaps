// Ported from web/tests/composer.spec.js (attachments): a picked file is uploaded to the hub's
// signed URL and sent as a file part; a photo goes with no text; a file over 20 MB is refused
// before any upload and can be removed. The system's picker is answered by the test (`onPick`).
// A terminal has no system picker, so there the app offers neither Attach nor Photo, and each test
// checks that and stops (`--target tui`). nsh answers picks only headless; in a browser
// (`--target web`) the real file dialog opens, so there each test checks the buttons and stops.
import { expect, open, test } from "nsh/test";
import { addHostedThread, api, base, machine as sharedMachine, session, storage, target, unique } from "./hubapi";

const APP = "../App.tsx";
const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x11, 0x22, 0x33]);

async function openThread(files: { name: string; type: string; data: Uint8Array }[]) {
  const machine = await sharedMachine();
  const thread = (await addHostedThread(machine.machine_id, unique("Attach"))).thread_id;
  const app = await open(APP, { storage: storage(await session()), network: "live" });
  await app.press("id:tab-sessions");
  await app.waitFor(`id:session-${thread}`, { timeout: 15000 });
  await app.press(`id:session-${thread}`);
  await app.waitFor("text:Live", { timeout: 15000 });
  const shown = await app.texts();
  const picking = shown.includes("Attach");
  expect(shown.includes("Photo")).toBe(picking);
  if (target !== "headless") return { app, thread, picking: false };
  if (picking) app.onPick(() => files);
  return { app, thread, picking };
}

test("a picked file is uploaded to the signed URL and sent as a file part", async () => {
  const { app, picking } = await openThread([{ name: "shot.png", type: "image/png", data: png }]);
  if (!picking) return;
  await app.press("id:attach");
  await app.waitFor("text:shot.png: Ready", { timeout: 15000 });
  const created = (await app.requests()).filter((r) => r.method === "POST" && r.url.endsWith("/v1/attachments"));
  expect(created.length).toBe(1);
  expect(JSON.parse(created[0].body ?? "{}")).toEqual({ name: "shot.png", mime_type: "image/png", size: png.length });
  const put = (await app.requests()).find((r) => r.method === "PUT");
  expect(put?.headers["content-type"]).toBe("image/png");
  await app.type("id:composer", "see this");
  await app.press("id:send");
  await app.waitFor("text:You: see this [shot.png]", { timeout: 15000 });
  await app.waitFor("text:shot.png: Ready", { state: "gone" });
  const prompt = (await app.requests()).find((r) => r.method === "POST" && r.url.endsWith("/prompts"));
  const part = JSON.parse(prompt?.body ?? "{}").parts[1];
  expect(part.type).toBe("file");
  expect(part.name).toBe("shot.png");
  // The bytes are in the store behind the part's URL (the bridge reads them as text).
  expect(String(part.url).startsWith(base)).toBe(true);
  const stored = await api("GET", String(part.url).slice(base.length));
  expect(stored.status).toBe(200);
  expect(String(stored.body)).toContain("PNG");
});

test("a photo is sent with no text", async () => {
  const { app, picking } = await openThread([{ name: "photo.jpg", type: "image/jpeg", data: new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]) }]);
  if (!picking) return;
  await app.press("id:photo");
  await app.waitFor("text:photo.jpg: Ready", { timeout: 15000 });
  expect(app.picks()[0].kind).toBe("images");
  await app.press("id:send");
  await app.waitFor("text:You: [photo.jpg]", { timeout: 15000 });
});

test("a file over 20 MB is refused before any upload and can be removed", async () => {
  const { app, picking } = await openThread([{ name: "big.bin", type: "application/octet-stream", data: new Uint8Array(20 * 1024 * 1024 + 1) }]);
  if (!picking) return;
  await app.press("id:attach");
  await app.waitFor("text:big.bin: This file is over 20 MB.", { timeout: 15000 });
  expect((await app.requests()).some((r) => r.url.includes("/v1/attachments"))).toBe(false);
  await app.press("id:unattach-big.bin");
  await app.waitFor("text:big.bin: This file is over 20 MB.", { state: "gone" });
});
