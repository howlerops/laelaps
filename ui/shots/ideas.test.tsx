import { open, test } from "nsh/test";
const HUB = "http://127.0.0.1:7788";
const NOW = Date.now();
const M = 60_000;
const JACOB = { id: "u", name: "Jacob" };
const KEITH = { id: "u2", name: "Keith" };
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Jacob" }, org: { id: "o", name: "Lab" }, role: "owner" });
const BODY = `## What it is
A place where an idea starts as a talk and ends as a small app. You say it out loud, it keeps your words, and it helps you shape them.

## Who it's for
- People who think by talking
- The engineers who build what they said

## What's still open
1. How a side thought finds its way back
2. What the first sketch looks like

Keith put it best: **"I want to go deep without getting lost."**`;
const TALK = `Keith: So the thing I keep coming back to is, I talk for an hour and then it's gone.
Jacob: Gone how?
Keith: I mean, it's in my head, but nobody can build it. And when I write it down it gets small.
Keith: What if it just kept everything, and I could walk back through it?
Jason: Then we'd need it to pull out the pieces for us. I'd want to click one and start building.
Keith: Exactly. And if I wander off, that's fine. It should bring me back.`;
const row = (id: string, title: string, by: object, ago: number, body?: string) => ({ id, title, body, version: 4, version_id: `v_${id}`, by, created_at_ms: NOW - 900 * M, updated_at_ms: NOW - ago * M });
const main = row("id_1", "Talk it, then build it", KEITH, 12, BODY);
const talks = [
  { id: "it_1", title: "Tuesday call with Jason", chars: TALK.length * 9, by: KEITH, created_at_ms: NOW - 50 * M },
  { id: "it_2", title: "Voice notes from the drive", chars: 1900, by: JACOB, created_at_ms: NOW - 300 * M },
];
const thought = (n: number, words: string) => ({ id: `ih_${n}`, talk_id: "it_1", talk_title: "Tuesday call with Jason", words, by: { ...KEITH, agent: "teumi" }, created_at_ms: NOW - 40 * M });
const thoughts = [
  thought(1, "So the thing I keep coming back to is, I talk for an hour and then it's gone."),
  thought(2, "What if it just kept everything, and I could walk back through it?"),
  thought(3, "I'd want to click one and start building."),
  thought(4, "And if I wander off, that's fine. It should bring me back."),
];
const mac = { id: "m", name: "Jacob's MacBook", presence: "online" };
const network = (thread: string | null) => ({
  [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
  [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
  [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
  [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
  [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
  [`GET ${HUB}/v1/ideas`]: { body: { ideas: [main, row("id_2", "A quieter inbox", JACOB, 200), row("id_3", "Trail maps that work offline", { id: "u3", name: "Jason" }, 3000)].map((i) => ({ ...i, body: undefined })), next: null } },
  [`GET ${HUB}/v1/ideas/id_1`]: { body: main },
  [`GET ${HUB}/v1/ideas/id_1/talks`]: { body: { talks } },
  [`GET ${HUB}/v1/ideas/id_1/talks/it_1`]: { body: { ...talks[0], body: TALK } },
  [`GET ${HUB}/v1/ideas/id_1/ask`]: { body: { thread_id: thread, computer: mac, computers: [mac] } },
  [`GET ${HUB}/v1/ideas/id_1/thoughts`]: { body: { thoughts } },
  [`POST ${HUB}/v1/threads/th_1/subscribe-ticket`]: { body: { ticket: "x" } },
  [`POST ${HUB}/v1/ideas/id_1/versions`]: { status: 409, body: { error: "conflict", message: "x", idea: main, kept: {} } },
});

const file = (n: number, name: string, mime_type: string, size: number, by: object, ago: number) => ({ id: `idf_${n}`, idea_id: "id_1", name, mime_type, size, by, created_at_ms: NOW - ago * M, url: `${HUB}/f/${n}` });
const files = [file(1, "Shed, north side.jpg", "image/jpeg", 9_300_000, JACOB, 20), file(2, "Market plan 2027.pdf", "application/pdf", 640_000, KEITH, 90), file(3, "Drive home.m4a", "audio/mp4", 4_100_000, KEITH, 300)];
const deleted = [{ ...file(4, "Old sketch.png", "image/png", 90_000, KEITH, 900), url: undefined, deleted: { by: KEITH, at_ms: NOW - 100 * M, gone_at_ms: NOW + 29 * 86_400_000 } }];
const versions = [
  { id: "v_id_1", idea_id: "id_1", number: 4, base: 3, title: main.title, body: BODY, by: { ...KEITH, agent: "teumi" }, created_at_ms: NOW - 12 * M, deleted: null },
  { id: "v_3", idea_id: "id_1", number: 3, base: 2, title: main.title, body: BODY.replace("ends as a small app", "ends as a plan").replace("- The engineers who build what they said\n", ""), by: KEITH, created_at_ms: NOW - 80 * M, deleted: null },
];
const more = () => ({
  ...network(null),
  [`GET ${HUB}/v1/ideas/id_1`]: { body: { ...main, by: { ...KEITH, agent: "teumi" } } },
  [`GET ${HUB}/v1/ideas/id_1/files`]: { body: { files, deleted } },
  [`GET ${HUB}/v1/ideas/id_1/sketches`]: { body: { sketches: [] } },
  [`GET ${HUB}/v1/ideas/id_1/versions`]: { body: { versions: versions.map((v) => ({ ...v })), next: null } },
  [`GET ${HUB}/v1/ideas?deleted=1`]: { body: { ideas: [] } },
});
for (const scheme of ["dark", "light"] as const)
  for (const [size, box] of Object.entries({ desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } }))
    test(`${scheme} ${size}`, async () => {
      const app = await open("../App.tsx", {
        storage: { "sm.hub": HUB, "sm.session": SESSION, "laelaps.setup": "skipped", "sm.appearance": JSON.stringify({ appearance: scheme }) },
        network: more(),
        ...box,
      } as never);
      const shot = async (name: string) => {
        await new Promise((r) => setTimeout(r, 400));
        await app.screenshot(`shots/out/${name}-${size}-${scheme}.png`);
      };
      await app.waitFor("id:ideas-open");
      await app.press("id:ideas-open");
      await app.waitFor("id:idea-id_1");
      await app.press("id:idea-id_1");
      await app.waitFor("id:idea-text");
      await app.waitFor("id:last-change");
      await shot("a-undo");
      await app.waitFor("id:file-ask-idf_2");
      if (size === "desktop") {
        await app.press("id:file-ask-idf_2");
        await app.press("id:file-ask-idf_1");
        await app.press("id:deleted-files");
        await shot("b-files");
      } else {
        await app.press("id:deleted-files");
        await shot("b-files");
        await app.press("id:file-ask-idf_2");
        await app.waitFor("id:ask-file-idf_2");
        await shot("c-ask-file");
        await app.press("id:back");
      }
      await app.waitFor("id:last-change-open");
      await app.press("id:last-change-open");
      await new Promise((r) => setTimeout(r, 800));
      await shot("d-changes");
    });
test("add a computer", async () => {
  for (const [size, box] of Object.entries({ desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } })) {
    const app = await open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": SESSION, "laelaps.setup": "skipped" }, network: { ...more(), [`GET ${HUB}/v1/ideas/id_1/ask`]: { body: { thread_id: null, computer: null, computers: [] } } }, ...box } as never);
    await app.waitFor("id:ideas-open");
    await app.press("id:ideas-open");
    await app.waitFor("id:idea-id_1");
    await app.press("id:idea-id_1");
    await app.waitFor("id:idea-text");
    if (size === "phone") await app.press("id:ask-open");
    await app.waitFor("id:ask-add-computer");
    await app.press("id:ask-add-computer");
    await new Promise((r) => setTimeout(r, 800));
    await app.screenshot(`shots/out/e-add-computer-${size}.png`);
  }
});
