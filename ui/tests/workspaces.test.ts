// Cloud workspaces' pure parts (M7-012a): the New workspace request body and its defaults, the
// sign-in offered first, what a create or start came to, and the terminal's text (escape
// sequences applied and dropped, URLs found, what a typed line sends).
import { expect, test } from "nsh/test";
import { freeName, misplacedCommand, nameFrom } from "../screens/draft";
import { blockedWrite } from "../transcript";
import {
  AGENT_SIGN_INS,
  AGENTS,
  agentSignin,
  agentSignins,
  ApiError,
  CLAUDE_KEY_AGENTS,
  CLAUDE_KEY_BINDING,
  CLAUDE_KEY_NAME,
  claudeKeyLine,
  claudeKeyProblem,
  DEFAULT_AGENT,
  DRAFT_TTL_MS,
  defaultLoginFrom,
  homeName,
  ownWorkspaces,
  reaches,
  reachesClaude,
  reachesOpenAI,
  readDraft,
  SIGNIN_PROGRAM,
  signinHome,
  type Signins,
  signinSources,
  startedNote,
  takesClaudeKey,
  usesClaudeKey,
  type Workspace,
  workspaceBody,
  workspaceFailure,
  writeDraft,
  taskPath,
} from "../hub";
import { workspacePresence } from "../status";
import { blankScreen, deviceCode, exitCode, feed, inputFrames, keyFrame, plainText, screenLinks, segments, shortUrl } from "../terminal";

const form = (extra: Partial<Parameters<typeof workspaceBody>[0]> = {}) => ({
  name: "footer",
  repos: [{ repo: "", branch: "", issue: "" }],
  prompt: "",
  loginFrom: "",
  ...extra,
});

test("a workspace with a name only: Claude Code's and OpenAI's hosts, nothing else", () => {
  expect(workspaceBody(form())).toEqual({ body: { name: "footer", egress: ["@claude-code", "@openai"] } });
});

test("repos bring the GitHub App; the prompt is the task; the sign-in is login_from", () => {
  const built = workspaceBody(
    form({
      name: "  footer ",
      repos: [
        { repo: "acme/site", branch: "main", issue: "#42" },
        { repo: "", branch: "", issue: "" },
        { repo: "https://github.com/acme/api/", branch: "", issue: "" },
      ],
      prompt: "  Fix the footer\n",
      loginFrom: "ws_home",
    }),
  );
  expect(built).toEqual({
    body: {
      name: "footer",
      egress: ["@claude-code", "@openai"],
      repos: [{ repo: "acme/site", branch: "main", issue: 42 }, { repo: "acme/api" }],
      github: "github_app",
      task: { prompt: "Fix the footer" },
      login_from: "ws_home",
    },
  });
});

test("the agent (M4-009a, M7-012c): both presets whatever it is, and the task names it", () => {
  expect(AGENTS.map((a) => a.id)).toEqual(["teumi", "claude-code", "omp", "codex"]);
  // M4-009f: Teumi is the default, as in the hub.
  expect(DEFAULT_AGENT).toBe("teumi");
  expect(agentSignin("claude-code")).toBe("claude");
  expect(agentSignin("codex")).toBe("chatgpt");
  for (const id of ["omp", "teumi"] as const) expect(agentSignins(id)).toEqual(["claude", "chatgpt"]);
  expect(SIGNIN_PROGRAM).toEqual({ claude: "setup-token", chatgpt: "codex-login" });
  const both = ["@claude-code", "@openai"];
  // None named (the sign-in home): no agent in a task.
  expect(workspaceBody(form({ prompt: "go", agent: "" }))).toEqual({ body: { name: "footer", egress: both, task: { prompt: "go" } } });
  expect(workspaceBody(form({ prompt: "go", agent: "teumi" }))).toEqual({ body: { name: "footer", egress: both, task: { prompt: "go", agent: "teumi" } } });
  expect(workspaceBody(form({ agent: "codex" }))).toEqual({ body: { name: "footer", egress: both } });
  expect(workspaceBody(form({ prompt: "go", agent: "claude-code", loginFrom: "ws_home" }))).toEqual({
    body: { name: "footer", egress: both, task: { prompt: "go", agent: "claude-code" }, login_from: "ws_home" },
  });
});

test("the key check is on unless the form turns it off, and then the body says false (M4-014f)", () => {
  const on = workspaceBody(form());
  expect("body" in on && on.body.credential_check).toBe(undefined);
  const off = workspaceBody(form({ noCredentialCheck: true }));
  expect("body" in off && off.body.credential_check).toBe(false);
});

