// The app a task built, in its conversation (APP-003, APP-004): opening it privately, then going live,
// Undo and the way off, each after a question.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const APPS = `${HUB}/v1/threads/th_1/apps`;
const URL = "https://bars.our-apps.workers.dev";
type Req = { method: string; url: string; body?: string | null };
type Stub = { status?: number; body?: unknown; error?: string };
type App = Awaited<ReturnType<typeof open>>;

const view = (number: number, app = "ada/bars:dist") => ({ id: `apv_${number}`, number, app, title: "Bars", files: 3, bytes: 900, commit: null, changed: false, by: { id: "u", name: "Ada", agent: "teumi" }, created_at_ms: Date.now() });
const live = (more: Record<string, unknown>) => ({ id: "app_1", title: "Bars", url: URL, state: "live", version: 1, view_id: "apv_1", by: "Ada", at_ms: Date.now(), late: false, undo: null, failed: null, ...more });

/** `now` is what the hub has; a press answers with what the test puts there. */
const start = async (now: { apps?: unknown[]; live?: unknown; can?: boolean; choose?: boolean }, width = 700) => {
  const hub = { apps: [view(1)] as unknown[], live: null as unknown, can: true, choose: false, next: null as Stub | null, ...now };
  const press = (): Stub => {
    const answer = hub.next ?? { status: 500, body: {} };
    if ((answer.status ?? 200) === 200) hub.live = answer.body;
    return answer;
  };
  const network = {
    [`GET ${APPS}`]: () => ({ body: { apps: hub.apps, live: { "ada/bars:dist": hub.live }, can_go_live: hub.can, can_choose: hub.choose } }),
    [`POST ${HUB}/v1/apps/apv_1/open`]: { status: 201, body: { url: "https://apps.test/v/one" } },
    [`POST ${HUB}/v1/apps/apv_1/live`]: press,
    [`POST ${HUB}/v1/apps/apv_2/live`]: press,
    [`DELETE ${HUB}/v1/apps/apv_1/live`]: () => ((hub.live = null), { body: null }),
    [`POST ${HUB}/v1/live/app_1/undo`]: press,
    [`POST ${HUB}/v1/live/app_1/off`]: press,
    [`POST ${HUB}/v1/live/app_1/door`]: press,
  };
  const app = await open("./AppCardAlone.tsx", { network: network as never, width, height: 900 });
  await app.waitFor("id:task-app-open");
  return { app, hub };
};
const said = (app: App) => app.requests().filter((r: Req) => r.method === "POST").map((r: Req) => [r.url.slice(HUB.length), JSON.parse(r.body ?? "null")]);
const tell = async (app: App, id: string) => {
  await app.press(`id:${id}`);
  await app.waitFor("id:live-app-ask");
};

test("a Laelaps without an account for apps offers nothing of it", async () => {
  const { app } = await start({ can: false });
  expect(app.shows("id:live-app")).toBe(false);
});

