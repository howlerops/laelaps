// Members (standard §7): a Settings sub-page. One row per member: an avatar letter, the name, the
// email in `muted`, the role (a Select for an admin, words otherwise) and an overflow menu with
// Remove, which asks first in a destructive dialog. The hub enforces every rule (never above your
// own role, never yourself, client-api.md §5.9); the screen only hides what would be refused.
//
// An admin invites a GitHub account (AUTH-010): the screen shows who that is before it lets them in,
// then the message to pass on. Your own name, which the others see beside what you write, is yours to
// change here.

import { cleanup, Clipboard, platform, signal, Text, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, Select } from "nsh/base";
import { Button, ButtonRow, Dialog, Field, Icon, LetterTile, Meta, PaneBody, PaneHeader, SectionLabel } from "../components";
import { ApiError, hub, request, saveSession, session } from "../hub";
import { type Access, ACCESS, type GithubPerson, type Invite, inviteFailure, inviteMessage, lastDay, listInvites, loginOf, lookUp, makeInvite } from "../invites";
import { go } from "../store";

const ROLES = ["viewer", "member", "admin", "owner"] as const;
const ROLE_TITLE: Record<string, string> = { viewer: "Viewer", member: "Member", admin: "Admin", owner: "Owner" };
const rank = (role: string | undefined) => ROLES.indexOf((role ?? "") as (typeof ROLES)[number]);

type Member = { user_id: string; display_name?: string; email?: string | null; github_login?: string | null; role: string };

export function membersFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Can't reach Laelaps right now. Try again.";
  if (error.status === 403) return "Your role does not allow that.";
  if (error.status === 404) return "That member is gone. The list was refreshed.";
  return "That didn't go through. Try again.";
}

const ITEM = "h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent";

/** The message that goes to whoever was invited, whole, and Copy. */
function Message(props: { invite: Invite }) {
  const copied = signal(false);
  const words = () => inviteMessage(props.invite, hub() ?? "");
  return (
    <View class="gap-3">
      <View class="rounded-md bg-card p-3">
        <Text testID="invite-message" class="text-body leading-[1.5] text-foreground">{words()}</Text>
      </View>
      <Button
        testID="invite-copy"
        variant="primary"
        label={copied() ? "Copied" : "Copy the message"}
        onPress={() => void Clipboard.writeText(words()).then((is) => copied.set(is !== "failed"), () => {})}
      />
    </View>
  );
}