test("the other agents' sign-in programs, and which workspaces can reach them", () => {
  expect(AGENT_SIGN_INS.map((p) => p.program)).toEqual(["codex-login", "codex-status", "omp-login", "teumi-login", "teumi-status"]);
  // None of them is Claude's.
  expect(AGENT_SIGN_INS.every((p) => p.agent !== "claude-code")).toBe(true);
  expect(reachesOpenAI({ workspace_id: "w", name: "w", egress: ["api.openai.com", "auth.openai.com", "chatgpt.com"] })).toBe(true);
  expect(reachesOpenAI({ workspace_id: "w", name: "w", egress: ["api.anthropic.com", "claude.ai"] })).toBe(false);
  expect(reachesOpenAI(null)).toBe(false);
  expect(reachesOpenAI({ workspace_id: "w", name: "w", egress: ["@openai"] })).toBe(true);
});

test("which workspaces can reach Claude's sign-in: all of its hosts, or the preset", () => {
  const w = (egress: string[]): Workspace => ({ workspace_id: "w", name: "w", egress });
  expect(reachesClaude(w(["api.anthropic.com", "claude.ai", "platform.claude.com"]))).toBe(true);
  expect(reachesClaude(w(["@claude-code"]))).toBe(true);
  // Without platform.claude.com, the sign-in's token exchange is refused (the 403 of Dec 23).
  expect(reachesClaude(w(["api.anthropic.com", "claude.ai"]))).toBe(false);
  expect(reachesClaude(w(["api.openai.com", "auth.openai.com", "chatgpt.com"]))).toBe(false);
  expect(reachesClaude(null)).toBe(false);
  expect(reaches("claude", w(["@claude-code"]))).toBe(true);
  expect(reaches("chatgpt", w(["@claude-code"]))).toBe(false);
  expect(reaches("chatgpt", w(["auth.openai.com"]))).toBe(true);
});

test("the sign-in workspace: the last copied from, else home, else the first that holds a sign-in", () => {
  const ws = (id: string, extra: Partial<Workspace> = {}): Workspace => ({ workspace_id: id, name: id, login_from: null, ...extra });
  const none: Record<string, Signins | undefined> = {};
  const held = (claude: boolean, chatgpt: boolean): Signins => ({ claude, chatgpt, checked_at: null });
  // This device's last, if still listed.
  expect(signinHome([ws("a"), ws("b", { name: "home" })], "u", "a", none)).toBe("a");
  // The one the others copy.
  expect(signinHome([ws("a", { login_from: "c" }), ws("c"), ws("b", { name: "home" })], "u", null, none)).toBe("c");
  // Else the one named home.
  expect(signinHome([ws("a"), ws("b", { name: "home" })], "u", "gone", none)).toBe("b");
  // Else the first holding a sign-in, as far as read.
  expect(signinHome([ws("a"), ws("b"), ws("c")], "u", null, { b: held(false, true), c: held(true, false) })).toBe("b");
  expect(signinHome([ws("a"), ws("b")], "u", null, { a: held(false, false) })).toBe("");
  expect(signinHome([], "u", null, none)).toBe("");
  // Another person's are never theirs to use, even named home.
  const theirs = ws("t", { name: "home", owner_user_id: "u_bob" });
  expect(signinHome([theirs, ws("m", { owner_user_id: "u_ann" })], "u_ann", "t", none)).toBe("");
  expect(ownWorkspaces([theirs, ws("m", { owner_user_id: "u_ann" }), ws("old")], "u_ann").map((w) => w.workspace_id)).toEqual(["m", "old"]);
  // The chooser: the home and the others that hold a sign-in.
  const list = [ws("h", { name: "home" }), ws("x"), ws("y")];
  expect(signinSources(list, "u", "h", { x: held(true, false), y: held(false, false) }).map((w) => w.workspace_id)).toEqual(["h", "x"]);
  expect(signinSources(list, "u", "h", {}).length).toBe(1);
});

test("the sign-in workspace's name: home, or the next free home-n", () => {
  const ws = (name: string): Workspace => ({ workspace_id: name, name });
  expect(homeName([])).toBe("home");
  expect(homeName([ws("pricing")])).toBe("home");
  expect(homeName([ws("home")])).toBe("home-2");
  expect(homeName([ws("home"), ws("home-2"), ws("home-4")])).toBe("home-3");
});

