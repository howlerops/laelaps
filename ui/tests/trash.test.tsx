// Recently deleted on the ideas screen (IDEA-011) against a stub hub: an idea comes back, or goes for good.
import { expect, open, test } from "nsh/test";
import { howLong } from "../trash";

const HUB = "https://hub.test";
const BO = { id: "u2", name: "Bo" };
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const DAY = 86_400_000;
type Req = { method: string; url: string };

const start = async (width: number, height: number) => {
  const idea = (n: number, title: string) => ({ id: `id_${n}`, title, version: 1, version_id: `iv_${n}`, by: BO, created_at_ms: n, updated_at_ms: Date.now() - DAY });
  let here = [idea(1, "Pricing page")];
  let gone = [{ ...idea(2, "Onboarding"), deleted: { by: BO, at_ms: Date.now() - 2 * DAY - 1000, gone_at_ms: Date.now() + 28 * DAY - 1000 } }];
  const sent: string[] = [];
  const keep = (r: Req, then: () => void) => {
    sent.push(`${r.method} ${r.url.slice(HUB.length)}`);
    then();
    return { body: {} };
  };
  const network = {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
    [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
    [`GET ${HUB}/v1/ideas`]: () => ({ body: { ideas: here, next: null } }),
    [`GET ${HUB}/v1/ideas?deleted=1`]: () => ({ body: { ideas: gone } }),
    [`POST ${HUB}/v1/ideas/id_2/restore`]: (r: Req) =>
      keep(r, () => {
        here = [...here, idea(2, "Onboarding")];
        gone = [];
      }),
    [`DELETE ${HUB}/v1/ideas/id_2?for_good=1`]: (r: Req) => keep(r, () => void (gone = [])),
  };
  const app = await open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": SESSION, "laelaps.setup.skipped": "1" }, network: network as never, width, height });
  await app.waitFor("id:ideas-open");
  await app.press("id:ideas-open");
  await app.waitFor("id:deleted-ideas");
  return { app, sent };
};

for (const [size, width, height] of [["wide", 1440, 900], ["phone", 390, 844]] as const) {
  test(`${size}: a deleted idea is brought back`, async () => {
    const { app, sent } = await start(width, height);
    expect(app.shows("id:gone-id_2")).toBe(false);
    await app.press("id:deleted-ideas");
    await app.waitUntil(() => app.texts().includes("Bo deleted it 2d ago. Kept for 28 more days."));
    await app.press("id:restore-id_2");
    await app.waitFor("id:idea-id_2");
    await app.waitFor("id:deleted-ideas", { state: "gone" });
    expect(sent).toEqual(["POST /v1/ideas/id_2/restore"]);
  });
}

test("one is deleted for good only after a second question", async () => {
  const { app, sent } = await start(1440, 900);
  await app.press("id:deleted-ideas");
  await app.press("id:purge-id_2");
  await app.press("id:purge-idea-no");
  expect(sent).toEqual([]);
  await app.press("id:purge-id_2");
  await app.press("id:purge-idea-yes");
  await app.waitFor("id:deleted-ideas", { state: "gone" });
  expect(sent).toEqual(["DELETE /v1/ideas/id_2?for_good=1"]);
});

test("how long is left is said in days", () => {
  expect(howLong(30 * DAY, 1)).toBe("for 30 more days");
  expect(howLong(2 * DAY, 0)).toBe("for 2 more days");
  expect(howLong(DAY, 0)).toBe("for less than a day");
  expect(howLong(5, 0)).toBe("for less than a day");
});
