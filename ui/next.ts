// What Teumi offers to do next with an idea (standard §7, IDEA-042), from what is on its page and
// nothing else: no agent runs for it. One step leads, and at most two more stand behind it.

import type { Hand } from "./screens/Ask";

export type Step = { id: "draft-page" | "interview-me" | "show-me" | "split-newest" | "draft-detours"; label: string; hand: Hand };
export type Next = { says: string; steps: Step[] };

/** What the page holds so far. */
export type Held = { body: string; talks: { id: string; title: string }[]; thoughts: number; sketches: number; detours: number };

/** Under this many characters a page is a start, and what is still open comes before a picture of it. */
export const SHORT = 600;

const ASK: Step = { id: "interview-me", label: "Interview me", hand: { say: "Interview me", draft: "interview" } };
const SHOW: Step = { id: "show-me", label: "Show me a sketch", hand: { say: "Show me" } };
const START: Step = { id: "draft-page", label: "Draft it for me", hand: { say: "Draft the page for me", start: true } };
const REST: Step = { id: "draft-page", label: "Write the rest for me", hand: { say: "Write the rest for me", draft: "page" } };
const ASIDE: Step = { id: "draft-detours", label: "Suggest side thoughts", hand: { say: "Suggest side thoughts", draft: "detours" } };

/** What a press asks for, by the words it stands as in the conversation; "" when nobody pressed it. */
export const pressOf = (words: string): Hand | null => [SHOW, START, REST, ASIDE].find((step) => "say" in step.hand && step.hand.say === words)?.hand ?? null;

export function nextOf(held: Held): Next {
  const body = held.body.trim();
  const newest = held.talks[0];
  if (newest && held.thoughts === 0) {
    const pick: Step = { id: "split-newest", label: "Pick out what matters", hand: { split: newest.id } };
    return { says: `Teumi can pick out what matters in “${newest.title}”, in the words it was said in.`, steps: [pick, ASK, body ? SHOW : START] };
  }
  if (!body) return { says: "Teumi can write the page from the title and what you added, or ask you about it first.", steps: [START, ASK] };
  if (held.sketches > 0) return { says: "Say what you'd change, on the page or in the sketch. Or have Teumi ask what is still open.", steps: [ASK, ...(held.detours === 0 ? [ASIDE] : [])] };
  if (body.length < SHORT) return { says: "That's a start. Teumi can ask what's still open, one question at a time, and write the page from what you answer.", steps: [ASK, SHOW, REST] };
  return { says: "There's enough here to look at. Teumi can build a web page you can click through.", steps: [SHOW, ASK, ...(held.detours === 0 ? [ASIDE] : [])] };
}