test("the form kept for a GitHub trip comes back once, and only while fresh", () => {
  const kept = { name: "footer", repos: [{ repo: "acme/site", branch: "main", issue: "7" }], prompt: "Fix it", loginFrom: "ws_home", agent: "codex" as const };
  const now = 1_800_000_000_000;
  const raw = writeDraft(kept, now);
  expect(readDraft(raw, now + 1000)).toEqual(kept);
  expect(readDraft(raw, now + DRAFT_TTL_MS + 1)).toBe(null);
  expect(readDraft(null, now)).toBe(null);
  expect(readDraft("not json", now)).toBe(null);
  expect(readDraft(JSON.stringify({ v: 2, at: now, form: kept }), now)).toBe(null);
  // Anything odd in it is dropped, not trusted.
  const odd = JSON.stringify({ v: 1, at: now, form: { name: 7, repos: [null, { repo: "a/b", branch: 1 }], prompt: "p", agent: "bash" } });
  expect(readDraft(odd, now)).toEqual({ name: "", repos: [{ repo: "", branch: "", issue: "" }, { repo: "a/b", branch: "", issue: "" }], prompt: "p", loginFrom: "", agent: "" });
});

test("a full copy names the copy it starts from, on a plan or on a key, and is kept for a GitHub trip", () => {
  const both = ["@claude-code", "@openai"];
  expect(workspaceBody(form({ loginFrom: "ws_home", forkFrom: "ws_a" }))).toEqual({ body: { name: "footer", egress: both, login_from: "ws_home", fork_from: "ws_a" } });
  const onKey = workspaceBody(form({ prompt: "go", agent: "teumi", claudeKey: true, loginFrom: "ws_home", forkFrom: "ws_a" }));
  expect("body" in onKey && [onKey.body.login_from, onKey.body.fork_from]).toEqual([undefined, "ws_a"]);
  const kept = { name: "footer", repos: [], prompt: "Fix it", loginFrom: "", agent: "teumi" as const, forkFrom: "ws_a" };
  expect(readDraft(writeDraft(kept, 1_800_000_000_000), 1_800_000_000_001)).toEqual(kept);
});

test("a name of its own: the next free one, whatever the case", () => {
  expect(freeName("footer", [])).toBe("footer");
  expect(freeName("footer", [{ name: "Footer" }])).toBe("footer-2");
  expect(freeName("footer", [{ name: "footer" }, { name: "footer-2" }, { name: "footer-4" }])).toBe("footer-3");
});

test("what to fix first, before any request", () => {
  expect(workspaceBody(form({ name: "  " }))).toEqual({ error: "Give it a name." });
  const bad = workspaceBody(form({ repos: [{ repo: "not a repo", branch: "", issue: "" }] }));
  expect("error" in bad && bad.error).toBe('Write each repo as owner/name ("not a repo").');
  const branchOnly = workspaceBody(form({ repos: [{ repo: "", branch: "main", issue: "" }] }));
  expect("error" in branchOnly).toBe(true);
  const issue = workspaceBody(form({ repos: [{ repo: "acme/site", branch: "", issue: "x1" }] }));
  expect("error" in issue && issue.error).toBe("The issue for acme/site is a number, like 42.");
  expect("error" in workspaceBody(form({ repos: [{ repo: "acme/..", branch: "", issue: "" }] }))).toBe(true);
});

test("the sign-in offered first: this device's last, else the one others copy, else none", () => {
  const ws = (id: string, from: string | null = null): Workspace => ({ workspace_id: id, name: id, login_from: from });
  const list = [ws("ws_b", "ws_home"), ws("ws_home"), ws("ws_other")];
  expect(defaultLoginFrom(list, "ws_other")).toBe("ws_other");
  expect(defaultLoginFrom(list, "ws_gone")).toBe("ws_home");
  expect(defaultLoginFrom(list, null)).toBe("ws_home");
  expect(defaultLoginFrom([ws("ws_b", "ws_gone"), ws("ws_c")], null)).toBe("");
  expect(defaultLoginFrom([], "ws_home")).toBe("");
});

test("what a create or a start came to", () => {
  const workspace: Workspace = { workspace_id: "ws_1", name: "footer" };
  expect(startedNote({ kind: "queued", workspace, position: 1 })).toContain("next in line");
  expect(startedNote({ kind: "queued", workspace, position: 3 })).toContain("number 3 in line");
  expect(startedNote({ kind: "started", workspace })).toBe("Started.");
  expect(startedNote({ kind: "started", workspace, thread_id: "th_1" })).toContain("Its task");
  expect(startedNote({ kind: "started", workspace, launch_error: { error: "x", message: "no runner" } })).toBe("Started, but its task did not launch: no runner.");
});

