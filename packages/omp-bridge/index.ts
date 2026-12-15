// @sprite-machine/omp-bridge (ledger M7-006; plan rev 7 §3, D1 and D2).
//
// Load it in omp (`omp -e packages/omp-bridge/index.ts`, or copy it to ~/.omp/agent/extensions/)
// with SM_OMP_BRIDGE set to the unix socket `sm` listens on. Each lifecycle event omp raises is
// written to the socket as one JSON line (docs/specs/omp-bridge.md); `sm` maps them to
// TurnEvents. Lines `sm` writes back answer tool approvals, so an approval given on the hub (a
// phone, the web page) resolves the prompt in omp. Without SM_OMP_BRIDGE the extension does
// nothing, so it is safe to keep installed.

import { connect, type Socket } from "node:net";

export const PROTOCOL_VERSION = 1;

type Handler = (event: any, ctx: any) => unknown;
export type Pi = { on(name: string, handler: Handler): void };

/** One line from omp to sm. */
export type BridgeMessage =
  | { v: 1; kind: "session"; session_id: string; cwd?: string }
  | { v: 1; kind: "run_started"; reason: string; prompt: string }
  | { v: 1; kind: "text_delta"; message_id: string; delta: string }
  | { v: 1; kind: "thinking_delta"; message_id: string; delta: string }
  | { v: 1; kind: "message_end"; message_id: string; role: string }
  | { v: 1; kind: "tool_start"; tool_call_id: string; tool_name: string; args: unknown }
  | {
      v: 1;
      kind: "tool_end";
      tool_call_id: string;
      tool_name: string;
      is_error: boolean;
      result: { content: { type: "text"; text: string }[] };
    }
  | {
      v: 1;
      kind: "approval_requested";
      approval_id: string;
      tool_call_id: string;
      tool_name: string;
      reason?: string;
      prompt?: string;
      answerable: boolean;
    }
  | { v: 1; kind: "approval_resolved"; approval_id: string; approved: boolean; by: string }
  | { v: 1; kind: "run_finished"; stop_reason: string }
  | { v: 1; kind: "run_error"; message: string }
  | { v: 1; kind: "shutdown" };

/** One line from sm to omp. `answer` is omp's: "once", "session" or "deny". */
export type SmCommand =
  | { kind: "resolve_approval"; approval_id: string; answer: "once" | "session" | "deny" }
  | { kind: "cancel" };

/** Where lines go; a socket in use, an array in tests. */
export interface Sink {
  write(line: string): void;
  onLine(handler: (line: string) => void): void;
  close(): void;
}

export function socketSink(path: string): Sink {
  const pending: string[] = [];
  let socket: Socket | null = null;
  let ready = false;
  let buffered = "";
  const listeners: ((line: string) => void)[] = [];
  socket = connect(path, () => {
    ready = true;
    for (const line of pending.splice(0)) socket!.write(line);
  });
  socket.setEncoding("utf8");
  socket.on("data", (chunk: string) => {
    buffered += chunk;
    let nl: number;
    while ((nl = buffered.indexOf("\n")) >= 0) {
      const line = buffered.slice(0, nl);
      buffered = buffered.slice(nl + 1);
      if (line.trim()) for (const l of listeners) l(line);
    }
  });
  // sm not listening (or gone) must never break the session: drop lines quietly.
  socket.on("error", () => {
    ready = false;
    socket = null;
  });
  return {
    write(line) {
      if (socket && ready) socket.write(line);
      else if (socket) pending.push(line);
    },
    onLine(handler) {
      listeners.push(handler);
    },
    close() {
      socket?.end();
    },
  };
}

/** Longest text part sent for a tool result; the hub keeps envelopes small (turn-event.md §2). */
export const MAX_RESULT_TEXT = 16 * 1024;

/** Only a tool result's text parts travel, capped: omp's `details` can hold whole files. */
export function resultText(result: any): { content: { type: "text"; text: string }[] } {
  const parts = Array.isArray(result?.content) ? result.content : [];
  return {
    content: parts
      .filter((p: any) => p?.type === "text" && typeof p.text === "string")
      .map((p: any) => ({
        type: "text" as const,
        text: p.text.length > MAX_RESULT_TEXT ? `${p.text.slice(0, MAX_RESULT_TEXT)}\n[truncated]` : p.text,
      })),
  };
}

