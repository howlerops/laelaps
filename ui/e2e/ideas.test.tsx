// IDEA-005: an idea from the first words to the page that Teumi changed, in the app against a real
// local hub. The computer is `sm rc` itself, paired through the device flow, with a scripted Teumi on
// its PATH (teumi-mock.mjs) that works only through the tools the hub gives it. The first test runs
// it all; the later ones look at what it left.
import { expect, open, test } from "nsh/test";
import { env } from "./env.gen";
import { api, computer, owner, pairMachine, session, storage, unique } from "./hubapi";

const APP = "../App.tsx";
type App = Awaited<ReturnType<typeof open>>;
const says = (app: App, words: string, timeout = 30000) => app.waitUntil(() => app.texts().some((t) => t.includes(words)), { timeout });
const pressWhenThere = async (app: App, id: string, timeout = 30000) => {
  await app.waitFor(id, { timeout });
  await app.press(id);
};

async function until<T>(what: string, read: () => Promise<T>, ok: (value: T) => boolean, timeout = 30000): Promise<T> {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await read();
    if (ok(value)) return value;
    if (Date.now() > end) throw new Error(`${what}: still ${JSON.stringify(value)}`);
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}
const read = async (path: string) => {
  const reply = await owner("GET", path);
  if (reply.status !== 200) throw new Error(`GET ${path} answered ${reply.status}`);
  return reply.body;
};

/** The other files share this hub, and its lists: nothing of this one stays in them. */
const tidy = async (machineId: string) => {
  const { threads } = await read("/v1/threads");
  for (const t of threads.filter((t: any) => t.machine_id === machineId)) await owner("DELETE", `/v1/threads/${t.thread_id}`);
  await owner("DELETE", `/v1/machines/${machineId}`);
};

type Machine = { machine_id: string; credential: string };
const serve = async (machine: Machine) => {
  await computer("/serve", { machine_id: machine.machine_id, credential: machine.credential }, 60000);
  await until("the computer", () => read("/v1/machines"), (all) => all.machines.some((m: any) => m.machine_id === machine.machine_id && m.presence?.state === "online"), 60000);
};