test("a refusal is shown in the hub's own words", () => {
  const refused = new ApiError(403, { error: "forbidden", message: "only the workspace's owner may start it" });
  expect(workspaceFailure(refused)).toBe("That didn't go through (403): only the workspace's owner may start it.");
  expect(workspaceFailure(new ApiError(500, null))).toBe("That didn't go through (500).");
  expect(workspaceFailure(new Error("offline"))).toBe("Can't reach Laelaps right now. Try again.");
});

test("a workspace says what is known of it: its machine's word, not that it was started once", () => {
  const now = Date.parse("2026-12-29T12:00:00Z");
  const started = { run_state: "running" };
  const machine = (state: string, since = "2026-12-29T11:00:00Z") => ({ presence: { state, since }, capabilities: { harnesses: ["teumi"] } });
  expect(workspacePresence(started, machine("online"), now)).toEqual({ status: "online", label: "Running", online: true });
  expect(workspacePresence(started, machine("asleep"), now)).toMatchObject({ label: "Asleep", online: false });
  // Started days ago and not heard since: `run_state` still says running.
  expect(workspacePresence(started, machine("offline", "2026-12-26T11:00:00Z"), now)).toEqual({ status: "offline", label: "Last seen 3d ago", online: false });
  expect(workspacePresence(started, machine("offline", "2026-12-29T11:59:40Z"), now).label).toBe("Last seen just now");
  // It has never connected: its `since` is only when it was made.
  expect(workspacePresence(started, { presence: { state: "offline", since: "2026-12-29T11:59:40Z" }, capabilities: null }, now).label).toBe("Not connected yet");
  expect(workspacePresence(started, undefined, now)).toMatchObject({ label: "Unknown", online: false });
  // The hub has no machine for it any more.
  expect(workspacePresence(started, null, now)).toMatchObject({ label: "Not connected", online: false });
  expect(workspacePresence({ run_state: "queued" }, undefined, now).label).toBe("Waiting for room");
  expect(workspacePresence({ run_state: "stopped" }, machine("online"), now).label).toBe("Asleep");
  expect(workspacePresence(undefined, undefined, now).label).toBe("Unknown");
});

// ---- the terminal's text ----------------------------------------------------------------------

test("colours and modes are dropped; lines end at a newline", () => {
  expect(plainText("\x1b[?25l\x1b[1mWelcome\x1b[22m to \x1b[38;5;174mClaude Code\x1b[39m\r\n\x1b[2mdim\x1b[0m\r\n")).toBe("Welcome to Claude Code\ndim");
  expect(plainText("ab\tc\r\nx\by")).toBe("ab      c\ny");
});

test("a redraw moves up and erases, as a terminal shows it", () => {
  let screen = feed(blankScreen(), "Opening browser…\r\nwait\r\n");
  screen = feed(screen, "\x1b[2K\x1b[1A\x1b[2K\x1b[1A\x1b[2K\x1b[GSigned in\r\n");
  expect(screen.lines[0]).toBe("Signed in");
  expect(screen.lines.slice(1).every((l) => l === "")).toBe(true);
  expect(screen.row).toBe(1);
  expect(plainText("12345\r\x1b[3Cx\x1b[K")).toBe("123x");
});

test("a sequence cut between two chunks is finished by the next", () => {
  const first = feed(blankScreen(), "Paste code\x1b[3");
  expect(first.rest).toBe("\x1b[3");
  const second = feed(first, "8;5;246m here\x1b[39m: ");
  expect(second.lines[0]).toBe("Paste code here: ");
  expect(second.rest).toBe("");
});

test("URLs are found in the text and in OSC 8 links, newest first", () => {
  const url = "https://claude.ai/oauth/authorize?code=true&client_id=abc&state=xyz";
  const screen = feed(blankScreen(), `Browser didn't open? Use the url below to sign in:\r\n\r\n${url}\r\n\x1b]8;;https://example.com/docs\x07docs\x1b]8;;\x07\r\n`);
  expect(screen.lines.some((l) => l.includes(url))).toBe(true);
  expect(screenLinks(screen)).toEqual(["https://example.com/docs", url]);
  const parts = segments(`Open ${url}. Then paste the code`);
  expect(parts.map((p) => p.url ?? null)).toEqual([null, url, null]);
  expect(parts[1].text).toBe(shortUrl(url));
  expect(shortUrl("https://claude.ai/x")).toBe("claude.ai/x");
  expect(shortUrl(url, 20)).toBe("claude.ai/oauth/aut…");
  expect(segments("no links here")).toEqual([{ text: "no links here" }]);
  expect(segments("javascript:alert(1) ftp://x.example").every((p) => !p.url)).toBe(true);
});