/** One id per assistant message, from its start time; deltas of every content block share it. */
function messageId(message: any): string {
  return `m${message?.timestamp ?? 0}`;
}

export function install(rawPi: Pi, sink: Sink): void {
  // The latest context omp handed us; it can stop the running turn.
  let current: any = null;
  const pi: Pi = {
    on(name, handler) {
      rawPi.on(name, (event, ctx) => {
        if (ctx) current = ctx;
        return handler(event, ctx);
      });
    },
  };
  const send = (msg: BridgeMessage) => sink.write(`${JSON.stringify(msg)}\n`);
  // Answers for approvals, kept with the context that can resolve them.
  const open = new Map<string, any>();

  sink.onLine((line) => {
    let cmd: SmCommand;
    try {
      cmd = JSON.parse(line);
    } catch {
      return;
    }
    if (cmd?.kind === "cancel") {
      if (current && !current.isIdle?.()) current.abort?.();
      return;
    }
    if (cmd?.kind !== "resolve_approval") return;
    if (!["once", "session", "deny"].includes(cmd.answer)) return;
    const ctx = open.get(cmd.approval_id);
    if (!ctx) return;
    ctx.resolveToolApproval(cmd.approval_id, cmd.answer);
  });

  pi.on("session_start", (_e, ctx) => {
    const sessionId = ctx?.sessionManager?.getSessionId?.() ?? "";
    send({ v: 1, kind: "session", session_id: sessionId, cwd: ctx?.cwd });
  });
  pi.on("before_agent_start", (e) => {
    send({ v: 1, kind: "run_started", reason: e.reason, prompt: e.prompt });
  });
  pi.on("message_update", (e) => {
    const a = e.assistantMessageEvent;
    if (a?.type === "text_delta") {
      send({ v: 1, kind: "text_delta", message_id: messageId(e.message), delta: a.delta });
    } else if (a?.type === "thinking_delta") {
      send({ v: 1, kind: "thinking_delta", message_id: messageId(e.message), delta: a.delta });
    }
  });
  pi.on("message_end", (e) => {
    if (e.message?.role === "assistant") {
      send({ v: 1, kind: "message_end", message_id: messageId(e.message), role: "assistant" });
    }
  });
  pi.on("tool_execution_start", (e) => {
    send({ v: 1, kind: "tool_start", tool_call_id: e.toolCallId, tool_name: e.toolName, args: e.args });
  });
  pi.on("tool_execution_end", (e) => {
    send({
      v: 1,
      kind: "tool_end",
      tool_call_id: e.toolCallId,
      tool_name: e.toolName,
      is_error: Boolean(e.isError),
      result: resultText(e.result),
    });
  });
  pi.on("tool_approval_requested", (e, ctx) => {
    if (e.answerable) open.set(e.approvalId, ctx);
    e.signal?.addEventListener?.("abort", () => open.delete(e.approvalId));
    send({
      v: 1,
      kind: "approval_requested",
      approval_id: e.approvalId,
      tool_call_id: e.toolCallId,
      tool_name: e.toolName,
      reason: e.reason,
      prompt: e.prompt?.full,
      answerable: Boolean(e.answerable),
    });
  });
  pi.on("tool_approval_resolved", (e) => {
    open.delete(e.approvalId);
    send({ v: 1, kind: "approval_resolved", approval_id: e.approvalId, approved: Boolean(e.approved), by: e.by ?? "local" });
  });
  pi.on("agent_end", (e) => {
    // A settle that omp will continue by itself is not the end of the run.
    if (e.willContinue) return;
    const last = [...(e.messages ?? [])].reverse().find((m: any) => m?.role === "assistant");
    if (last?.stopReason === "error") {
      send({ v: 1, kind: "run_error", message: last.errorMessage ?? "the model call failed" });
    } else {
      send({ v: 1, kind: "run_finished", stop_reason: last?.stopReason ?? "stop" });
    }
  });
  pi.on("session_shutdown", () => {
    send({ v: 1, kind: "shutdown" });
    sink.close();
  });
}

export default function (pi: Pi): void {
  const path = process.env.SM_OMP_BRIDGE;
  if (!path) return;
  install(pi, socketSink(path));
}
