// The mod slots (UX-005, standard §11.4): where a mod's data shows, drawn with the app's own
// components. A mod returns plain data (config/mods.ts checks its shape); nothing here takes markup
// from it. Every slot is empty where mods do not run (the web page, phones, safe mode).

import { platform, Text, View } from "nsh";
import { Switch } from "nsh/base";
import { Button, type PaletteCommand, SectionLabel } from "../components";
import { runCommand } from "../config/profile";
import {
  actionsOf,
  machineSnapshot,
  type ModAction,
  type ModInfo,
  modClock,
  mods,
  modsIn,
  render,
  runPaletteCommand,
  sectionOf,
  sessionSnapshot,
  setModOn,
  textOf,
  type Tone,
} from "../config/mods";
import type { ThreadRow } from "../hub";
import { machineOf, machines, threads } from "../store";
import { toast } from "../components";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

const TONE_TEXT: Record<Tone, string> = {
  muted: "text-muted-foreground",
  attention: "text-attention",
  working: "text-working",
  danger: "text-destructive",
};

/** A thread and its machine, as a mod sees them, with the time. */
const sessionInput = (thread: ThreadRow) => ({
  session: sessionSnapshot(thread, modClock()),
  machine: machineSnapshot(machineOf(thread.machine_id), thread.machine_id),
  now: modClock(),
});

/** Every session and machine, as mods see them, with the time. */
const listInput = () => ({
  sessions: threads().map((t) => sessionSnapshot(t, modClock())),
  machines: machines().map((m) => machineSnapshot(m)),
  now: modClock(),
});

const testName = (info: ModInfo) => info.name;

/** `sidebar.row.trailing`: a short text at the end of a session's row. */
export function ModTrailing(props: { thread: ThreadRow }) {
  return (
    <>
      {() =>
        modsIn("sidebar.row.trailing").map((info) => {
          const shown = render(info, sessionInput(props.thread), (v) => textOf(v, 16));
          return shown ? (
            <Text testID={`mod-${testName(info)}-${props.thread.thread_id}`} class={join("text-meta font-mono", TONE_TEXT[shown.tone])}>
              {shown.text}
            </Text>
          ) : null;
        })
      }
    </>
  );
}

/** Runs what a mod's button asks: a prompt to this session, or a palette command. */
function runAction(action: ModAction, threadId?: string): void {
  if ("prompt" in action.action) {
    void runCommand({ id: "mod", title: action.label, run: { prompt: action.action.prompt, session: threadId ?? "current" } });
    return;
  }
  if (!runPaletteCommand(action.action.command)) toast(`${action.label}: there is no command "${action.action.command}".`);
}

/** `session.header.actions`: buttons in a session's header. */
export function ModHeaderActions(props: { threadId: string }) {
  const thread = () => threads().find((t) => t.thread_id === props.threadId);
  return (
    <>
      {() => {
        const t = thread();
        if (!t) return null;
        return modsIn("session.header.actions").flatMap((info) =>
          (render(info, sessionInput(t), (v) => actionsOf(v, 3, 24)) ?? []).map((action, i) => (
            <Button testID={`mod-${testName(info)}-${i}`} size="sm" variant="ghost" label={action.label} onPress={() => runAction(action, props.threadId)} />
          )),
        );
      }}
    </>
  );
}

/** `session.footer`: a line of text above a session's composer. */
export function ModFooter(props: { threadId: string }) {
  const thread = () => threads().find((t) => t.thread_id === props.threadId);
  return (
    <>
      {() => {
        const t = thread();
        if (!t) return null;
        return modsIn("session.footer").map((info) => {
          const shown = render(info, sessionInput(t), (v) => textOf(v, 120));
          return shown ? (
            <Text testID={`mod-${testName(info)}`} class={join("text-meta truncate", TONE_TEXT[shown.tone])}>
              {shown.text}
            </Text>
          ) : null;
        });
      }}
    </>
  );
}

/** `home.section`: a titled list of rows on the home. */
export function ModHomeSections() {
  return (
    <>
      {() =>
        modsIn("home.section").map((info) => {
          const section = render(info, listInput(), sectionOf);
          if (!section) return null;
          return (
            <View testID={`mod-${testName(info)}`} class="w-full max-w-[760px] gap-2">
              <SectionLabel>{section.title}</SectionLabel>
              <View class="overflow-hidden rounded-lg bg-card">
                {section.rows.map((row) => (
                  <View class="ml-4 min-h-9 justify-center border-t border-border py-1.5 pr-4 first:border-t-0">
                    <Text class={join("text-row truncate", row.tone === "muted" ? "text-foreground" : TONE_TEXT[row.tone])}>{row.text}</Text>
                  </View>
                ))}
              </View>
            </View>
          );
        })
      }
    </>
  );
}

/** `palette.commands`: entries in the palette, under "Mods". */
export function modPaletteCommands(currentThread: string | null): PaletteCommand[] {
  const current = currentThread ? threads().find((t) => t.thread_id === currentThread) : undefined;
  const input = { ...listInput(), session: current ? sessionSnapshot(current, modClock()) : null };
  return modsIn("palette.commands").flatMap((info) =>
    (render(info, input, (v) => actionsOf(v, 10, 60)) ?? []).map((action, i) => ({
      id: `mod:${info.name}:${i}`,
      label: action.label,
      detail: info.name,
      group: "Mods",
      run: () => runAction(action, currentThread ?? undefined),
    })),
  );
}

const STATUS_LINE: Record<ModInfo["status"], string> = {
  on: "On",
  off: "Off",
  failed: "Turned off",
  refused: "Not loaded",
};

/** Settings › Your UI: each mod with an on/off switch, kept on this computer. */
export function ModSettingsRows() {
  return (
    <>
      {() =>
        mods().map((info) => (
          <View testID={`settings-mod-${info.id}`} class="ml-4 min-h-14 flex-row items-center gap-3 border-t border-border py-2 pr-4">
            <View class="flex-1 gap-0.5">
              <Text class={join("text-body font-medium text-foreground max-wide:text-input", platform.idiom === "terminal" && "font-mono")}>{info.id}</Text>
              <Text class={join("text-meta", info.status === "failed" || info.status === "refused" ? "text-destructive" : "text-muted-foreground")}>
                {info.problem ? `${STATUS_LINE[info.status]}: ${info.problem}` : STATUS_LINE[info.status]}
              </Text>
            </View>
            <Switch
              testID={`mod-switch-${info.id}`}
              checked={info.status === "on"}
              disabled={info.status === "refused"}
              accessibilityLabel={`Mod ${info.id}`}
              onChange={({ checked }) => void setModOn(info.id, checked)}
              hitSlop={8}
              class={join("rounded-full", FOCUS)}
              trackClass="h-6 w-10 rounded-full bg-border-strong p-0.5 transition-colors checked:bg-primary"
              thumbClass="size-5 rounded-full bg-background shadow-sm transition-transform checked:translate-x-4"
            />
          </View>
        ))
      }
    </>
  );
}