test("a typed line goes as its text, then Return in a frame of its own", () => {
  expect(inputFrames("abc-123#def").map((f) => JSON.parse(f))).toEqual([
    { t: "in", data: "abc-123#def" },
    { t: "in", data: "\r" },
  ]);
  expect(inputFrames("").map((f) => JSON.parse(f))).toEqual([{ t: "in", data: "\r" }]);
  expect(JSON.parse(keyFrame("\x1b[A"))).toEqual({ t: "in", data: "\x1b[A" });
});

test("the server's exit frame, and nothing else, is an exit", () => {
  expect(exitCode('{"t":"exit","code":0}')).toBe(0);
  expect(exitCode('{"t":"exit","code":1}')).toBe(1);
  expect(exitCode('{"t":"in","data":"x"}')).toBe(null);
  expect(exitCode("not json")).toBe(null);
});

// ---- M4-009d: Claude models on a Claude API key -----------------------------------------------

test("oh-my-pi and Teumi on the Claude API key: the key's binding, and no sign-in copied", () => {
  const both = ["@claude-code", "@openai"];
  const binding = { host: "api.anthropic.com", paths: ["/v1/*"], header: "x-api-key", source: "org_credential:anthropic-key" };
  expect(CLAUDE_KEY_NAME).toBe("anthropic-key");
  expect(CLAUDE_KEY_BINDING).toEqual(binding);
  expect(CLAUDE_KEY_AGENTS).toEqual(["omp", "teumi"]);
  for (const agent of ["omp", "teumi"] as const) {
    // The sign-in workspace given is dropped: the plan or the key, never both.
    expect(workspaceBody(form({ prompt: "go", agent, claudeKey: true, loginFrom: "ws_home" }))).toEqual({
      body: { name: "footer", egress: both, task: { prompt: "go", agent }, credentials: { anthropic: binding } },
    });
    expect(workspaceBody(form({ agent, claudeKey: true }))).toEqual({ body: { name: "footer", egress: both, credentials: { anthropic: binding } } });
    // Not chosen: ChatGPT, as before.
    expect(workspaceBody(form({ prompt: "go", agent, claudeKey: false, loginFrom: "ws_home" }))).toEqual({
      body: { name: "footer", egress: both, task: { prompt: "go", agent }, login_from: "ws_home" },
    });
  }
  // Claude Code and Codex never take the key, even when it was chosen for another agent.
  for (const agent of ["claude-code", "codex", ""] as const) {
    expect(takesClaudeKey(agent)).toBe(false);
    expect(usesClaudeKey({ agent, claudeKey: true })).toBe(false);
    expect(workspaceBody(form({ prompt: "go", agent, claudeKey: true, loginFrom: "ws_home" }))).toEqual({
      body: { name: "footer", egress: both, task: agent ? { prompt: "go", agent } : { prompt: "go" }, login_from: "ws_home" },
    });
  }
  // A built body never holds a key, only the name of the saved one.
  const built = JSON.stringify(workspaceBody(form({ agent: "omp", claudeKey: true })));
  expect(built.includes("sk-ant")).toBe(false);
});

test("a typed Claude API key is checked before it is saved; a Claude plan token never is", () => {
  expect(claudeKeyProblem("")).toBe("Paste your Claude API key.");
  expect(claudeKeyProblem("   ")).toBe("Paste your Claude API key.");
  expect(claudeKeyProblem("sk-ant-api03-abc def-0123456789")).toBe("The key has a space or line break in it.");
  expect(claudeKeyProblem("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz")).toBe(
    "That is a Claude plan sign-in token, not an API key. Make an API key in the Claude Console.",
  );
  expect(claudeKeyProblem("sk-proj-abcdefghijklmnopqrstuvwxyz")).toBe("A Claude API key starts with sk-ant-.");
  expect(claudeKeyProblem("sk-ant-api03")).toBe("That is too short for a Claude API key.");
  expect(claudeKeyProblem("  sk-ant-api03-abcdefghijklmnopqrstuvwxyz\n")).toBe("");
});

