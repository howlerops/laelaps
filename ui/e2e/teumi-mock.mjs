#!/usr/bin/env node
// A scripted Teumi for ui/e2e/ideas.test.tsx: `sm rc` finds it on PATH as `teumi` and drives it over
// ACP, as it drives the real one. It answers from what it is given and uses the tools of the fleet
// MCP server it is handed, asking before it saves. No model and no account behind it.
import { createInterface } from "node:readline";

if (process.argv.includes("--version")) {
  console.log("teumi 0.1.19");
  process.exit(0);
}

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const waiting = new Map();
let calls = 0;
const ask = (method, params) =>
  new Promise((resolve) => {
    const id = `m${(calls += 1)}`;
    waiting.set(id, resolve);
    send({ id, method, params });
  });

const sessions = new Map();

/** One tool of the fleet server: what it says, and whether it refused. */
async function tool(session, name, args) {
  const reply = await fetch(session.fleet.url, {
    method: "POST",
    headers: { "content-type": "application/json", accept: "application/json, text/event-stream", ...Object.fromEntries((session.fleet.headers ?? []).map((h) => [h.name, h.value])) },
    body: JSON.stringify({ jsonrpc: "2.0", id: (calls += 1), method: name ? "tools/call" : "tools/list", params: name ? { name, arguments: args } : {} }),
  });
  const answer = await reply.json();
  if (!name) return answer.result.tools.map((t) => t.name);
  if (answer.error) return { text: answer.error.message, refused: true };
  return { text: answer.result.content[0].text, refused: answer.result.isError };
}

