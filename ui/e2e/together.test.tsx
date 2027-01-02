// IDEA-044: two people write on one idea's page at the same time, each in a window of their own, against
// a real local hub and the room of the page (crates/page-worker). In CI both windows are Chrome's
// (`run.sh --target web`), the headless host's and a terminal's too.
import { expect, open, test } from "nsh/test";
import { env } from "./env.gen";
import { api, computer, owner, storage, unique } from "./hubapi";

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

/** A way to the hub of one window's own, whose live line a test can slow down and cut (rcctl.mjs). */
async function ownLine(live: string, ms = 0) {
  const { base } = await computer("/slow");
  const set = (now: string, late = 0) => computer("/line", { base, live: now, ms: late });
  await set(live, ms);
  return { base, set };
}

async function onThePage(who: any, id: string, base?: string): Promise<App> {
  const app = await open(APP, { storage: { ...storage(who.session), ...(base ? { "sm.hub": base } : {}) }, network: "live", width: 1440, height: 1200 });
  await app.waitFor("id:ideas-open", { timeout: 30000 });
  await app.press("id:ideas-open");
  await app.waitFor(`id:idea-${id}`, { timeout: 30000 });
  await app.press(`id:idea-${id}`);
  await app.waitFor("id:idea-write", { timeout: 30000 });
  return app;
}
const words = (app: App) => app.value(BOX) ?? "";

/** How often `words` stand in a text: once is what everybody wants of what they typed. */
const times = (text: string, said: string) => text.split(said).length - 1;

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
  await kim.press(BOX, { position: { x: 200, y: 130 } });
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

// The line to the room comes a moment after the page, later on a slow connection, and drops now and then.
// None of that is the writer's to know: the box they press for is the page's, and what they type gets there.
test("words typed before the line is there go to the others by themselves, from the same box", async () => {
  const [admin, member] = [await person("Kim", "admin"), await person("Sam", "member")];
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("Slow line"), body: FIRST });
  const kim = await onThePage(admin, idea.id);
  const line = await ownLine("slow", 4000);
  const sam = await onThePage(member, idea.id, line.base);
  await sam.press("id:idea-write");
  await sam.waitFor(BOX, { timeout: 15000 });
  await sam.type(BOX, "\nTen people.");
  // Kim writes meanwhile, and Sam's line comes while Sam is in the box.
  await kim.press("id:idea-write");
  await kim.waitFor(BOX, { timeout: 15000 });
  await kim.type(BOX, "\nBring a coat.");
  await until("Kim's page", () => words(kim), (text) => text.includes("Ten people.") && text.includes("Bring a coat."));
  await until("Sam's page", () => words(sam), (text) => text === words(kim));
  await sam.type(BOX, " Or more.");
  await until("Kim's page", () => words(kim), (text) => text.includes("Or more."));
  expect(words(sam)).toBe(words(kim));
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});

test("a page opened with no line catches up once there is one, and reads what was saved until then", async () => {
  const [admin, viewer] = [await person("Kim", "admin"), await person("Vic", "viewer")];
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("No line"), body: FIRST });
  const line = await ownLine("cut");
  const vic = await onThePage(viewer, idea.id, line.base);
  const since = Date.now();
  const wrote = await owner("POST", `/v1/ideas/${idea.id}/versions`, { base: 1, title: idea.title, body: `${FIRST}Saved first.\n` });
  expect(wrote.status).toBe(200);
  await vic.waitUntil(() => vic.texts().some((t) => t.includes("Saved first.")), { timeout: 15000 });
  const kim = await onThePage(admin, idea.id);
  // A line that took this long was given up once, for as long as the page was open.
  await new Promise((resolve) => setTimeout(resolve, Math.max(0, since + 6500 - Date.now())));
  await line.set("on");
  await kim.press("id:idea-write");
  await kim.waitFor(BOX, { timeout: 15000 });
  await kim.type(BOX, "\nSoup first.");
  await vic.waitUntil(() => vic.texts().some((t) => t.includes("Soup first.")), { timeout: 20000 });
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});

test("a line that drops while somebody writes takes nothing with it: the words and the title get there", async () => {
  const [admin, member] = [await person("Kim", "admin"), await person("Sam", "member")];
  const title = unique("Dropped line");
  const { body: idea } = await owner("POST", "/v1/ideas", { title, body: FIRST });
  const kim = await onThePage(admin, idea.id);
  const line = await ownLine("on");
  const sam = await onThePage(member, idea.id, line.base);
  await sam.waitFor(`text:${admin.name} is here`, { timeout: 20000 });
  await sam.press("id:idea-write");
  await sam.waitFor(BOX, { timeout: 15000 });
  await line.set("cut");
  await sam.type(BOX, "\nTen people.");
  await sam.type("id:idea-title", " on Friday");
  await kim.press("id:idea-write");
  await kim.waitFor(BOX, { timeout: 15000 });
  await kim.type(BOX, "\nBring a coat.");
  await new Promise((resolve) => setTimeout(resolve, 2500));
  expect(words(sam)).toContain("Ten people.");
  await line.set("on");
  await until("Kim's page", () => words(kim), (text) => text.includes("Ten people.") && text.includes("Bring a coat."));
  const all = await until("Sam's page", () => words(sam), (text) => text === words(kim));
  expect([FIRST.trim(), "Ten people.", "Bring a coat."].map((said) => times(all, said))).toEqual([1, 1, 1]);
  expect(all.length).toBe(`${FIRST}\nTen people.\nBring a coat.`.length);
  await until("the title", () => kim.value("id:idea-title"), (text) => text === `${title} on Friday`);
  expect(sam.value("id:idea-title")).toBe(`${title} on Friday`);
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});