test("what New workspace says of the saved Claude API key: its last four characters at most", () => {
  expect(claudeKeyLine("idle")).toBe("Checking your saved Claude API key…");
  expect(claudeKeyLine("checking")).toBe("Checking your saved Claude API key…");
  expect(claudeKeyLine("unknown")).toBe("Couldn't check your saved Claude API key; it is checked when you start.");
  expect(claudeKeyLine({ saved: null })).toBe("No Claude API key saved yet. Paste one below; it is saved once and never shown again.");
  expect(claudeKeyLine({ saved: { name: "anthropic-key", kind: "agent_api_key", hint: "WXYZ" } })).toBe("Your Claude API key is saved (ends in WXYZ).");
  expect(claudeKeyLine({ saved: { name: "anthropic-key", kind: "agent_api_key", hint: "" } })).toBe("Your Claude API key is saved.");
});

test("a form on the Claude API key is kept across a GitHub trip; anything else is not a yes", () => {
  const now = 1_800_000_000_000;
  const kept = { name: "footer", repos: [], prompt: "Fix it", loginFrom: "", agent: "teumi" as const, claudeKey: true };
  expect(readDraft(writeDraft(kept, now), now + 1000)).toEqual(kept);
  const odd = JSON.stringify({ v: 1, at: now, form: { name: "x", agent: "omp", claudeKey: "yes" } });
  expect(readDraft(odd, now)?.claudeKey).toBe(undefined);
  // The files uploaded for it come back too (M7-019); anything that is not a file part does not.
  const file = { type: "file" as const, name: "photo.png", mime_type: "image/png", size: 8, url: "https://hub.test/a" };
  expect(readDraft(writeDraft({ ...kept, files: [file] }, now), now)?.files).toEqual([file]);
  expect(readDraft(JSON.stringify({ v: 1, at: now, form: { prompt: "p", files: [{ type: "text", text: "x" }, 3, null] } }), now)?.files).toBe(undefined);
});

test("a task's name comes from its words, short enough for the hub", () => {
  expect(nameFrom("Fix the rate limit reset test. The window slides.")).toBe("fix-the-rate-limit-reset-test");
  expect(nameFrom("Why don't totals round?")).toBe("why-dont-totals-round");
  expect(nameFrom("Add a page that lists every invoice with its status")).toBe("add-a-page-that-lists-every");
  expect(nameFrom("???")).toBe("task");
});

test("the one-time code a device sign-in prints is found, and nothing else is taken for one", () => {
  const screen = feed(blankScreen(), "Open https://auth.openai.com/codex/device\r\nand enter\r\n   \x1b[94mABCD-12345\x1b[0m\r\n");
  expect(deviceCode(screen)).toBe("ABCD-12345");
  expect(deviceCode(feed(blankScreen(), "gpt-5 is ready"))).toBe("");
});

// M7-012e: a slash command after other words, and a write the agent's own rules refused.
test("a slash command counts only after other words, and a path is not one", () => {
  expect(misplacedCommand("Just do a simple /init")).toBe("init");
  expect(misplacedCommand("run /learn.")).toBe("learn");
  expect(misplacedCommand("/init")).toBe("");
  expect(misplacedCommand("  /init please")).toBe("");
  expect(misplacedCommand("look in /etc/hosts")).toBe("");
  expect(misplacedCommand("fix src/app.ts and https://x.dev/a")).toBe("");
  expect(misplacedCommand("")).toBe("");
});

test("a write-protected refusal becomes one line; other results none", () => {
  expect(blockedWrite("`AGENTS.md` is write-protected (it steers the agent). Only a run ...")).toBe(
    "The agent's own rules blocked writing AGENTS.md. Only a task that starts with /init may write AGENTS.md or CLAUDE.md.",
  );
  expect(blockedWrite("wrote 12 bytes to README.md")).toBe("");
});

// M4-016a: a one-repo task starts in its repo.
test("a task starts in the repo when there is one, else in /workspace", () => {
  expect(taskPath({ repos: [{ repo: "acme/api", dir: "api" }] })).toBe("/workspace/api");
  expect(taskPath({ repos: [{ repo: "acme/api", dir: "api" }, { repo: "acme/web", dir: "web" }] })).toBe("/workspace");
  expect(taskPath({ repos: [] })).toBe("/workspace");
  expect(taskPath({})).toBe("/workspace");
  expect(taskPath({ repos: [{ repo: "acme/api", dir: "../etc" }] })).toBe("/workspace");
});
