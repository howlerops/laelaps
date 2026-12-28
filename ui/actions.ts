// What can be done here and now, from the list in ./actionList.ts. A button that names its action offers
// it for as long as it is on the screen, with the same press: the palette lists it and its keys run it,
// and both go when the button does, or while it is disabled.

import { cleanup, effect, signal, untracked } from "nsh";
import type { CommandItem } from "nsh/base";
import { ACTIONS, type Action, type ActionId } from "./actionList";
import { bindKey, keyOf, ownCommands } from "./config/ui";

export type Offered = {
  id: ActionId;
  /** Which one, where the page has several: "Interview with Ana". */
  about?: () => string | undefined;
  /** The button's own words, where they say which way it goes. */
  says?: () => string | undefined;
  off?: () => boolean;
  run: () => void;
};

/** In the order they came on the screen. */
const here = new Set<Offered>();
const changed = signal(0);
const touch = () => changed.set(untracked(changed) + 1);

/** The keys a person may give it in keys.json. */
const command = (id: ActionId) => `command:${id}` as const;
/** `command:<id>` is a command of the person's own profile, which then has the keys. */
const theirs = (id: ActionId) => ownCommands().has(id);

/** Dialogs that are open over the page: its keys wait until they are gone. */
const over = new Set<object>();
export function covers(open: () => boolean): void {
  const me = {};
  effect(() => void (open() ? over.add(me) : over.delete(me)));
  cleanup(() => over.delete(me));
}

function press(it: Offered) {
  if (!here.has(it) || untracked(() => it.off?.())) return;
  untracked(it.run);
}

/** Offers an action while the component that calls this is on the screen. */
export function offer(it: Offered): void {
  here.add(it);
  touch();
  cleanup(() => {
    here.delete(it);
    touch();
  });
  // One of several has no keys: they would not say which.
  if (it.about) return;
  const { typing }: Action = ACTIONS[it.id];
  effect(() => (theirs(it.id) ? undefined : bindKey(command(it.id), () => void (over.size === 0 && press(it)), { when: typing ? "always" : "notEditing" })));
}

/** The same for a button, by its props. */
export function offered(props: { action?: ActionId; about?: string; label?: string; disabled?: boolean; busy?: boolean; onPress?: () => void }): void {
  const id = untracked(() => props.action);
  if (!id) return;
  const one = untracked(() => props.about) !== undefined;
  offer({ id, about: one ? () => props.about : undefined, says: () => props.label, off: () => !!props.disabled || !!props.busy, run: () => props.onPress?.() });
}

function labelOf(it: Offered): string {
  const { label }: Action = ACTIONS[it.id];
  const words = typeof label === "string" ? label : (label[it.says?.() ?? ""] ?? Object.values(label)[0]);
  const about = it.about?.()?.replace(/\s+/g, " ").trim();
  if (!about) return words;
  return `${words} ${about.length > 60 ? `${about.slice(0, 60).trimEnd()}…` : about}`;
}

/** The palette's entries for what is on the screen: the page's own first, and one for each thing on it
 * (`each`), which go last. */
export function onScreen(each: boolean): (CommandItem & { run: () => void })[] {
  changed();
  return [...here]
    .filter((it) => !!it.about === each && !it.off?.())
    .map((it) => {
      const { words }: Action = ACTIONS[it.id];
      return {
        id: `do:${it.id}:${numberOf(it)}`,
        label: labelOf(it),
        keywords: [...(words ?? [])],
        group: each ? "On this page" : "This page",
        shortcut: (!each && !theirs(it.id) && keyOf(command(it.id))) || undefined,
        run: () => press(it),
      };
    });
}

// The palette keeps its place by id while the page behind it changes.
const numbers = new WeakMap<Offered, number>();
let last = 0;
function numberOf(it: Offered): number {
  const had = numbers.get(it) ?? ++last;
  numbers.set(it, had);
  return had;
}
