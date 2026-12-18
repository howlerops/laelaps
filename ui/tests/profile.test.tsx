// The person's UI profile (docs/ux/standard.md §11, ui/config/profile.ts) against a stub hub: a
// profile from GET /v1/ui/profile changes the theme, the layout, the keys and the palette; the
// cached copy and its ETag (304); a bad layer is skipped with a toast and the rest still apply;
// safe mode; reset. The folder and the shape checks: tests/profile-parts.test.ts.
import { expect, open, test } from "nsh/test";
import warm from "../schema/fixtures/valid/warm.json";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const machines = [{ machine_id: "m_1", name: "laptop", presence: { state: "online" } }];
const threads = [
  {
    thread_id: "th_wait",
    title: "pricing page",
    machine_id: "m_1",
    status: "waiting",
    pending_interrupts: [{ interrupt_id: "int_1", kind: "permission", title: "Allow pnpm db:migrate", options: [{ option_id: "allow", name: "Allow" }] }],
  },
  { thread_id: "th_run", title: "website", machine_id: "m_1", status: "running" },
];
const base = {
  [`GET ${HUB}/v1/machines`]: { body: { machines } },
  [`GET ${HUB}/v1/threads`]: { body: { threads } },
  [`GET ${HUB}/healthz`]: { body: { name: "hub" } },
  [`GET ${HUB}/v1/threads/*/events*`]: { body: "", open: true },
  [`GET ${HUB}/v1/threads/*`]: { body: { thread_id: "th_run", status: "running", events: [] } },
};
const stored = (body: unknown) => ({ body: { profile: body, version: 3, updated_at_ms: Date.now() - 120_000, etag: "e3" }, headers: { etag: '"e3"' } });
const storage = (extra: Record<string, string> = {}) => ({ "sm.hub": HUB, "sm.session": SESSION, ...extra });
const wide = { width: 1440, height: 900 };
type App = Awaited<ReturnType<typeof open>>;
const sidebarColour = (app: App) => app.viewStyle("id:sidebar")?.backgroundColor?.toLowerCase() ?? "";
const above = (app: App, a: string, b: string) => (app.layout(a)?.y ?? 0) < (app.layout(b)?.y ?? 0);
/** Runs `step`; false when the target does not support it (`ERR_NSH_TEST_UNSUPPORTED`: a headless-only
 * step under `--target tui` or `web`). */
async function headlessOnly(step: () => Promise<unknown>): Promise<boolean> {
  try {
    await step();
    return true;
  } catch (error) {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return false;
    throw error;
  }
}

test("a profile from the hub changes the theme, the layout, the keys and the palette", async () => {
  const app = await open("../App.tsx", { storage: storage(), network: { ...base, [`GET ${HUB}/v1/ui/profile`]: stored(warm) }, ...wide });
  await app.waitFor("id:needs-th_wait");
  // The warm theme's sidebar colour.
  await app.waitUntil(() => sidebarColour(app).startsWith("#1b1714"));
  // Machines first, then Needs you.
  expect(above(app, "id:machine-m_1", "id:needs-th_wait")).toBe(true);
  // keys.json: the palette moved to mod+p.
  await app.waitUntil(() => app.texts().some((t) => /^(⌘|⌃|Ctrl\+)P$/.test(t)));
  await app.keyboard.press("mod+k");
  expect(app.shows("id:palette")).toBe(false);
  await app.keyboard.press("mod+p");
  await app.waitFor("id:palette");
  // The prompt command shows; the `sm` one only where `sm` runs: a terminal (`--target tui`, where
  // icons are glyphs such as "⌕"), not a phone (headless) or the web.
  await app.waitFor("text:Run the tests");
  const terminal = app.texts().includes("⌕");
  expect(app.shows("text:Reset my UI files")).toBe(terminal);
  // The last good profile is cached with its ETag for the next launch.
  expect(JSON.parse(app.storage()["sm.uiProfile"]).etag).toBe("e3");
});

test("a prompt command sends its prompt to the session on screen", async () => {
  const sent: string[] = [];
  const app = await open("../App.tsx", {
    storage: storage(),
    network: {
      ...base,
      [`GET ${HUB}/v1/ui/profile`]: stored(warm),
      [`POST ${HUB}/v1/threads/th_run/prompts`]: (request) => {
        sent.push(request.body ?? "");
        return { body: { status: "started" } };
      },
    },
    ...wide,
  });
  await app.waitFor("id:session-th_run");
  await app.waitUntil(() => sidebarColour(app).startsWith("#1b1714"));
  await app.press("id:session-th_run");
  await app.waitFor("id:composer");
  await app.keyboard.press("mod+t");
  await app.waitUntil(() => sent.length === 1);
  expect(JSON.parse(sent[0]).parts).toEqual([{ type: "text", text: "Run the tests and fix what fails." }]);
  await app.waitFor("text:Sent to website.");
});

test("the cached profile applies at launch, and a 304 keeps it", async () => {
  const seen: string[] = [];
  const cache = JSON.stringify({ profile: warm, version: 3, updated_at_ms: 1, etag: "e3" });
  const app = await open("../App.tsx", {
    storage: storage({ "sm.uiProfile": cache }),
    network: {
      ...base,
      [`GET ${HUB}/v1/ui/profile`]: (request) => {
        seen.push(request.headers["if-none-match"] ?? "");
        return { status: 304 };
      },
    },
    ...wide,
  });
  await app.waitFor("id:needs-th_wait");
  await app.waitUntil(() => seen.length > 0);
  expect(seen[0]).toBe('"e3"');
  expect(sidebarColour(app).startsWith("#1b1714")).toBe(true);
  expect(above(app, "id:machine-m_1", "id:needs-th_wait")).toBe(true);
  await app.press("id:settings");
  await app.waitFor("text:/^Customized by your UI profile · version 3/");
});

