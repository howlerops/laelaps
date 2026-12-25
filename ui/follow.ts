// Following one task's conversation live, for a panel beside something else (screens/Ask.tsx): the
// events the task has, then each new one as it comes, over the same socket as the task's own screen.

import { cleanup, signal } from "nsh";
import { ApiError, request, socketUrl } from "./hub";
import { apply, empty, type Envelope, type Transcript } from "./transcript";

const RETRY_MS = 2000;

/** Follows a task while the component that called it is there. `gone`: the hub has no such task. */
export function followTask(id: string) {
  const model = signal<Transcript>(empty(true));
  const state = signal<"connecting" | "live" | "gone">("connecting");
  const path = (rest: string) => `/v1/threads/${encodeURIComponent(id)}${rest}`;
  let socket: WebSocket | null = null;
  let retry: ReturnType<typeof setTimeout> | null = null;
  let stopped = false;
  cleanup(() => {
    stopped = true;
    if (retry) clearTimeout(retry);
    socket?.close();
  });
  const again = () => {
    if (stopped) return;
    state.set("connecting");
    retry = setTimeout(() => void open(), RETRY_MS);
  };
  const read = (data: unknown) => {
    if (typeof data !== "string") return;
    let message: { type?: string; envelope?: Envelope; states?: Record<string, unknown>; at_seq?: number };
    try {
      message = JSON.parse(data);
    } catch {
      return;
    }
    if (message.type === "snapshot" && message.states && typeof message.at_seq === "number") {
      if (model().lastSeq <= message.at_seq) model.set({ ...model(), states: message.states });
    } else if (message.type === "event" && message.envelope) {
      const next = { ...model(), items: model().items };
      if (apply(next, message.envelope)) model.set(next);
    } else if (message.type === "live") state.set("live");
  };
  const open = async () => {
    if (stopped) return;
    try {
      const { ticket } = await request<{ ticket: string }>("POST", path("/subscribe-ticket"), { body: {} });
      if (stopped) return;
      const ws = new WebSocket(socketUrl(path(`/subscribe?after=${model().lastSeq}&ticket=${encodeURIComponent(ticket)}`)));
      socket = ws;
      ws.onmessage = (event: { data: unknown }) => read(event.data);
      ws.onclose = again;
    } catch (error) {
      if (stopped || (error instanceof ApiError && error.status === 401)) return;
      if (error instanceof ApiError && error.status === 404) state.set("gone");
      else again();
    }
  };
  void open();
  const stop = (task: string) => request("POST", path("/cancel"), { body: { task_id: task }, key: true });
  return { model, state, stop };
}
