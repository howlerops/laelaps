// Ported from web/tests/members.spec.js: an admin sees everyone, invites by GitHub login, changes
// roles and removes members; a viewer sees the list and nothing to change. The members' sessions
// are issued by the owner (POST /v1/auth/sessions) in ui/e2e/run.sh (env.members).
import { expect, open, test } from "nsh/test";
import { api, fromAccountMenu, storage, unique } from "./hubapi";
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

test("an admin sees everyone, invites by GitHub login, changes roles and removes members", async () => {
  expect(admin.session.role).toBe("admin");
  const app = await membersScreen(admin);
  await app.waitFor(`text:/${member.name} · member$/`, { timeout: 15000 });
  await app.waitFor(`id:member-${idOf(removable)}`, { timeout: 15000 });
  await app.waitFor("id:invite-login", { timeout: 15000 });

  // The admin's own row has no controls, and nor has the owner's (a higher role).
  const owner = (await api("GET", "/v1/members", { token: admin.session.token })).body.members.find((m: any) => m.role === "owner");
  await app.waitFor(`id:member-${owner.user_id}`, { timeout: 15000 });
  await app.waitFor(`id:remove-${idOf(admin)}`, { state: "gone", timeout: 1000 });
  await app.waitFor(`id:remove-${owner.user_id}`, { state: "gone", timeout: 1000 });
  // No role above the admin's own is offered.
  await app.waitFor(`id:role-${idOf(member)}-admin`, { timeout: 15000 });
  await app.waitFor(`id:role-${idOf(member)}-owner`, { state: "gone", timeout: 1000 });
  await app.waitFor("id:invite-role-owner", { state: "gone", timeout: 1000 });

  // Invite by GitHub login: it is listed as open, and revoking it removes it.
  const invited = unique("ui-new").toLowerCase();
  await app.type("id:invite-login", `@${invited}`);
  await app.press("id:invite-role-viewer");
  await app.press("id:invite-send");
  await app.waitFor(`text:@${invited} invited as viewer`, { timeout: 15000 });
  const open1 = await api("GET", "/v1/invites", { token: admin.session.token });
  expect(open1.body.invites.map((i: any) => i.github_login)).toContain(invited);
  // The same login again is refused as already invited.
  await app.clear("id:invite-login");
  await app.type("id:invite-login", invited);
  await app.press("id:invite-send");
  await app.waitFor("text:/already/", { timeout: 15000 });
  await app.press(`id:revoke-${invited}`);
  await app.waitFor(`id:invite-${invited}`, { state: "gone", timeout: 15000 });
  const after = await api("GET", "/v1/invites", { token: admin.session.token });
  expect(after.body.invites.map((i: any) => i.github_login)).not.toContain(invited);

  // Change a role: the hub has it, and the row shows it.
  expect(await roleOf(admin.session.token, idOf(member))).toBe("member");
  await app.press(`id:role-${idOf(member)}-viewer`);
  expect(await poll(() => roleOf(admin.session.token, idOf(member)), "viewer")).toBe("viewer");
  await app.waitFor(`text:/${member.name} · viewer$/`, { timeout: 15000 });

  // Remove asks first (Cancel takes it back), and the removed member's session stops working.
  expect((await api("GET", "/v1/members", { token: removable.session.token })).status).toBe(200);
  await app.press(`id:remove-${idOf(removable)}`);
  await app.press(`id:cancel-remove-${idOf(removable)}`);
  await app.waitFor(`id:confirm-remove-${idOf(removable)}`, { state: "gone", timeout: 15000 });
  await app.press(`id:remove-${idOf(removable)}`);
  await app.waitFor(`text:/^Confirm remove /`, { timeout: 15000 });
  await app.waitFor(`id:member-${idOf(removable)}`, { timeout: 1000 });
  await app.press(`id:confirm-remove-${idOf(removable)}`);
  await app.waitFor(`id:member-${idOf(removable)}`, { state: "gone", timeout: 15000 });
  expect((await api("GET", "/v1/members", { token: removable.session.token })).status).toBe(401);
});

test("a viewer sees the list and nothing to change", async () => {
  const app = await membersScreen(viewer);
  await app.waitFor(`text:/${viewer.name} · viewer$/`, { timeout: 15000 });
  await app.waitFor(`id:member-${idOf(admin)}`, { timeout: 15000 });
  await app.waitFor("text:Only admins can invite or change members.", { timeout: 15000 });
  await app.waitFor("id:invite-login", { state: "gone", timeout: 1000 });
  await app.waitFor(`id:remove-${idOf(admin)}`, { state: "gone", timeout: 1000 });
  await app.waitFor(`id:role-${idOf(admin)}-viewer`, { state: "gone", timeout: 1000 });
  expect((await app.texts()).some((t: string) => t.includes("invited as"))).toBe(false);

  // The hub agrees: a viewer cannot invite.
  const refused = await api("POST", "/v1/invites", {
    token: viewer.session.token,
    body: { github_login: unique("ui-no").toLowerCase(), role: "viewer" },
  });
  expect(refused.status).toBe(403);
});
