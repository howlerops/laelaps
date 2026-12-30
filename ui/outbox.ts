// The outbound queue (client-api.md §3, ported from web/src/outbox.js). A prompt is written to the
// outbox in the app's storage before it is sent and removed only after the hub accepted it, so it
// survives going offline and a restart; it is sent with the same Idempotency-Key on every try, so a
// send whose answer was lost is replayed by the hub, never done twice. The outbox holds only the
// prompt body (text and file parts); the session token stays in the request header.

import { signal, Storage } from "nsh";
import { ApiError, newId, request, session } from "./hub";

const KEY = "sm.outbox";
export const RETRY_MS = 5000;

/** `now`: while the agent works, it gets the words at its next step, not after its turn. */
export type Prompt = { task_id: string; message_id: string; parts: unknown[]; now?: boolean };
export type Entry = { key: string; thread_id: string; body: Prompt; preview: string; queued_at: string; error?: string };
/** The hub's answer to a prompt. */
export type Reply = { status?: string; position?: number; sending?: boolean };
/** What a send of one entry came to: sent (the hub's reply), still waiting, or refused for good. */
export type Outcome = { state: "sent"; reply: Reply | null } | { state: "waiting" } | { state: "failed"; status: number };

/** The queued prompts, oldest first. */
export const outbox = signal<Entry[]>([]);
let loaded = false;

async function read(): Promise<Entry[]> {
  try {
    const list = JSON.parse((await Storage.getItem(KEY)) ?? "null");
    return Array.isArray(list) ? (list as Entry[]) : [];
  } catch {
    return [];
  }
}

async function write(list: Entry[]): Promise<void> {
  outbox.set(list);
  try {
    await Storage.setItem(KEY, JSON.stringify(list));
  } catch {
    // Storage refused: the queue lives while the app runs.
  }
}

/** Reads the stored queue once (at start). */
export async function loadOutbox(): Promise<void> {
  if (loaded) return;
  loaded = true;
  outbox.set(await read());
}

/** Queues a prompt for a thread. */
export async function enqueue(threadId: string, body: Prompt, preview: string): Promise<Entry> {
  await loadOutbox();
  const entry: Entry = { key: newId("idk"), thread_id: threadId, body, preview, queued_at: new Date().toISOString() };
  await write([...outbox(), entry]);
  return entry;
}

export async function removeEntry(key: string): Promise<void> {
  await write(outbox().filter((entry) => entry.key !== key));
}

/** Tries a refused prompt once more (same Idempotency-Key): Failed · Retry. */
export async function retryEntry(key: string): Promise<void> {
  await write(outbox().map((entry) => (entry.key === key ? { ...entry, error: undefined } : entry)));
  await flushOutbox();
}

/** Forgets every queued prompt (sign out: they belong to the person who left). */
export async function clearOutbox(): Promise<void> {
  await write([]);
}

/** Who waits for the hub's answer to an entry, until the conversation shows its message. */
const landing = new Map<string, (reply: Reply | null) => void>();

/** The conversation has this entry's message, so the hub does: its answer is not waited for any more,
 * and `reply` stands for it. While a sleeping copy wakes, that answer comes only once it is up. */
export async function landed(key: string, reply: Reply | null = null): Promise<void> {
  landing.get(key)?.(reply);
  await removeEntry(key);
}

let sending: Promise<Map<string, Outcome>> | null = null;

/** Sends the queued prompts in order; stops at the first network or server failure. Resolves to
 * what became of each entry it tried. */
export function flushOutbox(): Promise<Map<string, Outcome>> {
  sending ??= (async () => {
    const outcomes = new Map<string, Outcome>();
    try {
      await loadOutbox();
      // Signed out (or the session just ended): nothing goes until someone signs in again.
      if (!session()) return outcomes;
      for (const entry of outbox()) {
        if (entry.error) continue;
        try {
          const reply = await Promise.race([
            request<Reply>("POST", `/v1/threads/${encodeURIComponent(entry.thread_id)}/prompts`, { body: entry.body, key: entry.key }),
            new Promise<Reply | null>((resolve) => landing.set(entry.key, resolve)),
          ]).finally(() => landing.delete(entry.key));
          await removeEntry(entry.key);
          outcomes.set(entry.key, { state: "sent", reply });
        } catch (error) {
          const status = error instanceof ApiError ? error.status : 0;
          const refused = status >= 400 && status < 500 && status !== 429 && status !== 401;
          if (!refused) {
            outcomes.set(entry.key, { state: "waiting" });
            break;
          }
          // The hub will never take this one: kept so the person sees it and can discard it.
          await write(outbox().map((e) => (e.key === entry.key ? { ...e, error: `${status} ${(error as ApiError).code}` } : e)));
          outcomes.set(entry.key, { state: "failed", status });
        }
      }
    } finally {
      sending = null;
    }
    return outcomes;
  })();
  return sending;
}

/** Sends now and every few seconds while any prompt waits. Returns a function that stops it. */
export function startOutbox(): () => void {
  const attempt = () => {
    if (session() && outbox().some((entry) => !entry.error)) void flushOutbox();
  };
  void loadOutbox().then(attempt);
  const timer = setInterval(attempt, RETRY_MS);
  return () => clearInterval(timer);
}