test("a theme nsh cannot read is skipped with a toast; the theme shown and the other layers stay", async () => {
  const bad = { ...warm, themes: { warm: { cssVars: { dark: { background: "not-a-colour" } } } } };
  const app = await open("../App.tsx", { storage: storage(), network: { ...base, [`GET ${HUB}/v1/ui/profile`]: stored(bad) }, ...wide });
  await app.waitFor("id:needs-th_wait");
  await app.waitFor("text:/^Skipped themes\\/warm.json/");
  expect(sidebarColour(app).startsWith("#111215")).toBe(true);
  // The layout still applied.
  await app.waitUntil(() => above(app, "id:machine-m_1", "id:needs-th_wait"));
});

test("a theme that hides the focus ring is refused, whatever its source", async () => {
  const dark = { ...warm.themes.warm.cssVars.dark, ring: "#1b1714" };
  const hidden = { ...warm, themes: { warm: { cssVars: { dark } } } };
  const app = await open("../App.tsx", { storage: storage(), network: { ...base, [`GET ${HUB}/v1/ui/profile`]: stored(hidden) }, ...wide });
  await app.waitFor("id:needs-th_wait");
  await app.waitFor("text:/^Skipped themes\\/warm.json: the focus ring \\(ring\\) on background/");
  expect(sidebarColour(app).startsWith("#111215")).toBe(true);
});

test("a 404 means the defaults", async () => {
  const app = await open("../App.tsx", {
    storage: storage({ "sm.uiProfile": JSON.stringify({ profile: warm, version: 3, updated_at_ms: 1, etag: "e3" }) }),
    network: { ...base, [`GET ${HUB}/v1/ui/profile`]: { status: 404, body: { error: "not_found" } } },
    ...wide,
  });
  await app.waitFor("id:needs-th_wait");
  await app.waitUntil(() => sidebarColour(app).startsWith("#111215"));
  expect(above(app, "id:needs-th_wait", "id:machine-m_1")).toBe(true);
  expect(app.storage()["sm.uiProfile"]).toBeUndefined();
});

test("Reset to defaults deletes the hub's copy after a confirm", async () => {
  let deleted = 0;
  const app = await open("../App.tsx", {
    storage: storage(),
    network: {
      ...base,
      [`GET ${HUB}/v1/ui/profile`]: () => (deleted ? { status: 404, body: {} } : stored(warm)),
      [`DELETE ${HUB}/v1/ui/profile`]: () => {
        deleted += 1;
        return { body: { deleted: true } };
      },
    },
    ...wide,
  });
  await app.waitUntil(() => sidebarColour(app).startsWith("#1b1714"));
  await app.press("id:settings");
  await app.waitFor("text:/^Customized by your UI profile · version 3 · updated 2m ago/");
  await app.press("id:settings-reset-ui");
  await app.waitFor("id:reset-ui-dialog");
  expect(deleted).toBe(0);
  await app.press("id:reset-ui-confirm");
  await app.waitUntil(() => deleted === 1);
  await app.waitFor("text:The built-in look and layout.");
  await app.waitUntil(() => sidebarColour(app).startsWith("#111215"));
});

test("an appearance chosen in the app wins until the next profile version", async () => {
  let version = 3;
  const app = await open("../App.tsx", {
    storage: storage(),
    network: {
      ...base,
      [`GET ${HUB}/v1/ui/profile`]: () => ({ body: { profile: warm, version, updated_at_ms: 1, etag: `e${version}` } }),
    },
    ...wide,
  });
  await app.waitUntil(() => sidebarColour(app).startsWith("#1b1714"));
  await app.press("id:settings");
  await app.press("id:appearance-light");
  await app.waitUntil(() => app.accessibility("id:appearance-light")?.selected === true);
  // A new version arrives (the app comes back to the front): it names dark again.
  version = 4;
  // Moving the app to the background is headless only; elsewhere this part is skipped.
  if (!(await headlessOnly(() => app.setLifecycle("background")))) return;
  await app.setLifecycle("active");
  await app.waitUntil(() => app.accessibility("id:appearance-dark")?.selected === true, { timeout: 4000 });
});

test("safe mode: ?safe starts with the built-in UI, says so, and can be left", async () => {
  let asked = 0;
  // Stand-ins for nsh's exports are headless only.
  let app!: App;
  const opened = await headlessOnly(async () => {
    app = await open("../App.tsx", {
    storage: storage({ "sm.uiProfile": JSON.stringify({ profile: warm, version: 3, updated_at_ms: 1, etag: "e3" }) }),
    network: {
      ...base,
      [`GET ${HUB}/v1/ui/profile`]: () => {
        asked += 1;
        return stored(warm);
      },
    },
    platform: "web",
    // The page's address (headless, the web has none of its own).
    modules: { nsh: { "UrlScheme.url": `${HUB}/?safe`, "UrlScheme.setUrl": null } },
    ...wide,
  });
  });
  if (!opened) return;
  await app.waitFor("id:safe-banner");
  await app.waitFor("text:Safe mode · Your UI profile is off");
  await app.waitFor("id:needs-th_wait");
  expect(sidebarColour(app).startsWith("#111215")).toBe(true);
  expect(asked).toBe(0);
  await app.press("id:safe-leave");
  await app.waitFor("id:safe-banner", { state: "gone" });
  await app.waitUntil(() => sidebarColour(app).startsWith("#1b1714"));
});
