import { describe, expect, test } from "bun:test";
import { mkdtempSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { install, MAX_RESULT_TEXT, socketSink, type Pi, type Sink } from "./index";

type Handler = (event: any, ctx: any) => unknown;

function fakePi() {
  const handlers = new Map<string, Handler[]>();
  const pi: Pi = {
    on(name, handler) {
      handlers.set(name, [...(handlers.get(name) ?? []), handler]);
    },
  };
  const emit = (name: string, event: any, ctx: any = {}) => {
    for (const h of handlers.get(name) ?? []) h({ type: name, ...event }, ctx);
  };
  return { pi, emit };
}

function memorySink() {
  const lines: any[] = [];
  let listener: (line: string) => void = () => {};
  const sink: Sink = {
    write: (line) => lines.push(JSON.parse(line)),
    onLine: (h) => {
      listener = h;
    },
    close: () => {},
  };
  return { sink, lines, fromSm: (obj: unknown) => listener(JSON.stringify(obj)) };
}

describe("omp-bridge", () => {
  test("a run becomes a run_started, text deltas, a tool call and a finish", () => {
    const { pi, emit } = fakePi();
    const { sink, lines } = memorySink();
    install(pi, sink);
    const msg = { role: "assistant", timestamp: 42 };
    emit("session_start", {}, { cwd: "/w", sessionManager: { getSessionId: () => "s1" } });
    emit("before_agent_start", { reason: "prompt", prompt: "add a health route", systemPrompt: [] });
    emit("message_update", { message: msg, assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "On " } });
    emit("message_update", { message: msg, assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "it." } });
    emit("message_update", { message: msg, assistantMessageEvent: { type: "toolcall_start", contentIndex: 1 } });
    emit("message_end", { message: msg });
    emit("message_end", { message: { role: "user" } });
    emit("tool_execution_start", { toolCallId: "t1", toolName: "edit", args: { path: "a.rs" } });
    emit("tool_execution_end", { toolCallId: "t1", toolName: "edit", result: { ok: true }, isError: false });
    emit("agent_end", { messages: [msg], willContinue: true });
    emit("agent_end", { messages: [{ ...msg, stopReason: "stop" }] });
    expect(lines.map((l) => l.kind)).toEqual([
      "session",
      "run_started",
      "text_delta",
      "text_delta",
      "message_end",
      "tool_start",
      "tool_end",
      "run_finished",
    ]);
    expect(lines[0]).toEqual({ v: 1, kind: "session", session_id: "s1", cwd: "/w" });
    expect(lines[2]).toEqual({ v: 1, kind: "text_delta", message_id: "m42", delta: "On " });
    expect(lines[4].message_id).toBe("m42");
    expect(lines[6].result).toEqual({ content: [] });
    expect(lines[7]).toEqual({ v: 1, kind: "run_finished", stop_reason: "stop" });
  });

  test("only a tool result's text travels, capped", () => {
    const { pi, emit } = fakePi();
    const { sink, lines } = memorySink();
    install(pi, sink);
    const big = "x".repeat(MAX_RESULT_TEXT + 10);
    emit("tool_execution_end", {
      toolCallId: "t1",
      toolName: "read",
      isError: false,
      result: { content: [{ type: "text", text: "hi" }, { type: "image", data: "..." }, { type: "text", text: big }], details: { file: "secret" } },
    });
    expect(lines[0].result.content.length).toBe(2);
    expect(lines[0].result.content[0]).toEqual({ type: "text", text: "hi" });
    expect(lines[0].result.content[1].text.endsWith("[truncated]")).toBe(true);
    expect(JSON.stringify(lines[0])).not.toContain("secret");
  });

  test("a cancel from sm stops the running turn", () => {
    const { pi, emit } = fakePi();
    const { sink, fromSm } = memorySink();
    install(pi, sink);
    let aborted = 0;
    let idle = false;
    const ctx = { isIdle: () => idle, abort: () => aborted++ };
    fromSm({ kind: "cancel" }); // no context yet
    emit("before_agent_start", { reason: "prompt", prompt: "go", systemPrompt: [] }, ctx);
    fromSm({ kind: "cancel" });
    expect(aborted).toBe(1);
    idle = true;
    fromSm({ kind: "cancel" }); // nothing running
    expect(aborted).toBe(1);
  });

  test("a failed model call ends the run as run_error", () => {
    const { pi, emit } = fakePi();
    const { sink, lines } = memorySink();
    install(pi, sink);
    emit("agent_end", { messages: [{ role: "assistant", stopReason: "error", errorMessage: "rate limited" }] });
    expect(lines).toEqual([{ v: 1, kind: "run_error", message: "rate limited" }]);
  });

  test("sm's answer resolves an open approval, and only that one", () => {
    const { pi, emit } = fakePi();
    const { sink, lines, fromSm } = memorySink();
    install(pi, sink);
    const resolved: [string, string][] = [];
    const ctx = { resolveToolApproval: (id: string, answer: string) => (resolved.push([id, answer]), true) };
    emit(
      "tool_approval_requested",
      { approvalId: "a1", toolCallId: "t1", toolName: "bash", reason: "runs a command", prompt: { full: "Run ls?", compact: "ls" }, answerable: true },
      ctx,
    );
    emit("tool_approval_requested", { approvalId: "a2", toolCallId: "t2", toolName: "bash", prompt: { full: "x", compact: "x" }, answerable: false }, ctx);
    expect(lines[0]).toEqual({
      v: 1,
      kind: "approval_requested",
      approval_id: "a1",
      tool_call_id: "t1",
      tool_name: "bash",
      reason: "runs a command",
      prompt: "Run ls?",
      answerable: true,
    });
    fromSm({ kind: "resolve_approval", approval_id: "a2", answer: "once" }); // not answerable
    fromSm({ kind: "resolve_approval", approval_id: "zz", answer: "once" }); // unknown
    fromSm({ kind: "resolve_approval", approval_id: "a1", answer: "always" }); // not an answer omp takes
    fromSm("not json at all");
    expect(resolved).toEqual([]);
    fromSm({ kind: "resolve_approval", approval_id: "a1", answer: "session" });
    expect(resolved).toEqual([["a1", "session"]]);
    emit("tool_approval_resolved", { approvalId: "a1", toolCallId: "t1", toolName: "bash", approved: true, by: "extension" });
    fromSm({ kind: "resolve_approval", approval_id: "a1", answer: "once" }); // closed
    expect(resolved.length).toBe(1);
    expect(lines.at(-1)).toEqual({ v: 1, kind: "approval_resolved", approval_id: "a1", approved: true, by: "extension" });
  });

  test("lines travel over a real unix socket in both directions", async () => {
    const path = join(mkdtempSync(join(tmpdir(), "omp-bridge-")), "sm.sock");
    const got: any[] = [];
    let client: any;
    const server = createServer((c) => {
      client = c;
      c.setEncoding("utf8");
      let buf = "";
      c.on("data", (d: string) => {
        buf += d;
        let nl: number;
        while ((nl = buf.indexOf("\n")) >= 0) {
          got.push(JSON.parse(buf.slice(0, nl)));
          buf = buf.slice(nl + 1);
        }
      });
    });
    await new Promise<void>((r) => server.listen(path, r));
    const { pi, emit } = fakePi();
    install(pi, socketSink(path));
    const resolved: string[] = [];
    emit("before_agent_start", { reason: "prompt", prompt: "hi", systemPrompt: [] }); // queued until connected
    emit(
      "tool_approval_requested",
      { approvalId: "a9", toolCallId: "t9", toolName: "bash", prompt: { full: "ok?", compact: "ok?" }, answerable: true },
      { resolveToolApproval: (id: string, a: string) => (resolved.push(`${id}:${a}`), true) },
    );
    for (let i = 0; i < 100 && got.length < 2; i++) await Bun.sleep(10);
    expect(got.map((l) => l.kind)).toEqual(["run_started", "approval_requested"]);
    client.write(`${JSON.stringify({ kind: "resolve_approval", approval_id: "a9", answer: "deny" })}\n`);
    for (let i = 0; i < 100 && resolved.length < 1; i++) await Bun.sleep(10);
    expect(resolved).toEqual(["a9:deny"]);
    emit("session_shutdown", {});
    server.close();
  });

  test("a missing socket never breaks the session", () => {
    const { pi, emit } = fakePi();
    install(pi, socketSink("/nonexistent/dir/sm.sock"));
    expect(() => emit("before_agent_start", { reason: "prompt", prompt: "hi", systemPrompt: [] })).not.toThrow();
  });
});
