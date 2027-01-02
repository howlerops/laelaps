// IDEA-046: two people comment on one idea's page and suggest changes to it, each in a window of their
// own, one of them on a phone, against a real local hub and the room of the page. The agent's side of it
// is in ideas.test.tsx.
import { expect, open, test } from "nsh/test";
import { owner, storage, unique } from "./hubapi";

const APP = "../App.tsx";
const PAGE = "# Lunch\n\nWe eat at noon.\n\nBring a **friend**.\n\n- Soup\n- Bread\n";
type App = Awaited<ReturnType<typeof open>>;

async function person(prefix: string, role: string) {
  const name = unique(prefix);
  const { body: b } = await owner("POST", "/v1/auth/sessions", { role, display_name: name });
  return { name, session: { token: b.session.token, expires_at: b.session.expires_at, user: b.user, org: { id: b.org_id, name: "UI Test Org" }, role: b.role } };
}
const read = async (path: string) => (await owner("GET", path)).body;
async function until<T>(what: string, look: () => Promise<T>, ok: (value: T) => boolean, timeout = 20000): Promise<T> {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await look();
    if (ok(value)) return value;
    if (Date.now() > end) throw new Error(`${what}: still ${JSON.stringify(value)}`);
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}
const sizes = { wide: { width: 1440, height: 1200 }, phone: { width: 390, height: 844 } };
async function onThePage(who: Awaited<ReturnType<typeof person>>, id: string, size: keyof typeof sizes): Promise<App> {
  const app = await open(APP, { storage: storage(who.session as never), network: "live", ...sizes[size] });
  await press(app, "id:ideas-open");
  await press(app, `id:idea-${id}`);
  await app.waitFor("id:idea-text", { timeout: 30000 });
  return app;
}
const press = async (app: App, id: string) => {
  await app.waitFor(id, { timeout: 30000 });
  await app.press(id);
};
const says = (app: App, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)), { timeout: 20000 });

test("two people comment on a page and settle what each of them suggests", async () => {
  const [kim, sam] = [await person("Kim", "admin"), await person("Sam", "member")];
  const { body: idea } = await owner("POST", "/v1/ideas", { title: unique("Comments"), body: PAGE });
  const [wide, phone] = [await onThePage(kim, idea.id, "wide"), await onThePage(sam, idea.id, "phone")];

  // Sam, on a phone: a comment on a paragraph, which Kim reads by itself.
  await press(phone, "id:idea-comment");
  await phone.waitFor("id:comment-hint");
  await phone.press("id:idea-text >> text:We eat at noon.");
  await press(phone, "id:comment-on");
  await phone.type("id:comment-text", "Why not at one?");
  await phone.press("id:comment-send");
  await says(wide, "Why not at one?");
  const [comment] = await until("the comment", async () => (await read(`/v1/ideas/${idea.id}/comments`)).comments, (all) => all.length === 1);
  expect([comment.quote, comment.by.name]).toEqual(["We eat at noon.", sam.name]);

  // Kim suggests other words; the page is as it was until Sam accepts them.
  await press(wide, "id:idea-comment");
  await wide.press("id:idea-text >> text:Bread");
  await press(wide, "id:comment-change");
  await wide.waitFor("id:change-text");
  await wide.clear("id:change-text");
  await wide.type("id:change-text", "Rye bread");
  await wide.press("id:comment-send");
  const [, change] = await until("the change", async () => (await read(`/v1/ideas/${idea.id}/comments`)).comments, (all) => all.length === 2);
  expect((await read(`/v1/ideas/${idea.id}`)).body).toBe(PAGE);

  // Somebody writes before those words meanwhile: they are found again.
  const wrote = await owner("POST", `/v1/ideas/${idea.id}/versions`, { base: 1, title: idea.title, body: PAGE.replace("- Soup", "- Bread soup\n- Salad") });
  expect(wrote.status).toBe(200);
  await says(phone, "Salad");
  await press(phone, `id:change-accept-${change.id}`);
  const now = await until("the page", () => read(`/v1/ideas/${idea.id}`), (page) => page.version === 3);
  expect(now.body).toBe("# Lunch\n\nWe eat at noon.\n\nBring a **friend**.\n\n- Bread soup\n- Salad\n- Rye bread\n");
  expect([now.by.name, now.by.accepted.name]).toEqual([sam.name, kim.name]);
  await says(wide, "Rye bread");
  await says(wide, `${sam.name} accepted your change`);

  // Kim settles Sam's comment, and both see nothing open.
  await press(wide, `id:comment-done-${comment.id}`);
  await until("nothing open", () => read(`/v1/ideas/${idea.id}`), (page) => page.comments === 0);
  await phone.waitUntil(() => !phone.shows(`id:comment-${comment.id}`), { timeout: 20000 });
  await owner("DELETE", `/v1/ideas/${idea.id}`);
}, 90000);
