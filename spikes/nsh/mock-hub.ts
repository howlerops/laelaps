// A stand-in for the hub's thread subscription (turn-event.md §6), for the nsh spike only.
// Replays three stored events, says `live`, then streams two more after a short wait.
const port = Number(process.env.PORT ?? 8789);
const env = (seq: number, event: Record<string, unknown>) => ({
  type: "event",
  envelope: { v: 1, seq, thread_id: "th_1", task_id: "tk_1", run_id: "run_1", ts: new Date().toISOString(), event },
});
const stored = [
  env(1, { type: "UserMessage", text: "Add a health route" }),
  env(2, { type: "RunStarted", reason: "prompt", agent_id: "agt_omp", machine_id: "mch_laptop" }),
  env(3, { type: "TextMessageContent", message_id: "msg_a1", delta: "Adding the route now." }),
];
Bun.serve({
  port,
  hostname: "127.0.0.1",
  fetch(req, server) {
    if (new URL(req.url).pathname.endsWith("/subscribe") && server.upgrade(req)) return;
    return new Response("not found", { status: 404 });
  },
  websocket: {
    open(ws) {
      ws.send(JSON.stringify({ type: "hello", head_seq: 3, replay_from: 1 }));
      ws.send(JSON.stringify({ type: "snapshot", at_seq: 0, states: {} }));
      for (const m of stored) ws.send(JSON.stringify(m));
      ws.send(JSON.stringify({ type: "live" }));
      setTimeout(() => ws.send(JSON.stringify(env(4, { type: "TextMessageContent", message_id: "msg_a1", delta: " Done." }))), 300);
      setTimeout(() => ws.send(JSON.stringify(env(5, { type: "RunFinished", outcome: "success" }))), 600);
    },
    message() {},
  },
});
console.log(`mock hub on ${port}`);