const story = async (machine: Machine) => {
  await serve(machine);

  // Somebody else's idea: what Teumi must not reach from this one.
  const other = (await owner("POST", "/v1/ideas", { title: "Not this one", body: "Keep out." })).body;
  const app = await open(APP, { storage: storage(await session()), network: "live", width: 1440, height: 900 });
  await pressWhenThere(app, "id:ideas-open");
  const title = unique("Talk it, then build it");
  // What is typed goes to Teumi by itself: it writes the page, after the yes it needs here, and asks.
  await app.waitFor("id:idea-new");
  await app.type("id:idea-new", `${title}: You say it out loud.`);
  await app.press("id:idea-start");
  await app.waitFor("text:Let Teumi update the page?", { timeout: 60000 });
  expect(app.shows("id:idea-body")).toBe(false);
  await app.press("text:/^Yes, this once$/");
  await says(app, "Who is it for?");
  // Its answers are buttons (IDEA-041), and a press is the next message.
  await app.waitFor("id:answer-2", { timeout: 30000 });
  await app.waitFor("id:answer-decide");
  await app.press("id:answer-2");
  await says(app, "Question 2, version 2, no change.");
  expect(app.texts()).toContain("A whole team");
  expect(app.shows("id:answers")).toBe(false);
  await app.waitFor("id:idea-text", { timeout: 30000 });
  const idea = (await read("/v1/ideas")).ideas.find((i: any) => i.title === title);

  await app.press("id:idea-add");
  await pressWhenThere(app, "id:talk-paste");
  await app.waitFor("id:talk-text");
  await app.type("id:talk-text", "Keith: I talk for an hour and then it's gone.\nJacob: Gone how?\nKeith: Gone. It should keep my words.");
  await app.press("id:talk-add");
  await app.waitFor("id:talk-words", { timeout: 30000 });
  // Its thoughts, picked by Teumi and copied by the hub: the speaker's words, and no doubles.
  await app.press("id:talk-split");
  await app.waitFor("text:Let Teumi keep what it picked out?", { timeout: 60000 });
  await app.press("text:/^Yes, this once$/");
  await says(app, "Saved 2 thoughts. Again: Saved 0 thoughts. 2 more overlap");
  await says(app, "2 picked out so far");
  const { thoughts } = await read(`/v1/ideas/${idea.id}/thoughts`);
  expect(thoughts.map((t: any) => t.words)).toEqual(["Keith: I talk for an hour and then it's gone.", "It should keep my words."]);
  await app.press("id:back");
  await app.waitFor(`id:thought-${thoughts[1].id}`);
  await app.press(`id:thought-delete-${thoughts[1].id}`);
  await pressWhenThere(app, "id:idea-dialog-yes");
  await until("the thoughts", () => read(`/v1/ideas/${idea.id}/thoughts`), (all) => all.thoughts.length === 1);

  // Questions in a row are one conversation; the first thing asked brought the page along.
  const ask = async (words: string) => {
    await app.type("id:ask-text", words);
    await app.press("id:ask-send");
  };
  await ask("Who is it for?");
  await says(app, "Question 4, version 2, no change. Tools: idea_read, idea_read_talk, idea_save_page, idea_save_thoughts", 60000);
  await ask("And what then?");
  await says(app, "Question 5, version 2, no change.");
  // Somebody changes the page meanwhile: the next question has the newest words.
  const theirs = await owner("POST", `/v1/ideas/${idea.id}/versions`, { base: 2, title, body: "You say it out loud. It listens." });
  expect(theirs.status).toBe(200);
  await ask("Still the same?");
  await says(app, "Question 6, version 3, with the page.");

  // It asks before it changes the page, and nothing changes until the yes.
  await ask("Add a line: It keeps your words.");
  await app.waitFor("text:Let Teumi update the page?", { timeout: 30000 });
  expect((await read(`/v1/ideas/${idea.id}`)).version).toBe(3);
  await app.press("text:/^Yes, this once$/");
  await says(app, "Done. Saved: the page is at version 4 now.");
  await says(app, "Changed by Teumi, for you");
  const now = await read(`/v1/ideas/${idea.id}`);
  expect(now.body).toBe("You say it out loud. It listens.\n\nIt keeps your words.");
  expect(now.by.agent).toBe("teumi");

  // "Show me" has it build a web page, which opens from a link that a person turns on.
  await pressWhenThere(app, "id:next-show-me");
  await app.waitFor("text:Let Teumi add this sketch?", { timeout: 30000 });
  await app.press("text:/^Yes, this once$/");
  await until("the first version", () => read(`/v1/ideas/${idea.id}/sketches`), (all) => all.sketches.length === 1);
  await app.waitFor("text:Let Teumi change this sketch?", { timeout: 30000 });
  await app.press("text:/^Yes, this once$/");
  await says(app, "Two versions: true. Read back: true.");
  const drawn = (await read(`/v1/ideas/${idea.id}/sketches`)).sketches[0];
  expect([drawn.title, drawn.version, drawn.versions.length, drawn.link, drawn.by.agent]).toEqual(["The bell", 2, 2, null, "teumi"]);
  await pressWhenThere(app, `id:sketch-on-${drawn.id}`);
  await app.waitFor(`id:sketch-copy-${drawn.id}`, { timeout: 30000 });
  expect((await read(`/v1/ideas/${idea.id}/sketches`)).sketches[0].link.url).toMatch(/\/[0-9a-f]{32}$/);
  // Another one is a sketch of its own, which nobody shared; what was shared stays on its link (IDEA-045).
  await app.press("id:sketch-show");
  await app.waitFor("text:Let Teumi add this sketch?", { timeout: 30000 });
  await app.press("text:/^Yes, this once$/");
  await says(app, "Another one: true.");
  const two = (await read(`/v1/ideas/${idea.id}/sketches`)).sketches;
  expect(two.map((s: any) => [s.title, s.version, s.link?.version ?? null])).toEqual([["The gong", 1, null], ["The bell", 2, 2]]);

  // From an old version it is refused, and nothing is kept of it.
  await ask("Save over version 2");
  await pressWhenThere(app, "text:/^Yes, this once$/");
  await says(app, "Refused: true. conflict:");
  expect((await read(`/v1/ideas/${idea.id}/versions`)).versions.length).toBe(4);
  // Another idea is out of reach, by name too.
  await ask(`Try another idea: ${other.id}`);
  await pressWhenThere(app, "text:/^Yes, this once$/");
  await says(app, "Read refused: true. Save refused: true.");
  expect((await read(`/v1/ideas/${other.id}`)).body).toBe("Keep out.");

  // One conversation throughout.
  const state = await read(`/v1/ideas/${idea.id}/ask`);
  expect(state.computer.id).toBe(machine.machine_id);
  await app.waitFor("id:ask-conversation");

  // Without its tools it says so, and one press asks the same in a new conversation, which has them.
  await ask("Lose your tools");
  await app.waitFor("text:Teumi couldn't reach your idea", { timeout: 30000 });
  await app.press("id:ask-again");
  await says(app, "Question 1, version 4, with the page. Tools: idea_read", 60000);
  expect(app.shows("id:ask-cut-off")).toBe(false);
  expect((await read(`/v1/ideas/${idea.id}/ask`)).thread_id).not.toBe(state.thread_id);

  // Teumi's change is undone, and the undo too: nothing is lost on the way (IDEA-012).
  await app.press("id:last-change-undo");
  await says(app, "Undone. The page says what it said before.");
  expect((await read(`/v1/ideas/${idea.id}`)).body).toBe("You say it out loud. It listens.");
  await app.press("id:last-change-undo");
  await until("the change is back", () => read(`/v1/ideas/${idea.id}`), (i) => i.version === 6 && i.body === now.body);
  await app.press("id:idea-more");
  await pressWhenThere(app, "id:idea-wordings");
  await pressWhenThere(app, `id:wording-${now.version_id}`);
  await pressWhenThere(app, "id:wording-changes");
  await says(app, "It keeps your words.");
  await says(app, "One paragraph unchanged");
  await app.press("id:back");
  await app.press("id:back");

  // A file is added, deleted and brought back (IDEA-010, IDEA-011).
  if (!env.target) {
    app.onPick(() => [{ name: "plan.pdf", type: "application/pdf", data: new Uint8Array([37, 80, 68, 70]) }]);
    await pressWhenThere(app, "id:idea-add");
    await pressWhenThere(app, "id:file-add");
    const { files } = await until("the file", () => read(`/v1/ideas/${idea.id}/files`), (all) => all.files.length === 1);
    expect([files[0].name, files[0].mime_type, files[0].size]).toEqual(["plan.pdf", "application/pdf", 4]);
    await pressWhenThere(app, `id:file-delete-${files[0].id}`);
    await pressWhenThere(app, "id:deleted-files");
    await pressWhenThere(app, `id:restore-${files[0].id}`);
    await app.waitFor(`id:file-${files[0].id}`, { timeout: 30000 });
  }

  // Somebody comments on the page. Teumi hears of it once it is sent, all of it at once; what it would
  // change waits for a yes (IDEA-046).
  const { body: bo } = await owner("POST", "/v1/auth/sessions", { role: "member", display_name: "Bo" });
  const comment = async (said: unknown) => {
    const reply = await api("POST", `/v1/ideas/${idea.id}/comments`, { token: bo.session.token, key: unique("idk"), body: said });
    expect(reply.status).toBe(201);
    return reply.body;
  };
  const before = await read(`/v1/ideas/${idea.id}`);
  const wish = await comment({ quote: "It keeps your words.", before: "", after: "", words: "Say it louder." });
  const question = await comment({ words: "Who pays?" });
  await says(app, "Send 2 comments to Teumi");
  await app.press("id:comments-send");
  await says(app, "Went through 2.", 60000);
  const { comments } = await until("its answers", () => read(`/v1/ideas/${idea.id}/comments`), (all) => all.comments.length === 4);
  expect(comments.slice(2).map((c: any) => [c.on, c.by.agent, c.change, c.words])).toEqual([[wish.id, "teumi", "It keeps your words!", ""], [question.id, "teumi", null, "You do."]]);
  expect((await read(`/v1/ideas/${idea.id}`)).version).toBe(before.version);
  await pressWhenThere(app, `id:change-accept-${comments[2].id}`);
  await says(app, "accepted Teumi's change");
  expect((await read(`/v1/ideas/${idea.id}`)).body).toBe(before.body.replace("your words.", "your words!"));
  await until("the wish is done", () => read(`/v1/ideas/${idea.id}/comments`), (all) => all.comments[0].state === "done");

  // And it can all be deleted, and brought back as it was.
  const whole = await read(`/v1/ideas/${idea.id}`);
  await app.press("id:idea-more");
  await pressWhenThere(app, "id:idea-delete");
  await pressWhenThere(app, "id:idea-dialog-yes");
  await app.waitFor("id:ideas-page", { timeout: 30000 });
  expect((await owner("GET", `/v1/ideas/${idea.id}`)).status).toBe(404);
  await pressWhenThere(app, "id:deleted-ideas");
  await pressWhenThere(app, `id:restore-${idea.id}`);
  await app.waitFor(`id:idea-${idea.id}`, { timeout: 30000 });
  expect(await read(`/v1/ideas/${idea.id}`)).toEqual(whole);
  expect((await read(`/v1/ideas/${idea.id}/talks`)).talks.length).toBe(1);
  // The other files share this hub: nothing of this one stays, not under Recently deleted either.
  for (const id of [idea.id, other.id]) for (const how of ["", "?for_good=1"]) expect((await owner("DELETE", `/v1/ideas/${id}${how}`)).status).toBe(200);
};

