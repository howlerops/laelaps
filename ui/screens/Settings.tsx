// Settings (standard §7): grouped rows on `panel` cards, as the phone's lists. Notifications (a
// Switch), Appearance (Focused / Full, IDEA-028, and System / Dark / Light), Organization (Members, a sub-page, and for owners
// and admins the Workspace image row, M4-001e) and Account (Sign
// out, and Link GitHub where GitHub sign-in is on, M2-003i), and Your UI: where the look and layout come from (the hub's UI profile, the local folder, or
// the defaults), with Reset to defaults and How to customize (standard §11).

import type { JSX } from "nsh";
import { signal, Text, View } from "nsh";
import { Button as BaseButton, Switch } from "nsh/base";
import { Button, Icon, LetterTile, PaneBody, PaneHeader, SectionLabel } from "../components";
import type { Appearance, Detail } from "../config/defaults";
import { profileInfo, setAppearance, setView } from "../config/profile";
import { settings, setSidePanel, sidePanel } from "../config/ui";
import { githubFailure, githubHere, githubNote, signInOptions, startGithub } from "../github";
import { hub, imageLine, type ImagesRead, listImages, makeDefaultImage, newerImage, session, withDefault } from "../hub";
import { disablePush, enablePush, push, pushNote } from "../push";
import { onApple } from "../applePush";
import { isMac } from "../macApp";
import { go } from "../store";
import { openCustomizing, profileLine, ResetDialog } from "./Customize";
import { LiveApps } from "./LiveApps";
import { ModSettingsRows } from "./Mods";
import { MacNotices, ThisMac } from "./ThisMac";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

function Section(props: { label: string; children?: JSX.Element; footer?: JSX.Element; testID?: string }) {
  return (
    <View testID={props.testID} class="gap-2">
      <SectionLabel class="px-4">{props.label}</SectionLabel>
      <View class="overflow-hidden rounded-lg bg-card">{props.children}</View>
      {props.footer}
    </View>
  );
}

/** One settings row: a title over a muted line, and its control at the right. Rows after the first
 * have a hairline inset 16 px. */
function Row(props: { title: string; detail?: string; children?: JSX.Element; testID?: string }) {
  return (
    <View testID={props.testID} class="ml-4 min-h-14 flex-row items-center gap-3 border-t border-border py-2 pr-4 first:border-t-0">
      <View class="flex-1 gap-0.5">
        <Text class="text-body font-medium text-foreground max-wide:text-input">{props.title}</Text>
        <If when={props.detail}>
          <Text class="text-meta text-muted-foreground">{props.detail}</Text>
        </If>
      </View>
      {props.children}
    </View>
  );
}

const APPEARANCES: { id: Appearance; label: string }[] = [
  { id: "system", label: "System" },
  { id: "dark", label: "Dark" },
  { id: "light", label: "Light" },
];

const VIEWS: { id: Detail; label: string }[] = [
  { id: "focused", label: "Focused" },
  { id: "full", label: "Full" },
];

/** A few choices as one segmented pill. */
function Picker<T extends string>(props: { name: string; id: string; of: { id: T; label: string }[]; picked: T; onPick: (id: T) => void }) {
  return (
    <View role="radiogroup" accessibilityLabel={props.name} class="flex-row rounded-md bg-background p-0.5">
      <Each of={props.of}>
        {(a) => (
          <BaseButton
            testID={`${props.id}-${a().id}`}
            selected={props.picked === a().id}
            onPress={() => props.onPick(a().id)}
            class={join(
              "h-7 items-center justify-center rounded-sm px-3 hover:bg-accent selected:bg-accent max-wide:h-9 max-wide:px-4",
              FOCUS,
            )}
          >
            <Text class={join("text-meta font-medium", props.picked === a().id ? "text-foreground" : "text-muted-foreground")}>{a().label}</Text>
          </BaseButton>
        )}
      </Each>
    </View>
  );
}

/** Organization › Workspace image (M4-001e), owners and admins only: the default image new
 * workspaces start, and Make newest the default when CI registered a newer one. */
function ImageRow() {
  const read = signal<ImagesRead>("checking");
  const busy = signal(false);
  const note = signal("");
  void listImages()
    .then((list) => read.set(list))
    .catch(() => read.set("unknown"));
  const newer = () => {
    const r = read();
    return typeof r === "object" ? newerImage(r) : null;
  };
  const promote = async () => {
    const r = read();
    const next = newer();
    if (busy() || typeof r !== "object" || !next) return;
    busy.set(true);
    note.set("");
    try {
      const made = await makeDefaultImage(next.tag);
      read.set(withDefault(r, made.tag));
      note.set(`New workspaces now start ${made.tag}. Running ones keep theirs.`);
    } catch {
      note.set("Couldn't change the default. Try again.");
    }
    busy.set(false);
  };
  return (
    <View>
      <Row title="Workspace image" detail={imageLine(read())} testID="settings-image">
        <If when={!!newer()}>
          <Button testID="settings-image-default" size="sm" label="Make newest the default" busy={busy()} disabled={busy()} onPress={() => void promote()} />
        </If>
      </Row>
      <If when={note() || newer()}>
        <Text testID="settings-image-note" class="px-4 pb-2 text-meta text-muted-foreground">
          {note() || `Newest: ${newer()?.tag ?? ""}. It can start once its deploy has run, a few minutes after it is built.`}
        </Text>
      </If>
    </View>
  );
}