/** Invite someone: their GitHub username, who that is, what they can do, and then the message for them. */
function InviteDialog(props: { open: boolean; roles: readonly string[]; onClose: () => void; onInvited: () => void }) {
  const typed = signal("");
  const found = signal<GithubPerson | "unchecked" | null>(null);
  const access = signal<Access>("admin");
  const note = signal("");
  const busy = signal(false);
  const made = signal<Invite | null>(null);
  const close = () => {
    typed.set("");
    found.set(null);
    access.set("admin");
    note.set("");
    made.set(null);
    props.onClose();
  };
  const person = () => {
    const f = found();
    return f && f !== "unchecked" ? f : null;
  };
  const login = () => person()?.login ?? loginOf(typed());
  const look = async () => {
    const asked = loginOf(typed());
    if (busy()) return;
    if (!asked) return note.set("Type their GitHub username, like octocat.");
    busy.set(true);
    note.set("");
    const who = await lookUp(asked);
    busy.set(false);
    if (loginOf(typed()) !== asked) return;
    if (who === "unknown") return note.set(`GitHub has no person called ${asked}. Check the spelling.`);
    found.set(who);
  };
  const invite = async () => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    try {
      made.set(await makeInvite({ login: login(), id: person()?.id }, access()));
      props.onInvited();
    } catch (error) {
      note.set(inviteFailure(error));
    }
    busy.set(false);
  };
  return (
    <Dialog open={props.open} onClose={close} title={made() ? `${made()!.github_login} is invited` : "Invite someone"} testID="invite-dialog">
      <If when={!!made()}>
        <Text class="text-body text-muted-foreground">Laelaps sends nothing itself, so pass this on to them. Only that GitHub account can use the invite.</Text>
        <Message invite={made()!} />
        <ButtonRow class="justify-end">
          <Button testID="invite-done" label="Done" onPress={close} />
        </ButtonRow>
      </If>
      <If when={!made() && !found()}>
        <Field testID="invite-login" label="Their GitHub username" value={typed()} onChange={(v) => typed.set(v)} onSubmit={() => void look()} placeholder="octocat" keyboardType="url" />
      </If>
      <If when={!made() && !!found()}>
        <View class="flex-row items-center gap-3">
          <LetterTile name={person()?.name || login()} size="lg" />
          <View class="flex-1 gap-0.5">
            <Text testID="invite-who" class="text-body font-medium text-foreground max-wide:text-input">{person()?.name || login()}</Text>
            <Text class="text-meta text-muted-foreground">{person() ? `@${login()} on GitHub` : `Couldn't check @${login()} with GitHub. Make sure the username is theirs.`}</Text>
          </View>
        </View>
        <View class="gap-2">
          <SectionLabel>What they can do</SectionLabel>
          <Each of={ACCESS.filter((a) => props.roles.includes(a.role))}>
            {(a) => (
              <BaseButton
                testID={`invite-access-${a().role}`}
                selected={access() === a().role}
                onPress={() => access.set(a().role)}
                class="min-h-11 gap-0.5 rounded-md border border-border bg-card px-3.5 py-2.5 hover:bg-accent selected:border-attention focus-visible:outline-2 focus-visible:outline-ring"
              >
                <Text class="text-body font-medium text-foreground max-wide:text-input">{a().label}</Text>
                <Text class="text-row leading-[1.45] text-muted-foreground">{a().detail}</Text>
              </BaseButton>
            )}
          </Each>
        </View>
        <Text testID="invite-reads" class="text-row leading-[1.45] text-muted-foreground">They can read every task and idea here, also those that ran on your own computer.</Text>
      </If>
      <If when={note()}>
        <Text testID="invite-note" class="text-body text-attention">{note()}</Text>
      </If>
      <If when={!made()}>
        <ButtonRow class="justify-end">
          <Button testID="invite-cancel" label={found() ? "Back" : "Cancel"} onPress={() => (found() ? (found.set(null), note.set("")) : close())} />
          <If when={!found()}>
            <Button testID="invite-look" variant="primary" label="Next" busy={busy()} disabled={busy()} onPress={() => void look()} />
          </If>
          <If when={!!found()}>
            <Button testID="invite-send" variant="primary" label="Invite" busy={busy()} disabled={busy()} onPress={() => void invite()} />
          </If>
        </ButtonRow>
      </If>
    </Dialog>
  );
}