test("an app with a server goes live for the people who sign in, and says so", async () => {
  const served = { ...view(2), server: true };
  const closed = (more: Record<string, unknown>) => live({ view_id: "apv_2", closed: true, server: true, ...more });
  for (const width of [700, 390]) {
    const { app, hub } = await start({ apps: [served] }, width);
    await app.waitFor("id:task-app-server");
    await tell(app, "live-app-ship");
    await app.waitFor("text:Put version 2 on the internet? Only people on the sign-in list can open it. It keeps what they save.");
    // The first time Laelaps looks whether strangers stay out.
    hub.next = { status: 409, body: { error: "door_new", message: "press again in two minutes" } };
    await app.press("id:live-app-yes");
    await app.waitFor("text:Press again in two minutes.");
    await tell(app, "live-app-ship");
    hub.next = { body: closed({ state: "checking", new_address: true }) };
    await app.press("id:live-app-yes");
    await app.waitFor("text:Sent. The address is new, so it takes about two minutes until it opens…");
    hub.live = closed({ state: "checking", late: true });
    await app.waitFor("text:It was sent, but Cloudflare doesn't ask for its sign-in there yet. Until it does, the app stays shut. Laelaps keeps looking.", { timeout: 6000 });
    hub.live = closed({});
    await app.waitFor("text:Live, put there just now by Ada. Only people on the sign-in list can open it.", { timeout: 6000 });
    expect(said(app)).toEqual(Array(2).fill(["/v1/apps/apv_2/live", { signed_in: true, instead_of: null }]));
  }
  // One that is live for everybody shuts with it, which takes a second person: it starts to keep things.
  const { app, hub } = await start({ apps: [served, view(1)], live: live({}) });
  await tell(app, "live-app-ship");
  await app.waitFor("text:Replace what is live with version 2? The address stays the same, and Undo puts the old one back. From then on it keeps what people save, and only people on the sign-in list can open it.");
  hub.next = { body: live({ asked: { view_id: "apv_2", number: 2, title: "Bars", server: true, by: { id: "u2", name: "Bo" }, at_ms: Date.now() } }) };
  await app.press("id:live-app-yes");
  await app.waitFor("text:Bo wants to put version 2 on the internet, just now. It takes your yes too, since it keeps what people save.");
  expect(app.shows("id:live-app-address")).toBe(true);
  // From there on an update keeps what is saved, and one that was taken off comes back as it was.
  const next = await start({ apps: [{ ...view(1), server: true }, served], live: closed({ version: 2 }) });
  await tell(next.app, "live-app-ship");
  await next.app.waitFor("text:Replace what is live with version 1? The address and what people saved stay the same, and Undo puts the old one back.");
  // A later version of files alone stays behind the sign-in.
  const files = await start({ apps: [view(2), view(1)], live: closed({ version: 2, view_id: "apv_1", undo: { version: 1, at_ms: Date.now() } }) });
  await tell(files.app, "live-app-ship");
  files.hub.next = { status: 409, body: { error: "open_to_all", message: "take that rule away first" } };
  await files.app.press("id:live-app-yes");
  await files.app.waitFor("text:Take that rule away first.");
  expect(said(files.app)).toEqual([["/v1/apps/apv_2/live", { signed_in: true, instead_of: 2, was_closed: true }]]);
  const back = await start({ live: closed({ state: "off", undo: { version: 1, at_ms: Date.now() } }) });
  await tell(back.app, "live-app-undo");
  await back.app.waitFor("text:Put it back on the internet? Only people on the sign-in list can open it.");
});

test("going live asks first and says who can open it; Not now sends nothing", async () => {
  for (const width of [700, 390]) {
    const { app, hub } = await start({}, width);
    await tell(app, "live-app-ship");
    expect(app.texts().some((t) => t.includes("Anyone with the address can open it, unless Cloudflare asks for a sign-in there."))).toBe(true);
    await app.press("id:live-app-no");
    await app.waitFor("id:live-app-ship");
    expect(said(app)).toEqual([]);

    await tell(app, "live-app-ship");
    hub.next = { body: live({ state: "checking" }) };
    await app.press("id:live-app-yes");
    await app.waitFor("text:Sent. Checking that its page opens…");
    expect(said(app)).toEqual([["/v1/apps/apv_1/live", { public: true, instead_of: null }]]);
    // The address had nothing on it: it doesn't open for everyone at once.
    hub.live = live({ state: "checking", new_address: true });
    await app.waitFor("text:Sent. The address is new, so it takes about two minutes until it opens for everyone…", { timeout: 6000 });
    // It looks again by itself, until the page answered.
    hub.live = live({});
    await app.waitFor("text:Live, put there just now by Ada.", { timeout: 6000 });
    expect(app.shows("text:bars.our-apps.workers.dev")).toBe(true);
    expect(app.shows("id:live-app-ship")).toBe(false);
    expect(app.shows("id:live-app-undo")).toBe(false);
    await app.press("id:live-app-open");
    await app.waitUntil(() => app.openedUrls().includes(URL));
  }
});