export function Settings(props: { onSignOut: () => void }) {
  const admin = () => ["admin", "owner"].includes(session()?.role ?? "");
  const on = () => push().permission === "granted" && !!push().subscription;
  const who = () => session()?.user?.display_name ?? "You";
  const resetting = signal(false);
  // Link GitHub: only on the hub's own page, when the hub has GitHub sign-in on.
  const github = signal(false);
  if (githubHere(hub())) void signInOptions().then((options) => github.set(options.github));
  const linkGithub = () => {
    githubNote.set("");
    void startGithub(hub() ?? "", true).catch((error) => githubNote.set(githubFailure(error)));
  };
  return (
    <View class="flex-1">
      <PaneHeader title="Settings" onBack={() => go({ name: "home" })} />
      <PaneBody measure="list">
        <ThisMac />
        <Section
          label="Notifications"
          footer={
            <If when={pushNote()}>
              <Text testID="push-note" class="px-4 text-meta text-muted-foreground">
                {pushNote()}
              </Text>
            </If>
          }
        >
          {() =>
            isMac ? (
              <MacNotices />
            ) : !push().supported ? (
              <Row title="Notifications" detail="Not available here." />
            ) : push().permission === "denied" ? (
              <Row title="Notifications" detail={onApple() ? "Turned off in Settings, under Laelaps." : "Blocked in the browser's settings."} />
            ) : (
              <Row title={on() ? "Notifications on" : "Notifications off"} detail="A notification when something is waiting for you.">
                <Switch
                  testID={on() ? "notify-off" : "notify"}
                  checked={on()}
                  accessibilityLabel="Notifications"
                  onChange={({ checked }) => void (checked ? enablePush() : disablePush("Notifications are off."))}
                  hitSlop={8}
                  class={join("rounded-full", FOCUS)}
                  trackClass="h-6 w-10 rounded-full bg-border-strong p-0.5 transition-colors checked:bg-primary"
                  thumbClass="size-5 rounded-full bg-background shadow-sm transition-transform checked:translate-x-4"
                />
              </Row>
            )
          }
        </Section>
        <Section label="Appearance">
          <Row title="How much to show" detail={settings().view === "focused" ? "Your ideas first. The rest is behind More." : "Everything, all the time."}>
            <Picker name="How much to show" id="view" of={VIEWS} picked={settings().view} onPick={(view) => void setView(view)} />
          </Row>
          <Row title="Theme" detail="System follows your device.">
            <Picker name="Appearance" id="appearance" of={APPEARANCES} picked={settings().appearance} onPick={(appearance) => void setAppearance(appearance)} />
          </Row>
          <Row title="Side panel" detail="A task's steps and changed files beside it, where there is room.">
            <Switch
              testID="side-panel"
              checked={sidePanel()}
              accessibilityLabel="Side panel"
              onChange={({ checked }) => setSidePanel(checked)}
              hitSlop={8}
              class={join("rounded-full", FOCUS)}
              trackClass="h-6 w-10 rounded-full bg-border-strong p-0.5 transition-colors checked:bg-primary"
              thumbClass="size-5 rounded-full bg-background shadow-sm transition-transform checked:translate-x-4"
            />
          </Row>
        </Section>
        <Section
          label="Your UI"
          testID="settings-ui"
          footer={
            <Text class="px-4 text-meta text-muted-foreground">What you choose here wins until you change your UI files again.</Text>
          }
        >
          <Row title="Look and layout" detail={profileLine()} testID="settings-profile">
            <If when={profileInfo()?.source === "hub"}>
              <Button testID="settings-reset-ui" size="sm" label="Reset to defaults" onPress={() => resetting.set(true)} />
            </If>
          </Row>
          <ModSettingsRows />
          <BaseButton testID="settings-customizing" accessibilityLabel="How to customize" role="link" onPress={openCustomizing} class={join("hover:bg-accent/60 active:bg-accent", FOCUS)}>
            <Row title="How to customize" detail="Your theme, layout, keys and commands as files">
              <Icon name="chevron" tone="muted-foreground" />
            </Row>
          </BaseButton>
        </Section>
        <Section label="Organization">
          <BaseButton
            testID="settings-members"
            accessibilityLabel="Members"
            onPress={() => go({ name: "members" })}
            class={join("hover:bg-accent/60 active:bg-accent", FOCUS)}
          >
            <Row title="Members" detail={session()?.org?.name ?? ""}>
              <Icon name="chevron" tone="muted-foreground" />
            </Row>
          </BaseButton>
          <BaseButton
            testID="settings-repos"
            accessibilityLabel="Repositories"
            onPress={() => go({ name: "repos" })}
            class={join("hover:bg-accent/60 active:bg-accent", FOCUS)}
          >
            <Row title="Repositories" detail="Whether agents may change CI files">
              <Icon name="chevron" tone="muted-foreground" />
            </Row>
          </BaseButton>
          <If when={admin()}>
            <ImageRow />
          </If>
        </Section>
        <LiveApps />
        <Section label="Account">
          <View class="ml-4 min-h-14 flex-row items-center gap-3 py-2 pr-4">
            <LetterTile name={who()} size="lg" />
            <View class="flex-1 gap-0.5">
              <Text class="text-body font-medium text-foreground max-wide:text-input">{who()}</Text>
              <Text class="text-meta text-muted-foreground">{session()?.org?.name ?? ""}</Text>
            </View>
            <Button testID="settings-signout" size="sm" label="Sign out" onPress={props.onSignOut} />
          </View>
          <If when={github()}>
            <Row title="GitHub" detail="Link your GitHub account to sign in with it." testID="settings-github">
              <Button testID="settings-github-link" size="sm" label="Link GitHub" onPress={linkGithub} />
            </Row>
          </If>
          <If when={githubNote()}>
            <Text testID="github-note" class="px-4 text-meta text-muted-foreground">
              {githubNote()}
            </Text>
          </If>
        </Section>
      </PaneBody>
      <ResetDialog open={resetting()} onClose={() => resetting.set(false)} />
    </View>
  );
}
