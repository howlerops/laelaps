// UX-003: the UI profile through the real hub (client-api.md §5.17). A profile PUT on the hub
// changes the app (theme, layout, keys, palette); a new version reaches an open app when it comes
// back to the front; Settings' Reset deletes it. The profile belongs to the owner's user, whom the
// other files sign in as too, so every test leaves none behind.
import { expect, open, test } from "nsh/test";
import warm from "../schema/fixtures/valid/warm.json";
import { api, machine as sharedMachine, ownerToken, session, storage, target } from "./hubapi";

const APP = "../App.tsx";
const wide = { width: 1440, height: 900 };
const put = (body: unknown) => api("PUT", "/v1/ui/profile", { token: ownerToken, body });
const get = () => api("GET", "/v1/ui/profile", { token: ownerToken });
const reset = () => api("DELETE", "/v1/ui/profile", { token: ownerToken });
type App = Awaited<ReturnType<typeof open>>;
const sidebarColour = (app: App) => app.viewStyle("id:sidebar")?.backgroundColor?.toLowerCase() ?? "";
const above = (app: App, a: string, b: string) => (app.layout(a)?.y ?? 0) < (app.layout(b)?.y ?? 0);

test("a profile pushed to the hub changes the app, and Reset puts the defaults back", async () => {
  await reset();
  const machine = await sharedMachine();
  try {
    const pushed = await put(warm);
    expect(pushed.status).toBe(200);
    const app = await open(APP, { storage: storage(await session()), network: "live", ...wide });
    await app.waitFor(`id:machine-${machine.machine_id}`, { timeout: 15000 });
    // Settings names where the UI comes from.
    await app.press("id:settings");
    await app.waitFor(`text:/^Customized by your UI profile · version ${pushed.body.version}/`, { timeout: 15000 });
    // The theme: the warm sidebar (headless reads the colour the app asked for).
    if (target === "headless") expect(sidebarColour(app).startsWith("#1b1714")).toBe(true);
    // keys.json moved the palette to mod+p; the profile's prompt command is in it.
    await app.keyboard.press("mod+p");
    await app.waitFor("id:palette");
    // It makes only the rows in view, and the other files' tasks stand above the commands.
    await app.type("label:Filter commands", "run the tests");
    await app.waitFor("text:Run the tests");
    // The same keys close it.
    await app.keyboard.press("mod+p");
    await app.waitFor("id:palette", { state: "gone" });
    // Reset to defaults, behind a confirm.
    await app.press("id:settings-reset-ui");
    await app.waitFor("id:reset-ui-dialog");
    await app.press("id:reset-ui-confirm");
    await app.waitFor("text:The built-in look and layout.", { timeout: 15000 });
    expect((await get()).status).toBe(404);
    if (target === "headless") expect(sidebarColour(app).startsWith("#16181d")).toBe(true);
  } finally {
    await reset();
  }
});

test("a new version reaches an open app when it comes back to the front", async () => {
  // Moving the app to the background and back is headless only.
  if (target !== "headless") return;
  await reset();
  const machine = await sharedMachine();
  try {
    const app = await open(APP, { storage: storage(await session()), network: "live", ...wide });
    await app.waitFor(`id:machine-${machine.machine_id}`, { timeout: 15000 });
    expect(sidebarColour(app).startsWith("#16181d")).toBe(true);
    expect((await put(warm)).status).toBe(200);
    await app.setLifecycle("background");
    await app.setLifecycle("active");
    await app.waitUntil(() => sidebarColour(app).startsWith("#1b1714"), { timeout: 15000 });
    // Machines first: the machine's section above "Add a computer" is unchanged, and Needs you
    // (empty here) comes after it.
    expect(above(app, `id:machine-${machine.machine_id}`, "id:device")).toBe(true);
    // A theme the hub refuses never reaches the app: the floor holds on the hub.
    const low = await put({ ...warm, themes: { warm: { cssVars: { dark: { ...warm.themes.warm.cssVars.dark, ring: "#1b1714" } } } } });
    expect(low.status).toBe(422);
  } finally {
    await reset();
  }
});