test("an update says what it takes the place of, and Undo what it can't change", async () => {
  const { app, hub } = await start({ apps: [view(2), view(1)], live: live({ version: 4 }) });
  await app.waitFor("text:Live, put there just now by Ada. The version above isn't live yet.");
  await tell(app, "live-app-ship");
  hub.next = { body: live({ version: 5, view_id: "apv_2", undo: { version: 4, at_ms: Date.now() - 7_200_000 } }) };
  await app.press("id:live-app-yes");
  await app.waitFor("text:Live, put there just now by Ada.");
  await tell(app, "live-app-undo");
  expect(app.texts().some((t) => t.includes("from 2h ago") && t.includes("What people saved in the app stays as it is now"))).toBe(true);
  hub.next = { body: live({ version: 4, undo: { version: 5, at_ms: Date.now() } }) };
  await app.press("id:live-app-yes");
  await app.waitFor("text:Live, put there just now by Ada. The version above isn't live yet.");
  await tell(app, "live-app-off");
  hub.next = { body: live({ version: 4, state: "off", undo: { version: 4, at_ms: Date.now() } }) };
  await app.press("id:live-app-yes");
  await app.waitFor("text:Taken off the internet just now.");
  expect(app.shows("id:live-app-address")).toBe(false);
  expect(said(app)).toEqual([
    ["/v1/apps/apv_2/live", { public: true, instead_of: 4 }],
    ["/v1/live/app_1/undo", { to: 4 }],
    ["/v1/live/app_1/off", {}],
  ]);
});

test("what went wrong is said, and what is there stays", async () => {
  const { app, hub } = await start({ apps: [view(2), view(1)], live: live({}) });
  await tell(app, "live-app-ship");
  hub.next = { status: 409, body: { error: "private", message: "app.js has a key or a token written in it, so it can't go on the internet" } };
  await app.press("id:live-app-yes");
  await app.waitFor("text:App.js has a key or a token written in it, so it can't go on the internet.");
  expect(app.shows("id:live-app-address")).toBe(true);
  await tell(app, "live-app-ship");
  hub.next = { body: live({ failed: "Cloudflare didn't answer. Try again in a moment." }) };
  await app.press("id:live-app-yes");
  await app.waitFor("text:Cloudflare didn't answer. Try again in a moment.");
  expect(app.shows("id:live-app-ship")).toBe(true);
});

test("the first time waits for a second person, who sees who asked", async () => {
  const asked = (id: string, name: string) => ({ state: "asked", asked: { view_id: "apv_1", number: 1, title: "Bars", by: { id, name }, at_ms: Date.now() } });
  const { app, hub } = await start({});
  await tell(app, "live-app-ship");
  hub.next = { body: asked("u", "Ada") };
  await app.press("id:live-app-yes");
  await app.waitFor("text:Waiting for the yes of someone else here, since anyone could open it.");
  expect(app.shows("id:live-app-ship")).toBe(false);
  await tell(app, "live-app-decline");
  await app.press("id:live-app-yes");
  await app.waitFor("id:live-app-ship");

  // Bo asked for the first version, and there is a newer one: the yes is to Bo's.
  const other = await start({ apps: [view(2), view(1)], live: asked("u2", "Bo") });
  await other.app.waitFor("text:Bo wants to put version 1 on the internet, just now. It takes your yes too, since anyone could open it.");
  await other.app.press("id:live-app-look");
  await other.app.waitUntil(() => other.app.openedUrls().includes("https://apps.test/v/one"));
  await tell(other.app, "live-app-ship");
  expect(other.app.texts().some((t) => t.startsWith("Put version 1 on the internet?"))).toBe(true);
  other.hub.next = { body: live({}) };
  await other.app.press("id:live-app-yes");
  await other.app.waitFor("id:live-app-address");
  expect(said(other.app).slice(1)).toEqual([["/v1/apps/apv_1/live", { public: true, instead_of: null }]]);
});

