// Ported from web/tests/members.spec.js: an admin sees everyone, changes roles with each row's role
// Select and removes a member from its overflow menu (a confirm dialog first); a viewer sees the
// list and nothing to change. An admin invites a GitHub account and takes the invite back (the hub
// sends nothing, and nobody signs in here). The members' sessions are issued by the owner (POST /v1/auth/sessions) in ui/e2e/run.sh
// (env.members).
import { expect, open, test } from "nsh/test";
import { api, fromAccountMenu, storage, target } from "./hubapi";
import { env } from "./env.gen";

const APP = "../App.tsx";
const { admin, member, removable, viewer } = env.members;
const idOf = (m: any): string => m.session.user.id;

const roleOf = async (token: string, userId: string) => {
  const listed = await api("GET", "/v1/members", { token });
  return (listed.body.members.find((m: any) => m.user_id === userId) || {}).role;
};

async function membersScreen(who: any) {
  const app = await open(APP, { storage: storage(who.session), network: "live" });
  await fromAccountMenu(app, "members");
  await app.waitFor(`id:member-${idOf(who)}`, { timeout: 15000 });
  return app;
}

async function poll<T>(read: () => Promise<T>, want: T, timeout = 15000): Promise<T> {
  const end = Date.now() + timeout;
  let value = await read();
  while (value !== want && Date.now() < end) {
    await new Promise((resolve) => setTimeout(resolve, 300));
    value = await read();
  }
  return value;
}

test("an admin sees everyone, changes roles and removes members", async () => {
  expect(admin.session.role).toBe("admin");
  const app = await membersScreen(admin);
  await app.waitFor(`text:${member.name}`, { timeout: 15000 });
  await app.waitFor(`id:member-${idOf(removable)}`, { timeout: 15000 });

  // An invite is the hub's row and a message to pass on; taken back, it is gone. The hub here has no
  // GitHub to ask who that is, and says so.
  await app.press("id:invite");
  await app.type("id:invite-login", "stand-in-person");
  await app.press("id:invite-look");
  await app.waitFor("id:invite-send", { timeout: 15000 });
  await app.press("id:invite-send");
  await app.waitFor("id:invite-message", { timeout: 15000 });
  await app.press("id:invite-done");
  const open_ = async () => (await api("GET", "/v1/invites", { token: admin.session.token })).body.invites;
  const [made] = await open_();
  expect([made.github_login, made.role]).toEqual(["stand-in-person", "admin"]);
  await app.press(`id:invite-revoke-${made.id}`);
  expect(await poll(async () => (await open_()).length, 0)).toBe(0);

  // The admin's own row has no controls, and nor has the owner's (a higher role).
  const owner = (await api("GET", "/v1/members", { token: admin.session.token })).body.members.find((m: any) => m.role === "owner");
  await app.waitFor(`id:member-${owner.user_id}`, { timeout: 15000 });
  await app.waitFor(`id:member-more-${idOf(admin)}`, { state: "gone", timeout: 1000 });
  await app.waitFor(`id:member-more-${owner.user_id}`, { state: "gone", timeout: 1000 });

  // Change a role with the row's Select: no role above the admin's own is offered; the hub has the
  // new one, and the row shows it.
  expect(await roleOf(admin.session.token, idOf(member))).toBe("member");
  await app.press(`id:role-${idOf(member)}`);
  // A terminal draws the Select's rows itself, by their titles.
  if (target === "tui") {
    await app.waitFor("text:Admin", { timeout: 15000 });
    // The viewer's own row says "Viewer" too; the list's row comes after it.
    await app.press("text:Viewer >> nth=1");
  } else {
    await app.waitFor(`id:role-${idOf(member)}-admin`, { timeout: 15000 });
    await app.waitFor(`id:role-${idOf(member)}-owner`, { state: "gone", timeout: 1000 });
    await app.press(`id:role-${idOf(member)}-viewer`);
  }
  expect(await poll(() => roleOf(admin.session.token, idOf(member)), "viewer")).toBe("viewer");
  await app.waitFor(`id:role-${idOf(member)}-admin`, { state: "gone", timeout: 15000 });

  // Remove asks first in a dialog (Cancel takes it back), and the removed member's session stops working.
  expect((await api("GET", "/v1/members", { token: removable.session.token })).status).toBe(200);
  await app.press(`id:member-more-${idOf(removable)}`);
  await app.press(`id:remove-${idOf(removable)}`);
  await app.waitFor(`text:Remove ${removable.name}?`, { timeout: 15000 });
  await app.press(`id:cancel-remove-${idOf(removable)}`);
  await app.waitFor(`id:confirm-remove-${idOf(removable)}`, { state: "gone", timeout: 15000 });
  await app.waitFor(`id:member-${idOf(removable)}`, { timeout: 1000 });
  await app.press(`id:member-more-${idOf(removable)}`);
  await app.press(`id:remove-${idOf(removable)}`);
  await app.press(`id:confirm-remove-${idOf(removable)}`);
  await app.waitFor(`id:member-${idOf(removable)}`, { state: "gone", timeout: 15000 });
  expect((await api("GET", "/v1/members", { token: removable.session.token })).status).toBe(401);
});

test("a viewer sees the list and nothing to change", async () => {
  const app = await membersScreen(viewer);
  await app.waitFor(`text:${viewer.name}`, { timeout: 15000 });
  await app.waitFor(`id:member-${idOf(admin)}`, { timeout: 15000 });
  await app.waitFor("text:Only admins can change roles or remove members.", { timeout: 15000 });
  await app.waitFor(`id:member-more-${idOf(admin)}`, { state: "gone", timeout: 1000 });
  await app.press(`id:role-${idOf(admin)}`).catch(() => undefined);
  await app.waitFor(`id:role-${idOf(admin)}-viewer`, { state: "gone", timeout: 1000 });
  expect(app.texts().some((t: string) => /invite/i.test(t))).toBe(false);
});
