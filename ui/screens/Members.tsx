// Members (standard §7): a Settings sub-page. One row per member: an avatar letter, the name, the
// email in `muted`, the role (a Select for an admin, words otherwise) and an overflow menu with
// Remove, which asks first in a destructive dialog. The hub enforces every rule (never above your
// own role, never yourself, client-api.md §5.9); the screen only hides what would be refused.
//
// There is no invite: GitHub sign-in, which accepted invites, is gone (crates/hub members/mod.rs).

import { cleanup, platform, signal, Text, View } from "nsh";
import { Menu, MenuItem, Select } from "nsh/base";
import { Button, ButtonRow, Dialog, Icon, LetterTile, Meta, PaneBody, PaneHeader, SectionLabel } from "../components";
import { ApiError, request, session } from "../hub";
import { go } from "../store";

const ROLES = ["viewer", "member", "admin", "owner"] as const;
const ROLE_TITLE: Record<string, string> = { viewer: "Viewer", member: "Member", admin: "Admin", owner: "Owner" };
const rank = (role: string | undefined) => ROLES.indexOf((role ?? "") as (typeof ROLES)[number]);

type Member = { user_id: string; display_name?: string; email?: string | null; github_login?: string | null; role: string };

export function membersFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Could not reach the hub. Try again.";
  if (error.status === 403) return "Your role does not allow that.";
  if (error.status === 404) return "That member is gone. The list was refreshed.";
  return "The hub refused that. Try again.";
}

const ITEM = "h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent";

export function Members() {
  const me = session();
  const myRank = rank(me?.role);
  const admin = myRank >= rank("admin");
  const myId = me?.user?.id;
  const list = signal<Member[]>([]);
  const message = signal("");
  const removing = signal<Member | null>(null);
  const busy = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const load = async () => {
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
  const offered = ROLES.filter((r) => rank(r) <= myRank).map((r) => ({ value: r, title: ROLE_TITLE[r] }));
  const nameOf = (m: Member) => m.display_name || m.user_id;
  void load();
  return (
    <View class="flex-1">
      <PaneHeader title="Members" subtitle={me?.org?.name ?? ""} onBack={() => go({ name: "settings" })} />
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
                          <View class="h-8 flex-row items-center gap-1 rounded-full border border-border bg-raised pl-3 pr-2 hover:border-border-strong max-wide:h-11">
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
        <If when={!admin}>
          <Meta class="px-4">Only admins can change roles or remove members.</Meta>
        </If>
      </PaneBody>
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