test("the yes is to what was on the screen when the question opened", async () => {
  const at_ms = Date.now();
  const { app, hub } = await start({ live: live({ state: "checking", version: 4, undo: { version: 3, at_ms } }) });
  await tell(app, "live-app-undo");
  // Somebody else puts another one live while the question is open.
  hub.live = live({ version: 5, view_id: "apv_9", undo: { version: 4, at_ms } });
  await app.waitFor("text:Live, put there just now by Ada. The version above isn't live yet.", { timeout: 6000 });
  hub.next = { status: 409, body: { error: "changed", message: "what is live changed meanwhile" } };
  await app.press("id:live-app-yes");
  await app.waitFor("text:What is live changed meanwhile.");
  expect(said(app)).toEqual([["/v1/live/app_1/undo", { to: 3 }]]);
});

test("a task that built two apps has a card for each", async () => {
  const { app } = await start({ apps: [view(2, "ada/bars:admin"), view(1)], live: live({}) });
  const many = (words: string) => app.texts().filter((t) => t === words).length;
  expect([many("Open the app"), many("Put it live"), many("Take it off")]).toEqual([2, 1, 1]);
});

test("Settings lists what is on the internet and takes it off", async () => {
  let there = true;
  const network = {
    [`GET ${HUB}/v1/live`]: () => ({ body: { apps: there ? [live({}), live({ id: "app_2", title: "Old", state: "off" })] : [] } }),
    [`POST ${HUB}/v1/live/app_1/off`]: () => ((there = false), { body: live({ state: "off" }) }),
  };
  const app = await open("./LiveAppsAlone.tsx", { network: network as never, width: 390, height: 900 });
  await app.waitFor("text:Bars");
  expect(app.shows("text:Old")).toBe(false);
  await app.press("id:live-app_1-off");
  await app.press("id:live-app_1-yes");
  await app.waitUntil(() => !app.shows("id:settings-live-apps"));
});

// APP-010: where Laelaps keeps the list at Cloudflare, who can open an app is a choice made here.
test("who can open an app is theirs to say, the first time and later", async () => {
  for (const width of [700, 390]) {
    const { app, hub } = await start({ choose: true }, width);
    await tell(app, "live-app-ship");
    await app.waitFor("text:Put version 1 on the internet? Everyone with the address can open it, or only the people here, after a sign-in. You can change that later.");
    hub.next = { body: live({ closed: true }) };
    await app.press("id:live-app-yes-shut");
    await app.waitFor("id:live-app-address");
    await tell(app, "live-app-door");
    await app.waitFor("text:Open it to everyone? Then anyone with the address can use it, without a sign-in.");
    hub.next = { body: live({ closed: false, state: "checking" }) };
    await app.press("id:live-app-yes");
    await app.waitFor("text:Sent. Checking that its page opens…");
    expect(app.shows("id:live-app-door")).toBe(false);
    hub.live = live({ closed: false });
    await app.waitFor("text:Only the people here", { timeout: 6000 });
    await tell(app, "live-app-door");
    hub.next = { body: live({ closed: true }) };
    await app.press("id:live-app-yes");
    await app.waitFor("text:Live, put there just now by Ada. Only people on the sign-in list can open it.");
    expect(said(app)).toEqual([
      ["/v1/apps/apv_1/live", { signed_in: true, instead_of: null }],
      ["/v1/live/app_1/door", { everyone: true, instead_of: 1 }],
      ["/v1/live/app_1/door", { everyone: false, instead_of: 1 }],
    ]);
  }
  // Until it was seen closed it isn't said to be, and it can be pressed once more.
  const closing = await start({ choose: true, live: live({ state: "checking", closed: false, closing: true }) });
  await closing.app.waitFor("text:Closing it. Until Laelaps has seen it closed, anyone with the address may still get in.");
  await tell(closing.app, "live-app-door");
  closing.hub.next = { body: live({ closed: true }) };
  await closing.app.press("id:live-app-yes");
  await closing.app.waitFor("text:Live, put there just now by Ada. Only people on the sign-in list can open it.");
  expect(said(closing.app)).toEqual([["/v1/live/app_1/door", { everyone: false, instead_of: 1 }]]);
  // An update leaves that as it is, and an app that keeps things has no such choice.
  const two = await start({ choose: true, apps: [view(2), view(1)], live: live({ closed: true }) });
  await tell(two.app, "live-app-ship");
  expect(two.app.shows("id:live-app-yes-shut")).toBe(false);
  two.hub.next = { body: live({ closed: true, version: 2, view_id: "apv_2" }) };
  await two.app.press("id:live-app-yes");
  await two.app.waitUntil(() => !two.app.shows("id:live-app-ask"));
  expect(said(two.app)).toEqual([["/v1/apps/apv_2/live", { signed_in: true, instead_of: 1, was_closed: true }]]);
  const kept = await start({ choose: true, live: live({ closed: true, server: true }) });
  await kept.app.waitFor("id:live-app-off");
  expect(kept.app.shows("id:live-app-door")).toBe(false);
});