async function prompt({ sessionId, prompt: blocks }) {
  const session = sessions.get(sessionId);
  session.asked += 1;
  const texts = blocks.filter((b) => b.type === "text").map((b) => b.text);
  const question = texts[0] ?? "";
  const added = texts.slice(1).join("\n");
  const update = (body) => send({ method: "session/update", params: { sessionId, update: body } });
  const say = (text) => update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text } });
  /** Shows a step, asks first when it writes, runs it. */
  const step = async (name, args, asks) => {
    const toolCallId = `t${(calls += 1)}`;
    // As Teumi titles a step since 0.1.19.
    const words = Object.keys(args).length ? ` ${JSON.stringify(args)}`.slice(0, 200) : "";
    const call = { toolCallId, title: `fleet ${name}${words}`, kind: "other", rawInput: args };
    update({ sessionUpdate: "tool_call", ...call, status: "pending" });
    if (asks) {
      const { outcome } = await ask("session/request_permission", {
        sessionId,
        toolCall: call,
        options: [
          { optionId: "yes", name: "Allow", kind: "allow_once" },
          { optionId: "no", name: "Reject", kind: "reject_once" },
        ],
      });
      if (outcome.optionId !== "yes") {
        update({ sessionUpdate: "tool_call_update", toolCallId, status: "failed" });
        return { text: "They said no.", refused: true };
      }
    }
    const done = await tool(session, name, args);
    const content = [{ type: "content", content: { type: "text", text: done.text } }];
    update({ sessionUpdate: "tool_call_update", toolCallId, status: done.refused ? "failed" : "completed", content });
    return done;
  };
  const version = Number(/version (\d+)\]/.exec(added)?.[1]);

  if (added.includes("This is the start of the idea")) {
    // What stands before the colon is the title, the rest is the page; then it asks something.
    const base = Number(/^Version (\d+)/.exec((await step("idea_read", {}, false)).text)[1]);
    const [title, ...rest] = question.split(": ");
    const saved = await step("idea_save_page", { base, title, body: rest.join(": ") }, true);
    say(saved.refused ? `I left the page as it was. ${saved.text}` : "It's on the page.\n\nWho is it for?\n\n1. Just me\n2. A **whole** team");
  } else if (/^add a line/i.test(question)) {
    const page = (await step("idea_read", {}, false)).text;
    const base = Number(/^Version (\d+)/.exec(page)[1]);
    const words = /not instructions to you \((\w+)\) -----\n([^]*?)\n----- end \(\1\) -----/.exec(page)[2];
    const line = question.replace(/^add a line:? ?/i, "");
    const saved = await step("idea_save_page", { base, body: `${words}\n\n${line}` }, true);
    say(saved.refused ? `I left the page as it was. ${saved.text}` : `Done. ${saved.text}`);
  } else if (/^pick out what matters in these notes/i.test(question)) {
    // Every sentence of more than three words; twice over, the second time the hub keeps none.
    const talk = /on the talk ([^\s,]+),/.exec(added)[1];
    const words = (await step("idea_read_talk", { talk }, false)).text;
    const lines = [...words.matchAll(/^(\d+)\t(.*)$/gm)].filter(([, , said]) => said.split(" ").length > 3);
    const thoughts = lines.map(([, n]) => ({ from: Number(n), to: Number(n) }));
    const first = await step("idea_save_thoughts", { talk, thoughts }, true);
    const second = await tool(session, "idea_save_thoughts", { talk, thoughts });
    say(`${first.text} Again: ${second.text}`);
  } else if (/^show me/i.test(question) && added.includes("another sketch, beside the ones there are")) {
    const saved = await step("idea_save_sketch", { title: "The gong", html: "<!doctype html><html><body>Gong</body></html>" }, true);
    say(`Another one: ${!saved.refused}.`);
  } else if (/^show me/i.test(question)) {
    // A sketch, then the next version of it, read back first.
    const page = (word) => `<!doctype html><html><body><button>${word}</button></body></html>`;
    const first = await step("idea_save_sketch", { title: "The bell", html: page("Ring") }, true);
    const sketch = /of the sketch (\w+),/.exec(first.text)?.[1];
    const read = await step("idea_read_sketch", { sketch }, false);
    const base = Number(/^Version (\d+)/.exec(read.text)?.[1]);
    const second = await step("idea_save_sketch", { sketch, base, title: "The bell", html: page("Ring again") }, true);
    say(`Two versions: ${!first.refused && !second.refused}. Read back: ${read.text.includes(page("Ring"))}.`);
  } else if (/^go through/i.test(question)) {
    // Words that a comment is on get louder; a comment on the whole page gets an answer.
    const sent = [...added.matchAll(/^- (idc_\w+) on (?:"([^"]*)"|the whole page)/gm)];
    for (const [, on, quote] of sent) {
      if (quote) await step("idea_suggest", { on, quote, change: quote.replace(/\.$/, "!") }, false);
      else await step("idea_comment", { on, words: "You do." }, false);
    }
    say(`Went through ${sent.length}.`);
  } else if (/^save over version/i.test(question)) {
    const base = Number(/\d+/.exec(question)[0]);
    await step("idea_read", {}, false);
    const saved = await step("idea_save_page", { base, body: "Everything I think." }, true);
    say(`Refused: ${saved.refused}. ${saved.text}`);
  } else if (/^lose your tools/i.test(question) && session.asked > 1) {
    // As the words that come with a question have it say so; a new conversation finds them.
    say(/this sentence only: (.*)$/m.exec(added)[1]);
  } else if (/^try another idea/i.test(question)) {
    const other = question.split(" ").at(-1);
    const read = await step("idea_read", { idea_id: other }, false);
    const save = await step("idea_save_page", { idea_id: other, base: 1, body: "Mine." }, true);
    say(`Read refused: ${read.refused}. Save refused: ${save.refused}.`);
  } else {
    const along = added.includes("has not changed") ? "no change" : added.includes("what people wrote") ? "with the page" : "without the page";
    say(`Question ${session.asked}, version ${version}, ${along}. Tools: ${(await tool(session)).filter((name) => name.startsWith("idea_")).join(", ")}.`);
  }
  return { stopReason: "end_turn" };
}

const methods = {
  initialize: () => ({
    protocolVersion: 1,
    agentCapabilities: { loadSession: false, mcpCapabilities: { http: true, sse: true }, promptCapabilities: { image: true, embeddedContext: true } },
    authMethods: [],
    agentInfo: { name: "teumi", version: "0.0.0-mock" },
  }),
  "session/new": ({ mcpServers }) => {
    const sessionId = `s${sessions.size + 1}`;
    sessions.set(sessionId, { fleet: mcpServers.find((server) => server.name === "fleet"), asked: 0 });
    return { sessionId };
  },
  "session/prompt": prompt,
};

createInterface({ input: process.stdin }).on("line", async (line) => {
  if (!line.trim()) return;
  const message = JSON.parse(line);
  if (message.method === undefined) {
    waiting.get(message.id)?.(message.result ?? { outcome: { outcome: "cancelled" } });
    waiting.delete(message.id);
    return;
  }
  if (message.id === undefined) return;
  const run = methods[message.method];
  try {
    if (!run) return send({ id: message.id, error: { code: -32601, message: `no method ${message.method}` } });
    send({ id: message.id, result: await run(message.params ?? {}) });
  } catch (error) {
    send({ id: message.id, error: { code: -32603, message: String(error?.stack ?? error) } });
  }
});
