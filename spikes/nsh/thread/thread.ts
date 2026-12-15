// A small reducer over the hub's thread subscription (docs/specs/turn-event.md §6):
// `hello`, `snapshot`, `event`, `live`. Only what the spike shows: run state and the text of
// each message. client-core's ThreadView is the real reducer; this is enough to prove nsh can
// hold a live subscription and redraw from it.

export type Line = { id: string; role: "agent" | "user"; text: string };

export type ThreadState = {
  connection: "connecting" | "catching up" | "live" | "closed";
  lastSeq: number;
  run: "idle" | "running" | "finished" | "error";
  lines: Line[];
  closeCode?: number;
};

export const initial: ThreadState = { connection: "connecting", lastSeq: 0, run: "idle", lines: [] };

type Envelope = { seq: number; event: { type: string; [k: string]: unknown } };
export type Incoming =
  | { type: "hello"; head_seq: number; replay_from: number }
  | { type: "snapshot"; at_seq: number; states: unknown }
  | { type: "event"; envelope: Envelope }
  | { type: "live" };

export function apply(state: ThreadState, msg: Incoming): ThreadState {
  switch (msg.type) {
    case "hello":
      return { ...state, connection: "catching up" };
    case "snapshot":
      return state;
    case "live":
      return { ...state, connection: "live" };
    case "event": {
      const { seq, event } = msg.envelope;
      if (seq <= state.lastSeq) return state;
      const next = { ...state, lastSeq: seq };
      switch (event.type) {
        case "RunStarted":
          return { ...next, run: "running" };
        case "RunFinished":
          return { ...next, run: "finished" };
        case "RunError":
          return { ...next, run: "error" };
        case "UserMessage":
          return {
            ...next,
            lines: [...next.lines, { id: `u${seq}`, role: "user", text: String(event.text ?? "") }],
          };
        case "TextMessageStart":
          return {
            ...next,
            lines: [...next.lines, { id: String(event.message_id), role: "agent", text: "" }],
          };
        case "TextMessageContent": {
          const id = String(event.message_id);
          const delta = String(event.delta ?? "");
          const has = next.lines.some((l) => l.id === id);
          const lines = has
            ? next.lines.map((l) => (l.id === id ? { ...l, text: l.text + delta } : l))
            : [...next.lines, { id, role: "agent" as const, text: delta }];
          return { ...next, lines };
        }
        default:
          return next;
      }
    }
  }
}