test("words that got there, though the answer never came back, are there once when the line is back", async () => {
  const [admin, member] = [await person("Kim", "admin"), await person("Sam", "member")];
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("Lost answer"), body: FIRST });
  const line = await ownLine("on");
  const [kim, sam] = [await onThePage(admin, idea.id), await onThePage(member, idea.id, line.base)];
  for (const app of [kim, sam]) {
    await app.press("id:idea-write");
    await app.waitFor("text:Saved.", { timeout: 15000 });
  }
  await line.set("deaf");
  await sam.type(BOX, "\nTen people.");
  await until("Kim's page", () => words(kim), (text) => text.includes("Ten people."));
  await line.set("on");
  await kim.type(BOX, "\nBring a coat.");
  await sam.type(BOX, "\nAnd cake.");
  const said = ["Ten people.", "Bring a coat.", "And cake."];
  const all = await until("Sam's page", () => words(sam), (text) => text === words(kim) && said.every((w) => text.includes(w)));
  expect([FIRST.trim(), ...said].map((w) => times(all, w))).toEqual([1, 1, 1, 1]);
  expect(all.length).toBe(`${FIRST}\n${said.join("\n")}`.length);
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});

test("words whose answer was lost are there once, also when everybody left meanwhile", async () => {
  const [admin, member] = [await person("Kim", "admin"), await person("Sam", "member")];
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("All left"), body: FIRST });
  const line = await ownLine("on");
  const [kim, sam] = [await onThePage(admin, idea.id), await onThePage(member, idea.id, line.base)];
  for (const app of [kim, sam]) {
    await app.press("id:idea-write");
    await app.waitFor("text:Saved.", { timeout: 15000 });
  }
  await line.set("deaf");
  await sam.type(BOX, "\nTen people.");
  await until("Kim's page", () => words(kim), (text) => text.includes("Ten people."));
  await line.set("cut");
  await kim.type(BOX, "\nBring a coat.");
  // Kim goes back to the ideas, so nobody is there, and the room forgets the text once it is saved.
  await kim.press("id:idea-save");
  await until("the idea", () => read(`/v1/ideas/${idea.id}`), (now) => now.body.includes("Bring a coat."));
  await kim.press("id:ideas-open");
  await until("the others", () => kim.shows(`id:idea-page-${idea.id}`), (shows) => !shows);
  await new Promise((resolve) => setTimeout(resolve, 1000));
  await line.set("on");
  const said = ["Ten people.", "Bring a coat."];
  const all = await until("Sam's page", () => words(sam), (text) => said.every((w) => text.includes(w)));
  expect([FIRST.trim(), ...said].map((w) => times(all, w))).toEqual([1, 1, 1]);
  expect(all.length).toBe(`${FIRST}\n${said.join("\n")}`.length);
  await owner("DELETE", `/v1/ideas/${idea.id}`);
}, 60000);

test("a line that died without a word is found out, and what was typed gets there, Done too", async () => {
  const member = await person("Sam", "member");
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("Dead line"), body: FIRST });
  const line = await ownLine("on");
  const sam = await onThePage(member, idea.id, line.base);
  await sam.press("id:idea-write");
  await sam.waitFor(BOX, { timeout: 15000 });
  // The line is there, and there is nothing to say yet.
  await sam.waitFor("text:Saved.", { timeout: 15000 });
  // The socket stays open and carries nothing; a new one would.
  await line.set("dead");
  await line.set("on");
  await sam.type(BOX, "\nTen people.");
  const said = words(sam);
  await sam.press("id:idea-save");
  await until("the idea", () => read(`/v1/ideas/${idea.id}`), (now) => now.version > 1 && now.body === said);
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});

test("where no line ever comes, Done saves the page all the same", async () => {
  const member = await person("Sam", "member");
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("Never a line"), body: FIRST });
  const line = await ownLine("cut");
  const sam = await onThePage(member, idea.id, line.base);
  await sam.press("id:idea-write");
  await sam.waitFor(BOX, { timeout: 15000 });
  await sam.type(BOX, "\nTen people.");
  const said = words(sam);
  // Past the time a first answer may take: the box is still the same one.
  await new Promise((resolve) => setTimeout(resolve, 7000));
  expect(words(sam)).toBe(said);
  await sam.press("id:idea-save");
  const saved = await until("the idea", () => read(`/v1/ideas/${idea.id}`), (now) => now.version > 1);
  expect(saved.body).toBe(said);
  // And when it comes after all, nothing is there twice.
  await line.set("on");
  await new Promise((resolve) => setTimeout(resolve, 6000));
  expect((await read(`/v1/ideas/${idea.id}`)).body).toBe(said);
  await owner("DELETE", `/v1/ideas/${idea.id}`);
});
