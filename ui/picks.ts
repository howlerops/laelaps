// What a person can change of a task while it runs (step 3, piece 32): when the agent asks, the
// model it thinks with and how hard. All of it comes from the thread's `session` state, as the
// agent lists it, and goes to `POST /v1/threads/{id}/session` (docs/specs/client-api.md §5.5a). The
// new value counts once the state says it.

/** One value: its id, its words, and what it means. */
export type Choice = { id: string; name: string; about?: string };
/** One thing to change. `mode` is the session mode, any other `id` a config option. */
export type Pick = { id: string; title: string; now: string; choices: Choice[] };

const MODE = "mode";

/** The modes in plain words, by what they mean for the person. Another agent's own keep its words. */
const MODES: Record<string, [name: string, about: string]> = {
  default: ["Asks first", "It asks you before it runs a command or changes a file."],
  acceptEdits: ["Edits by itself", "It changes the task's files by itself and asks before anything else."],
  plan: ["Only plans", "It reads and makes a plan, and changes nothing."],
  dontAsk: ["Skips what needs a yes", "It never asks. What it would ask for, it doesn't do."],
  bypassPermissions: ["Doesn't ask", "It runs everything by itself. Only a change to AGENTS.md or CLAUDE.md still waits for you."],
};
/** From the most asking to the least. */
const ORDER = ["plan", "default", "acceptEdits", "dontAsk", "bypassPermissions"];

const TITLES: Record<string, string> = { model: "Model", effort: "Effort" };
/** Values an agent names for itself, in the person's words. */
const VALUES: Record<string, Record<string, Choice>> = {
  model: { auto: { id: "auto", name: "Automatic", about: "Picked for each message." } },
  effort: {
    default: { id: "default", name: "The model's own" },
    low: { id: "low", name: "Low" },
    medium: { id: "medium", name: "Medium" },
    high: { id: "high", name: "High" },
    xhigh: { id: "xhigh", name: "Very high" },
    max: { id: "max", name: "The most" },
  },
};

type Raw = Record<string, unknown>;
const rows = (value: unknown): Raw[] => (Array.isArray(value) ? value.filter((v) => v && typeof v === "object") : []);
const text = (value: unknown): string => (typeof value === "string" ? value : "");

/** What the session of a task lets a person change, in the order the page shows it. */
export function picksOf(session: unknown): Pick[] {
  const state = (session && typeof session === "object" ? session : {}) as Raw;
  const out: Pick[] = [];
  const modes = rows(state.modes)
    .map((mode): Choice => {
      const id = text(mode.id);
      const [name, about] = MODES[id] ?? [text(mode.name) || id, text(mode.description) || undefined];
      return { id, name, ...(about ? { about } : {}) };
    })
    .filter((mode) => mode.id);
  const rank = (id: string) => (ORDER.includes(id) ? ORDER.indexOf(id) : ORDER.length);
  const now = text(state.current_mode_id);
  if (modes.length > 1 && now) out.push({ id: MODE, title: "When it asks you", now, choices: modes.sort((a, b) => rank(a.id) - rank(b.id)) });
  for (const option of rows(state.config_options)) {
    const id = text(option.id);
    // The mode told once more (ACP's `mode` category), and switches, which no agent here has.
    if (!id || option.category === MODE || id === MODE || option.type !== "select") continue;
    const choices = rows(option.options)
      .flatMap((entry) => (Array.isArray(entry.options) ? rows(entry.options) : [entry]))
      .map((value): Choice => {
        const known = VALUES[id]?.[text(value.value)];
        const about = text(value.description);
        return known ?? { id: text(value.value), name: text(value.name) || text(value.value), ...(about ? { about } : {}) };
      })
      .filter((choice) => choice.id);
    const current = text(option.currentValue);
    if (choices.length > 1 && current) out.push({ id, title: TITLES[id] ?? (text(option.name) || id), now: current, choices });
  }
  return out;
}

const nameOf = (pick: Pick): string => pick.choices.find((choice) => choice.id === pick.now)?.name ?? pick.now;

/** The picks in a few words: "Doesn't ask", "Asks first · claude-opus-5 · High". What is left to the
 * agent is not said. */
export function pickWords(picks: Pick[]): string {
  const said = picks.filter((pick) => pick.id === MODE || !["auto", "default"].includes(pick.now));
  return said.map(nameOf).join(" · ") || "Settings";
}

/** The body that changes `id` to `value`. */
export const pickBody = (id: string, value: string): Raw => (id === MODE ? { mode_id: value } : { config: { id, value } });