test(
  "an idea is started, talked about, asked about, and changed by Teumi after a yes",
  async () => {
    const machine = await pairMachine(unique("studio"));
    try {
      await story(machine);
    } finally {
      await tidy(machine.machine_id);
    }
  },
  240000,
);

// The first page a save makes takes half of a wide window, and the conversation moves aside for it.
// Answers that stood there before moved away under a press, which then did nothing.
test(
  "the answers to Teumi's question wait for the page that moves them",
  async () => {
    const machine = await pairMachine(unique("studio"));
    try {
      await serve(machine);
      const { base } = await computer("/slow", { path: "^/v1/ideas/[^/?]+$", ms: 1000 });
      const app = await open(APP, { storage: { ...storage(await session()), "sm.hub": base }, network: "live", width: 1440, height: 900 });
      await pressWhenThere(app, "id:ideas-open");
      const title = unique("Out of the way");
      await app.waitFor("id:idea-new", { timeout: 30000 });
      await app.type("id:idea-new", `${title}: You say it out loud.`);
      await app.press("id:idea-start");
      await app.waitFor("text:Let Teumi update the page?", { timeout: 60000 });
      await app.press("text:/^Yes, this once$/");
      await app.waitFor("id:answer-2", { timeout: 30000 });
      expect(app.shows("id:idea-text")).toBe(true);
      // With enough on the page to build from, Build it is there beside the open question (APP-007).
      expect(app.shows("id:next-build-it")).toBe(false);
      const { id, version } = (await read("/v1/ideas")).ideas.find((i: any) => i.title === title);
      const longer = await owner("POST", `/v1/ideas/${id}/versions`, { base: version, title, body: "You say it out loud. It listens. ".repeat(30) });
      expect(longer.status).toBe(200);
      await app.waitFor("id:next-build-it", { timeout: 60000 });
      expect(app.shows("id:answer-2")).toBe(true);
      expect(app.shows("id:next-interview-me")).toBe(false);
      await app.press("id:answer-2");
      await says(app, `Question 2, version ${version + 1}, with the page.`);
      for (const how of ["", "?for_good=1"]) expect((await owner("DELETE", `/v1/ideas/${id}${how}`)).status).toBe(200);
    } finally {
      await tidy(machine.machine_id);
    }
  },
  180000,
);