export function Members() {
  const me = session();
  const myRank = rank(me?.role);
  const admin = myRank >= rank("admin");
  const myId = me?.user?.id;
  const list = signal<Member[]>([]);
  const message = signal("");
  const removing = signal<Member | null>(null);
  const busy = signal(false);
  const inviting = signal(false);
  const invites = signal<Invite[]>([]);
  /** The invite whose message is shown again. */
  const again = signal<Invite | null>(null);
  const naming = signal<string | null>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const load = async () => {
    if (admin) void listInvites().then((all) => alive && invites.set(all), () => {});
    try {
      const m = await request<{ members: Member[] }>("GET", "/v1/members");
      if (alive) list.set(m?.members ?? []);
    } catch (error) {
      if (alive && !(error instanceof ApiError && error.status === 401)) message.set("Could not load the members. Try again.");
    }
  };
  const run = async (call: () => Promise<unknown>) => {
    message.set("");
    busy.set(true);
    try {
      await call();
    } catch (error) {
      message.set(membersFailure(error));
    }
    busy.set(false);
    removing.set(null);
    await load();
  };
  const rename = () =>
    run(async () => {
      const name = (naming() ?? "").trim();
      if (!name) return;
      await request("PATCH", "/v1/members/me", { body: { display_name: name } });
      const s = session();
      if (s?.user) await saveSession({ ...s, user: { ...s.user, display_name: name } });
      naming.set(null);
    });
  const offered = ROLES.filter((r) => rank(r) <= myRank).map((r) => ({ value: r, title: ROLE_TITLE[r] }));
  const nameOf = (m: Member) => m.display_name || m.user_id;
  void load();
  return (
    <View class="flex-1">
      <PaneHeader title="Members" subtitle={me?.org?.name ?? ""} onBack={() => go({ name: "settings" })} actions={admin ? <Button testID="invite" size="sm" label="Invite someone" onPress={() => inviting.set(true)} /> : undefined} />
      <PaneBody measure="list">
        <If when={message()}>
          <Text testID="members-message" class="text-body text-attention">
            {message()}
          </Text>
        </If>
        <View class="gap-2">
          <SectionLabel class="px-4">{`${list().length} ${list().length === 1 ? "member" : "members"}`}</SectionLabel>
          <View class="overflow-hidden rounded-lg bg-card">
            <Each of={list()} key={(m) => m.user_id}>
              {(m) => {
                const manageable = () => admin && m().user_id !== myId && rank(m().role) <= myRank;
                const sub = () => m().email || (m().user_id === myId ? "You" : "");
                return (
                  <View testID={`member-${m().user_id}`} class="ml-4 min-h-14 flex-row items-center gap-3 border-t border-border py-2 pr-3 first:border-t-0">
                    <LetterTile name={nameOf(m())} size="lg" />
                    <View class="flex-1 gap-0.5">
                      <Text class="text-body font-medium text-foreground truncate max-wide:text-input">{nameOf(m())}</Text>
                      <If when={sub()}>
                        <Text class="text-meta text-muted-foreground truncate">{sub()}</Text>
                      </If>
                    </View>
                    {manageable() ? (
                      <Select
                        testID={`role-${m().user_id}`}
                        items={offered}
                        value={m().role}
                        accessibilityLabel={`Role of ${nameOf(m())}`}
                        onChange={({ value }) => {
                          if (value && value !== m().role)
                            void run(() => request("PATCH", `/v1/members/${encodeURIComponent(m().user_id)}`, { body: { role: value } }));
                        }}
                        offset={4}
                        align="end"
                        popupClass="min-w-36 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]"
                        backdropClass="bg-scrim"
                        itemClass="h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground focus:bg-accent selected:font-medium"
                        renderItem={(item) => (
                          <View testID={`role-${m().user_id}-${item.value}`} class="flex-1 flex-row items-center">
                            <Text class="flex-1 text-body text-popover-foreground">{item.title}</Text>
                          </View>
                        )}
                        trigger={
                          <View class="h-8 flex-row items-center gap-1 rounded-md bg-raised pl-3 pr-2 hover:bg-accent max-wide:h-11">
                            <Text class="text-meta font-medium text-foreground">{ROLE_TITLE[m().role] ?? m().role}</Text>
                            <If when={platform.idiom !== "terminal"}>
                              <Icon name="chevron-down" tone="muted-foreground" class="size-3" />
                            </If>
                          </View>
                        }
                      />
                    ) : (
                      <Text testID={`role-${m().user_id}`} class="px-3 text-meta text-muted-foreground">
                        {ROLE_TITLE[m().role] ?? m().role}
                      </Text>
                    )}
                    <If when={m().user_id === myId}>
                      <Button testID="rename-me" variant="ghost" size="sm" label="Change your name" onPress={() => naming.set(m().display_name ?? "")} />
                    </If>
                    <If when={manageable()}>
                      <Menu
                        placement="bottom"
                        align="end"
                        offset={6}
                        popupClass="min-w-44 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]"
                        backdropClass="bg-scrim"
                        trigger={
                          <View
                            testID={`member-more-${m().user_id}`}
                            accessibilityLabel={`More for ${nameOf(m())}`}
                            class="size-7 items-center justify-center rounded-sm hover:bg-accent max-wide:size-11"
                          >
                            <Icon name="more" tone="muted-foreground" />
                          </View>
                        }
                      >
                        <MenuItem testID={`remove-${m().user_id}`} destructive class={`${ITEM} data-destructive:text-destructive`} onSelect={() => removing.set(m())}>
                          <Text>Remove from org</Text>
                        </MenuItem>
                      </Menu>
                    </If>
                  </View>
                );
              }}
            </Each>
          </View>
        </View>
        <If when={invites().length > 0}>
          <View testID="invites" class="gap-2">
            <SectionLabel class="px-4">Invited</SectionLabel>
            <View class="overflow-hidden rounded-lg bg-card">
              <Each of={invites()} key={(i) => i.id}>
                {(i) => (
                  <View testID={`invite-${i().id}`} class="ml-4 min-h-14 flex-row flex-wrap items-center gap-2 border-t border-border py-2 pr-3 first:border-t-0">
                    <View class="min-w-40 flex-1 gap-0.5">
                      <Text class="text-body font-medium text-foreground truncate max-wide:text-input">{`@${i().github_login}`}</Text>
                      <Text class="text-meta text-muted-foreground truncate">{`${ACCESS.find((a) => a.role === i().role)?.label ?? ROLE_TITLE[i().role] ?? i().role} · until ${lastDay(i().expires_at_ms)}`}</Text>
                    </View>
                    <Button testID={`invite-show-${i().id}`} variant="ghost" size="sm" label="Message" onPress={() => again.set(i())} />
                    <Button testID={`invite-revoke-${i().id}`} variant="ghost" size="sm" label="Take back" disabled={busy()} onPress={() => void run(() => request("DELETE", `/v1/invites/${encodeURIComponent(i().id)}`))} />
                  </View>
                )}
              </Each>
            </View>
          </View>
        </If>
        <If when={!admin}>
          <Meta class="px-4">Only admins can change roles or remove members.</Meta>
        </If>
      </PaneBody>
      <InviteDialog open={inviting()} roles={ROLES.filter((r) => rank(r) <= myRank)} onClose={() => inviting.set(false)} onInvited={() => void load()} />
      <Dialog open={!!again()} onClose={() => again.set(null)} title={`Invite for ${again()?.github_login ?? ""}`} testID="invite-again">
        <If when={!!again()}>
          <Message invite={again()!} />
        </If>
      </Dialog>
      <Dialog open={naming() !== null} onClose={() => naming.set(null)} title="Your name" testID="name-dialog">
        <Field testID="name-input" label="The others see it beside what you write" value={naming() ?? ""} onChange={(v) => naming.set(v)} onSubmit={() => void rename()} />
        <ButtonRow class="justify-end">
          <Button testID="name-cancel" label="Cancel" onPress={() => naming.set(null)} />
          <Button testID="name-save" variant="primary" label="Save" disabled={busy() || !(naming() ?? "").trim()} onPress={() => void rename()} />
        </ButtonRow>
      </Dialog>
      <Dialog open={!!removing()} onClose={() => removing.set(null)} title={removing() ? `Remove ${nameOf(removing()!)}?` : ""} testID="remove-dialog">
        <Text class="text-body text-muted-foreground">They lose access to this org's machines and sessions, and their sessions end now.</Text>
        <ButtonRow class="justify-end">
          <Button testID={`cancel-remove-${removing()?.user_id ?? ""}`} label="Cancel" onPress={() => removing.set(null)} />
          <Button
            testID={`confirm-remove-${removing()?.user_id ?? ""}`}
            variant="destructive"
            label="Remove"
            disabled={busy()}
            onPress={() => {
              const target = removing();
              if (target) void run(() => request("DELETE", `/v1/members/${encodeURIComponent(target.user_id)}`));
            }}
          />
        </ButtonRow>
      </Dialog>
    </View>
  );
}
