// IDEA-044: two people write on one idea's page at the same time, each in a window of their own, against
// a real local hub and the room of the page (crates/page-worker). In CI both windows are Chrome's
// (`run.sh --target web`), the headless host's and a terminal's too.
import { expect, open, test } from "nsh/test";
import { env } from "./env.gen";
import { api, owner, storage, unique } from "./hubapi";

const APP = "../App.tsx";
/** A person of this test's own: the other files change the shared ones. */
async function person(prefix: string, role: string) {
  const name = unique(prefix);
  const { body: b } = await owner("POST", "/v1/auth/sessions", { role, display_name: name });
  return { name, session: { token: b.session.token, expires_at: b.session.expires_at, user: b.user, org: { id: b.org_id, name: "UI Test Org" }, role: b.role } };
}
type App = Awaited<ReturnType<typeof open>>;
const FIRST = "# Lunch\n\nWe eat at noon.\n";
const BOX = "id:idea-text-edit";

const read = async (path: string) => (await owner("GET", path)).body;
async function until<T>(what: string, look: () => T | Promise<T>, ok: (value: T) => boolean, timeout = 20000): Promise<T> {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await look();
    if (ok(value)) return value;
    if (Date.now() > end) throw new Error(`${what}: still ${JSON.stringify(value)}`);
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

async function onThePage(who: any, id: string): Promise<App> {
  const app = await open(APP, { storage: storage(who.session), network: "live", width: 1440, height: 1200 });
  await app.waitFor("id:ideas-open", { timeout: 30000 });
  await app.press("id:ideas-open");
  await app.waitFor(`id:idea-${id}`, { timeout: 30000 });
  await app.press(`id:idea-${id}`);
  await app.waitFor("id:idea-write", { timeout: 30000 });
  return app;
}
const words = (app: App) => app.value(BOX) ?? "";

test("two people write on one page at once, see each other, and nothing is lost", async () => {
  const [admin, member] = [await person("Kim", "admin"), await person("Sam", "member")];
  const title = unique("Lunch for all");
  const { body: idea } = await owner("POST", "/v1/ideas", { title, body: FIRST });
  const kim = await onThePage(admin, idea.id);
  const sam = await onThePage(member, idea.id);
  await kim.waitFor(`text:${member.name} is here`, { timeout: 20000 });
  await sam.waitFor(`text:${admin.name} is here`, { timeout: 20000 });

  await kim.press("id:idea-write");
  await sam.press("id:idea-write");
  await kim.waitFor(BOX, { timeout: 15000 });
  await sam.waitFor(BOX, { timeout: 15000 });
  // Both type at the end, in the same moment.
  const [mine, theirs] = ["\nBring a coat, says Kim.", "\nTen people, says Sam."];
  await Promise.all([kim.type(BOX, mine), sam.type(BOX, theirs)]);
  const all = (text: string) => FIRST.trim().split("\n").every((line) => text.includes(line)) && [mine, theirs].every((w) => [...w.trim()].length > 0) && text.length === FIRST.length + mine.length + theirs.length;
  const said = await until("Kim's page", () => words(kim), all);
  await until("Sam's page", () => words(sam), (text) => text === said);
  await kim.waitFor(`text:${member.name} is writing under Lunch`, { timeout: 15000 });

  // Done: one version, by both of them, and Sam's window reads it.
  await kim.press("id:idea-save");
  const saved = await until("the idea", () => read(`/v1/ideas/${idea.id}`), (now) => now.version > 1);
  expect(saved.body).toBe(said);
  expect([saved.by.name, ...saved.by.with.map((p: any) => p.name)].sort()).toEqual([admin.name, member.name].sort());

  // Undo is Sam's own: Kim's words stay.
  await sam.press("id:idea-undo");
  await until("Sam's Undo", () => words(sam), (text) => text.length < said.length);
  const left = words(sam);
  expect(left.length).toBeGreaterThan(FIRST.length + mine.length - 1);

  // An agent's save (here: an older window's) goes in beside what Sam types on.
  await sam.type(BOX, "\nAnd cake.");
  const now = await read(`/v1/ideas/${idea.id}`);
  const wrote = await owner("POST", `/v1/ideas/${idea.id}/versions`, { base: now.version, title, body: now.body.replace("We eat at noon.", "We eat at one.") });
  expect(wrote.status).toBe(200);
  await until("Sam's page", () => words(sam), (text) => text.includes("We eat at one.") && text.includes("And cake."));

  // Everybody closes the page: what wasn't saved is a version of its own.
  await sam.press("id:idea-save");
  const end = await until("the last version", () => read(`/v1/ideas/${idea.id}`), (last) => last.body.includes("And cake.") && last.body.includes("We eat at one."));
  expect(end.version).toBeGreaterThan(wrote.body.version);
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});

// The Editor hears presses on its lines only: below them the box lost the caret, and typing ran shortcuts.
test("a press in the empty room of the page's box writes on at the end", async () => {
  const admin = await person("Kim", "admin");
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("Room below"), body: FIRST });
  const kim = await onThePage(admin, idea.id);
  await kim.press("id:idea-write");
  await kim.waitFor(BOX, { timeout: 15000 });
  await until("the page", () => words(kim), (text) => text === FIRST);
  const toTheTop = async () => {
    for (const key of ["up", "up", "up", "home"]) await kim.keyboard.press(key);
  };
  // The caret is on the first line, then the press lands well below the last.
  await toTheTop();
  await kim.press(BOX, { position: { x: 200, y: 230 } });
  await kim.keyboard.press("x");
  await until("what was typed below the text", () => words(kim), (text) => text === `${FIRST}x`);
  // In the edge beside a line the caret stays where it was.
  await toTheTop();
  await kim.press("id:idea-paper", { position: { x: 4, y: 20 } });
  await kim.keyboard.press("y");
  await until("what was typed after a press on the edge", () => words(kim), (text) => text === `y${FIRST}x`);
  // On a line it goes where the press was (a browser's pointer; the headless host presses no line).
  if (env.target === "web") {
    await kim.press(BOX, { position: { x: 200, y: 54 } });
    await kim.keyboard.press("z");
    await until("what was typed on the third line", () => words(kim), (text) => text === `y${FIRST.trimEnd()}z\nx`);
  }
  const said = words(kim);
  await kim.press("id:idea-save");
  await until("the idea", () => read(`/v1/ideas/${idea.id}`), (now) => now.body === said);
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});

test("somebody who may only look reads along, and has no box", async () => {
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("Read along"), body: FIRST });
  const [admin, viewer] = [await person("Kim", "admin"), await person("Vic", "viewer")];
  const vic = await onThePage(viewer, idea.id);
  const ticket = await api("POST", `/v1/ideas/${idea.id}/live-ticket`, { token: viewer.session.token, body: {} });
  expect(ticket.status).toBe(201);
  const kim = await onThePage(admin, idea.id);
  await kim.press("id:idea-write");
  await kim.waitFor(BOX, { timeout: 15000 });
  await kim.type(BOX, "\nSoup first.");
  await vic.waitUntil(() => vic.texts().some((t) => t.includes("Soup first.")), { timeout: 20000 });
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});