test("opening an app to everyone waits for a second yes", async () => {
  const asks = (id: string, name: string) => ({ asked: { view_id: "apv_1", number: 1, title: "Bars", by: { id, name }, at_ms: Date.now() } });
  const mine = await start({ choose: true, live: live({ closed: true, ...asks("u", "Ada") }) });
  await mine.app.waitFor("text:Waiting for the yes of someone else here to open it to everyone.");
  expect(mine.app.shows("id:live-app-agree")).toBe(false);
  const other = await start({ choose: true, live: live({ closed: true, ...asks("u2", "Kim") }) });
  await other.app.waitFor("text:Kim wants to open it to everyone, just now. It takes your yes too.");
  await tell(other.app, "live-app-agree");
  other.hub.next = { body: live({ closed: false }) };
  await other.app.press("id:live-app-yes");
  await other.app.waitUntil(() => !other.app.shows("id:live-app-agree"));
  expect(said(other.app)).toEqual([["/v1/apps/apv_1/live", { public: true, instead_of: 1, was_closed: true }]]);
});

test("what an app saved can be deleted in Settings, off the internet, after a question", async () => {
  let app_1 = live({ state: "off", kept: true }) as Record<string, unknown>;
  const network = {
    [`GET ${HUB}/v1/live`]: () => ({ body: { apps: [app_1] } }),
    [`POST ${HUB}/v1/live/app_1/wipe`]: () => {
      app_1 = app_1.wipe ? live({ state: "sending", kept: true, wiping: true }) : live({ state: "off", kept: true, wipe: { by: { id: "u2", name: "Kim" }, at_ms: Date.now() } });
      return { body: app_1 };
    },
  };
  const app = await open("./LiveAppsAlone.tsx", { network: network as never, width: 390, height: 900 });
  await app.waitFor("text:Off the internet since just now. It still has what people saved.");
  expect(app.shows("id:live-app_1-open")).toBe(false);
  await app.press("id:live-app_1-wipe");
  await app.waitFor("text:Delete everything people saved in Bars? Nobody can bring it back. Its versions that saved things can't go live again either, and a new one starts empty.");
  await app.press("id:live-app_1-no");
  expect(said(app)).toEqual([]);
  await app.press("id:live-app_1-wipe");
  await app.press("id:live-app_1-yes");
  // As if Kim had asked first: it takes a yes of this person too.
  await app.waitFor("text:Kim wants to delete what people saved, just now. It takes your yes too.");
  await app.press("id:live-app_1-wipe");
  await app.press("id:live-app_1-yes");
  await app.waitFor("text:Off the internet. Deleting what people saved…");
  for (const button of ["open", "off", "wipe"]) expect(app.shows(`id:live-app_1-${button}`)).toBe(false);
  expect(said(app)).toEqual([["/v1/live/app_1/wipe", { yes: true }], ["/v1/live/app_1/wipe", { yes: true }]]);
});
