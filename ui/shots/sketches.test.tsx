import { open, test } from "nsh/test";
const HUB = "http://127.0.0.1:7788";
const NOW = Date.now();
const M = 60_000;
const DANA = { id: "u", name: "Dana" };
const TEUMI = { ...DANA, agent: "teumi" };
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Dana" }, org: { id: "o", name: "Lab" }, role: "owner" });
const BODY = `Sixty tools in the shed, and nobody knows who has the pressure washer. Pick a tool, say which days, leave a name.`;
const idea = { id: "id_1", title: "Tool library", body: BODY, version: 3, version_id: "v", by: DANA, created_at_ms: NOW - 900 * M, updated_at_ms: NOW - 12 * M };
const url = "https://laelaps-sketch.example/x";
const v = (number: number, ago: number) => ({ number, title: "Tool library: book a tool", by: TEUMI, created_at_ms: NOW - ago * M, url });
const sketches = [
  { id: "ids_2", title: "Tool library: overview for the Sunday meeting", version: 1, by: TEUMI, updated_at_ms: NOW - 2 * M, link: null, versions: [v(1, 2)] },
  { id: "ids_1", title: "Tool library: book a tool", version: 2, by: TEUMI, updated_at_ms: NOW - 9 * M, link: { url, by: DANA, at_ms: NOW }, versions: [v(2, 9), v(1, 31)] },
];
const mac = { id: "m", name: "Dana's MacBook", presence: "online" };
const network = (some: boolean) => ({
  [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
  [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
  [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
  [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
  [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
  [`GET ${HUB}/v1/ideas`]: { body: { ideas: [{ ...idea, body: undefined }], next: null } },
  [`GET ${HUB}/v1/ideas/id_1`]: { body: idea },
  [`GET ${HUB}/v1/ideas/id_1/talks`]: { body: { talks: [{ id: "it_1", title: "Call with Omar", chars: 1400, by: DANA, created_at_ms: NOW - 50 * M }] } },
  [`GET ${HUB}/v1/ideas/id_1/ask`]: { body: { thread_id: null, computer: mac, computers: [mac] } },
  [`GET ${HUB}/v1/ideas/id_1/thoughts`]: { body: { thoughts: [] } },
  [`GET ${HUB}/v1/ideas/id_1/sketches`]: { body: { sketches: some ? sketches : [] } },
});
for (const scheme of ["dark", "light"] as const)
  for (const [size, box] of Object.entries({ desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } }))
    test(`${scheme} ${size}`, async () => {
      for (const some of [true, false]) {
        const app = await open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": SESSION, "laelaps.setup": "skipped", "sm.appearance": JSON.stringify({ appearance: scheme }) }, network: network(some), ...box } as never);
        await app.waitFor("id:ideas-open");
        await app.press("id:ideas-open");
        await app.waitFor("id:idea-id_1");
        await app.press("id:idea-id_1");
        await app.waitFor("id:sketch-show");
        if (some) {
          await app.waitFor("id:sketch-earlier-ids_1");
          await app.press("id:sketch-earlier-ids_1");
        }
        await new Promise((r) => setTimeout(r, 600));
        await app.screenshot(`shots/out/idea-${some ? "sketches" : "none"}-${size}-${scheme}.png`);
      }
    });
