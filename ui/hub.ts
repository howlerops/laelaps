// The hub client (docs/specs/client-api.md): one request wrapper, the session in storage, and the
// shapes the screens read. A 401 on an authenticated call ends the session (the app shows
// sign-in again). Every POST that changes something carries an Idempotency-Key (§3).

import { platform, signal, Storage, UrlScheme } from "nsh";
import type { FilePart } from "./attachments";
import { dropSecret, keepSecret, readSecret } from "./vault";

export type Session = {
  token: string;
  expires_at?: string;
  user?: { id: string; display_name?: string };
  org?: { id: string; name?: string };
  role?: string;
};

export type Presence = { state: string; since?: string };
export type Machine = {
  machine_id: string;
  name: string;
  kind?: string;
  presence?: Presence;
  /** `features`: what its runner can do that a screen has to know (`picks`, `steers`). */
  capabilities?: { harnesses?: string[]; features?: string[] } | null;
  /** A person's own computer: whether it is yours (only you run tasks on it), and whose it is. */
  mine?: boolean;
  person?: string | null;
};
export type InterruptOption = { option_id: string; name: string; kind?: string };
export type PendingInterrupt = {
  interrupt_id: string;
  title?: string;
  kind: string;
  options: InterruptOption[];
};
export type ThreadRow = {
  thread_id: string;
  title?: string | null;
  machine_id: string;
  agent?: string;
  status: string;
  updated_at?: string;
  workspace?: string | null;
  pending_interrupts?: PendingInterrupt[];
  /** The person's own idea it is the conversation about, and whether the idea's page shows this one. */
  idea?: { id: string; title: string; now: boolean };
  /** Whose task it is, when it is somebody else's: they alone write to it and answer it (`store.ts`). */
  person?: string;
};

const SESSION_KEY = "sm.session";
const HUB_KEY = "sm.hub";
/** Where the Mac and phone apps go until somebody types another address. */
const OUR_HUB = "https://laelaps.howlerops.com";
const ours = () => (["macos", "ios", "android"].includes(platform.os) && platform.idiom !== "terminal" ? OUR_HUB : null);

export class ApiError extends Error {
  status: number;
  body: Record<string, unknown>;
  code: string;
  constructor(status: number, body: unknown) {
    const parsed = body && typeof body === "object" ? (body as Record<string, unknown>) : {};
    super(typeof parsed.message === "string" ? parsed.message : `HTTP ${status}`);
    this.status = status;
    this.body = parsed;
    this.code = typeof parsed.error === "string" ? parsed.error : "error";
  }
}

/** The hub's base URL (`https://hub.example.com`), without a trailing slash. */
export const hub = signal<string | null>(null);
/** The session, or null when signed out. */
export const session = signal<Session | null>(null);
/** Shown on the sign-in screen once, after the session ended. */
export const notice = signal("");

export function normalizeHub(raw: string): string | null {
  const text = raw.trim().replace(/\/+$/, "");
  if (!/^https?:\/\/[^/\s]+$/.test(text)) return null;
  return text;
}

/** On the web, the origin of the page's address (`https://hub.example.com`), where a hub serves the
 * app at `/` (M7-009b7). Null for any other kind of address. */
export function pageOrigin(address: string | null): string | null {
  const match = /^(https?:\/\/[^/?#\s]+)(?:[/?#]|$)/.exec(address ?? "");
  return match ? normalizeHub(match[1]) : null;
}

/** Whether `origin` is a hub: its `/healthz` answers `{"name":"hub"}`. A dev server, or any other
 * page, is not, and the app asks for the hub's address there. */
export async function isHub(origin: string): Promise<boolean> {
  try {
    const reply = await fetch(`${origin}/healthz`, { headers: { accept: "application/json" } });
    if (!reply.ok) return false;
    const body = (await reply.json()) as { name?: unknown } | null;
    return body?.name === "hub";
  } catch {
    return false;
  }
}

/** Reads the hub and the session: the environment's hub wins, then (on the web) the hub that served
 * the page, then the stored one, then (in an app of its own) ours. */
export async function load(): Promise<void> {
  let fromEnv: string | null = null;
  try {
    fromEnv = normalizeHub(process.env.SM_HUB ?? "");
  } catch {
    // no process environment on this platform (the web)
  }
  const origin = !fromEnv && platform.os === "web" ? pageOrigin(UrlScheme.url()) : null;
  const fromPage = origin && (await isHub(origin)) ? origin : null;
  const stored = normalizeHub((await Storage.getItem(HUB_KEY)) ?? "");
  hub.set(fromEnv ?? fromPage ?? stored ?? ours());
  try {
    const raw = JSON.parse((await readSecret(SESSION_KEY)) ?? "null");
    session.set(raw && typeof raw.token === "string" ? (raw as Session) : null);
  } catch {
    session.set(null);
  }
}

export async function setHub(base: string): Promise<void> {
  hub.set(base);
  await Storage.setItem(HUB_KEY, base);
}

export async function saveSession(value: Session): Promise<void> {
  session.set(value);
  await keepSecret(SESSION_KEY, JSON.stringify(value));
}

export async function clearSession(message = ""): Promise<void> {
  notice.set(message);
  session.set(null);
  await dropSecret(SESSION_KEY);
}

let counter = 0;
/** A fresh id with a prefix (`tk_…`, an Idempotency-Key). */
export function newId(prefix: string): string {
  counter += 1;
  const random = Math.floor(Math.random() * 2 ** 32).toString(36);
  return `${prefix}_${Date.now().toString(36)}${random}${counter.toString(36)}`;
}

/** `file` sends its bytes as they are, in place of `body`. `signal` gives up on the call. `key`: true sends a fresh Idempotency-Key; a string sends that one (the outbox retries with it). `ifMatch`: only over this version (an etag). */
type Options = { body?: unknown; file?: { type: string; data: Blob }; token?: string; auth?: boolean; key?: boolean | string; ifMatch?: string; signal?: AbortSignal };

/** One call. Resolves to the JSON body (null when empty); rejects with ApiError. */
export async function request<T = unknown>(method: string, path: string, options: Options = {}): Promise<T> {
  const base = hub();
  if (!base) throw new ApiError(0, { error: "no_hub", message: "No hub is set." });
  const auth = options.auth ?? true;
  const headers: Record<string, string> = {};
  if (options.body !== undefined) headers["content-type"] = "application/json";
  if (options.file) headers["content-type"] = options.file.type;
  if (options.ifMatch) headers["if-match"] = `"${options.ifMatch}"`;
  if (options.key) headers["idempotency-key"] = typeof options.key === "string" ? options.key : newId("idk");
  const bearer = options.token ?? (auth ? session()?.token : undefined);
  if (bearer) headers.authorization = `Bearer ${bearer}`;
  const response = await fetch(`${base}${path}`, {
    method,
    headers,
    body: options.file ? options.file.data : options.body === undefined ? undefined : JSON.stringify(options.body),
    signal: options.signal,
  });
  const text = await response.text();
  let parsed: unknown = null;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = null;
  }
  if (!response.ok) {
    if (response.status === 401 && auth && !options.token) {
      await clearSession("Your session ended. Sign in again.");
    }
    throw new ApiError(response.status, parsed);
  }
  return parsed as T;
}

/** The WebSocket URL of a hub path (`ws://` for `http://`, `wss://` for `https://`). */
export function socketUrl(path: string): string {
  return `${(hub() ?? "").replace(/^http/, "ws")}${path}`;
}

/** Revokes a session on the hub; best effort. */
export async function revoke(token: string): Promise<void> {
  try {
    await request("DELETE", "/v1/auth/sessions/current", { token });
  } catch {
    // Already gone, or the hub is unreachable.
  }
}

export async function signOut(): Promise<void> {
  const current = session();
  await clearSession();
  if (current) await revoke(current.token);
}

/** "Web Owner" for whoever answered an interrupt. */
export function actorName(actor: unknown): string {
  if (actor && typeof actor === "object") {
    const a = actor as Record<string, unknown>;
    for (const key of ["name", "id", "kind"]) if (typeof a[key] === "string") return a[key] as string;
  }
  return "someone else";
}

/** What an answer's failure means to the person (client-api.md §5.4). */
export function answerError(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.status === 409) return `Already answered by ${actorName(error.body.resolved_by)}.`;
    if (error.status === 410) return "This request expired.";
    if (error.status === 404) return "This request no longer exists.";
    return `Could not send (${error.status}). Try again.`;
  }
  return "No connection. Try again.";
}

/** Answers one approval with an option. Resolves to the note to show under it. */
export async function answer(threadId: string, interruptId: string, option: InterruptOption): Promise<string> {
  try {
    await request(
      "POST",
      `/v1/threads/${encodeURIComponent(threadId)}/interrupts/${encodeURIComponent(interruptId)}`,
      { body: { outcome: { type: "selected", option_id: option.option_id } }, key: true },
    );
    return `Sent: ${option.name}`;
  } catch (error) {
    return answerError(error);
  }
}

// ---- cloud workspaces (client-api.md §5.18, M7-012a) ------------------------------------------

/** A repo a workspace is made from; read back with its clone `dir` and `work_branch`. */
export type WorkspaceRepo = { repo: string; branch?: string | null; issue?: number | null; dir?: string; work_branch?: string };
export type Workspace = {
  workspace_id: string;
  name: string;
  status?: string;
  instance?: string;
  egress?: string[];
  /** The hosts every cloud task may download from, whatever `egress` says. */
  egress_downloads?: string[];
  /** `queued`, `running` or `stopped`. `running` while it sleeps, too: its machine's presence says
   * whether it runs now (`workspacePresence`). */
  run_state?: string;
  image_tag?: string | null;
  created_at?: string;
  repos?: WorkspaceRepo[];
  /** Its sandbox machine: the runner's, and the host of its threads. */
  machine_id?: string | null;
  /** The thread of the task it was launched with, or null. */
  launch_thread_id?: string | null;
  /** The workspace whose Claude sign-in it copies at each start, or null. */
  login_from?: string | null;
  /** The workspace whose files and installed tools it starts with (a full copy, M4-013a), or null. */
  fork_from?: string | null;
  /** Who made it: the only person who may open its terminal or read its sign-ins (M7-012c). */
  owner_user_id?: string | null;
  /** It runs Claude models on a Claude API key bound on api.anthropic.com, never on the Claude
   * plan's sign-in (M4-009d). */
  claude_api_key?: boolean;
  /** Its Teumi tasks run on Teumi's built-in test model, not a real one (M7-017). */
  test_model?: boolean;
  /** Its commits and pushes are checked for keys and sign-ins (M4-014f): on unless its creator
   * turned it off. */
  credential_check?: boolean;
};
/** Which sign-ins a workspace holds (`GET /v1/workspaces/{id}/signins`, M7-012c): `claude`, the
 * saved Claude sign-in tasks and copies use; `chatgpt`, its own ChatGPT sign-in (Codex's). */
export type Signins = { claude: boolean; chatgpt: boolean; checked_at: number | null };
/** The two sign-ins the New task page makes: Claude's (Claude Code) and ChatGPT's (Codex,
 * oh-my-pi and Teumi). */
export type SigninKind = "claude" | "chatgpt";
/** One pull request a task opened (`GET /v1/threads/{id}/links`, §5.2d). */
export type ThreadLink = { kind: string; url: string; repo?: string; number?: number; task_id?: string; created_at?: string };

/** The body of `POST /v1/workspaces` that the New task screen sends. */
export type WorkspaceBody = {
  name: string;
  egress: string[];
  repos?: { repo: string; branch?: string; issue?: number }[];
  github?: "github_app";
  /** `files`: the parts `POST /v1/attachments` answered (M7-019). */
  task?: { prompt: string; agent?: AgentId; files?: FilePart[]; /** The model it starts with (APP-007). */ model?: string };
  login_from?: string;
  /** Another workspace of the caller's: this one starts with its files and kept tools (M4-013a). */
  fork_from?: string;
  /** Credential bindings for the outbound handler (M4-004): here only the Claude API key's. */
  credentials?: Record<string, CredentialBinding>;
  /** M4-014f: `false` turns the credential check off for this workspace; left out, it is on. */
  credential_check?: false;
  /** The brief of an idea that its task builds (APP-001). */
  build?: BuildOf;
};
/** A brief: which idea's, and its number there. */
export type BuildOf = { idea: string; number: number; /** What the app is called; only the screens use it. */ title?: string; /** The Claude model it was asked to be built with. */ model?: string };
/** A credential binding (`PUT /v1/workspaces/{id}/credentials/{binding}`'s body): the host and
 * paths the outbound handler sets `header` on, from `source`. Never a value. */
export type CredentialBinding = { host: string; paths: string[]; header: string; source: string };
/** What the New task screen holds: one entry per repo row, the prompt, the sign-in and the
 * agent. */
export type WorkspaceForm = {
  name: string;
  repos: { repo: string; branch: string; issue: string }[];
  prompt: string;
  /** A workspace id, or "" for none. */
  loginFrom: string;
  /** The agent the task runs, named in the task; "" or none leaves it to the hub. */
  agent?: AgentId | "";
  /** oh-my-pi or Teumi run Claude models on the saved Claude API key (M4-009d), not on ChatGPT:
   * the workspace gets the key's binding and no sign-in copy (`login_from`). */
  claudeKey?: boolean;
  /** M4-014f: don't check this workspace's commits and pushes for keys and sign-ins. */
  noCredentialCheck?: boolean;
  /** The files that go with the words, uploaded already. */
  files?: FilePart[];
  /** The workspace this task starts as a full copy of (`fork_from`), or none. */
  forkFrom?: string;
  /** The brief it builds (APP-002), or none. */
  build?: BuildOf;
};

/** How long a New task form kept for a GitHub connect (a full-page trip) is restored. */
export const DRAFT_TTL_MS = 30 * 60 * 1000;
/** The New task form as kept in storage while the page goes to GitHub and back (M7-012c). */
export function writeDraft(form: WorkspaceForm, at: number): string {
  return JSON.stringify({ v: 1, at, form });
}
/** A kept form, or null when there is none, it is not one, or it is older than DRAFT_TTL_MS. */
export function readDraft(raw: string | null, now: number): WorkspaceForm | null {
  try {
    const kept = JSON.parse(raw ?? "null") as { v?: unknown; at?: unknown; form?: Record<string, unknown> } | null;
    if (!kept || kept.v !== 1 || typeof kept.at !== "number" || now - kept.at > DRAFT_TTL_MS || kept.at - now > 60_000) return null;
    const f = kept.form && typeof kept.form === "object" ? kept.form : {};
    const text = (v: unknown, max: number) => (typeof v === "string" ? v.slice(0, max) : "");
    const rows = Array.isArray(f.repos) ? (f.repos as unknown[]).slice(0, 10) : [];
    const repos = rows.map((r) => {
      const row = r && typeof r === "object" ? (r as Record<string, unknown>) : {};
      return { repo: text(row.repo, 200), branch: text(row.branch, 200), issue: text(row.issue, 20) };
    });
    const agent = AGENTS.find((a) => a.id === f.agent)?.id ?? "";
    const of = f.build && typeof f.build === "object" ? (f.build as Partial<BuildOf>) : {};
    const build = typeof of.idea === "string" && typeof of.number === "number" ? { idea: of.idea.slice(0, 100), number: of.number, ...(of.title ? { title: text(of.title, 200) } : {}), ...(of.model ? { model: text(of.model, 128) } : {}) } : null;
    const files = (Array.isArray(f.files) ? (f.files as Partial<FilePart>[]) : []).slice(0, 10).filter((p): p is FilePart => p?.type === "file" && typeof p.name === "string" && typeof p.url === "string");
    return { name: text(f.name, 200), repos, prompt: text(f.prompt, 40_000), loginFrom: text(f.loginFrom, 100), agent, ...(f.claudeKey === true ? { claudeKey: true } : {}), ...(files.length > 0 ? { files } : {}), ...(text(f.forkFrom, 100) ? { forkFrom: text(f.forkFrom, 100) } : {}), ...(build ? { build } : {}) };
  } catch {
    return null;
  }
}

/** Claude Code's hosts (the hub's `@claude-code` egress preset), for its sign-in and its work. */
export const CLAUDE_CODE_EGRESS = "@claude-code";
/** OpenAI's hosts (the hub's `@openai` preset, M4-009a): the ChatGPT sign-in and work of Codex,
 * oh-my-pi and Teumi. */
export const OPENAI_EGRESS = "@openai";

/** The agents a workspace's task can run (M4-009a): the runner's harness ids. */
export type AgentId = "claude-code" | "omp" | "codex" | "teumi";
export const AGENTS: { id: AgentId; label: string }[] = [
  { id: "teumi", label: "Teumi" },
  { id: "claude-code", label: "Claude Code" },
  { id: "omp", label: "oh-my-pi" },
  { id: "codex", label: "Codex" },
];
/** The agent New task shows picked, and sends, until another is picked (M4-009f): Teumi, on the
 * Claude plan's sign-in, the ChatGPT one or a Claude API key, as the hub's default. After that, the
 * one the last task ran. */
export const DEFAULT_AGENT: AgentId = "teumi";
/** The sign-ins an agent can run on (M4-009e): Claude Code on the Claude plan, Codex on ChatGPT,
 * oh-my-pi and Teumi on either. The Claude plan is used through each agent's own subscription path. */
export const agentSignins = (agent: AgentId): SigninKind[] =>
  agent === "claude-code" ? ["claude"] : agent === "codex" ? ["chatgpt"] : ["claude", "chatgpt"];
/** The sign-in named first for an agent, kept for callers that want one kind. */
export const agentSignin = (agent: AgentId): SigninKind => agentSignins(agent)[0]!;
export const agentLabel = (id: string | null | undefined) => AGENTS.find((a) => a.id === id)?.label ?? id ?? "";

/** The agents that can run Claude models on a Claude API key (M4-009d): oh-my-pi and Teumi. Claude
 * Code runs on the Claude plan's sign-in, and the plan's sign-in is Claude Code's only. */
export const CLAUDE_KEY_AGENTS: AgentId[] = ["omp", "teumi"];
export const takesClaudeKey = (agent: AgentId | "" | undefined) => !!agent && CLAUDE_KEY_AGENTS.includes(agent);
/** The org credential the Claude API key is saved as (`PUT /v1/secrets/{name}`, kind
 * `agent_api_key`): its value is never shown again, only its last four characters. */
export const CLAUDE_KEY_NAME = "anthropic-key";
/** A key is its person's alone, and names are the whole org's: where somebody else's has the plain
 * name, yours has one of its own. */
const ownKeyName = () => `${CLAUDE_KEY_NAME}-${(session()?.user?.id ?? "").toLowerCase().replace(/[^a-z0-9]/g, "").slice(-16)}`;
/** The name yours is saved under, as last read. */
const keyName = signal(CLAUDE_KEY_NAME);
/** The binding a workspace on the Claude API key gets: the key as `x-api-key` on Anthropic's API,
 * set by the outbound handler on requests from inside the sandbox. */
export const claudeKeyBinding = (): CredentialBinding => ({
  host: "api.anthropic.com",
  paths: ["/v1/*"],
  header: "x-api-key",
  source: `org_credential:${keyName()}`,
});
/** Whether a form runs Claude models on the Claude API key: chosen, with oh-my-pi or Teumi. */
export const usesClaudeKey = (form: Pick<WorkspaceForm, "agent" | "claudeKey">) => !!form.claudeKey && takesClaudeKey(form.agent);

/** An org credential as `GET /v1/secrets` lists it (§5.12): never its value. */
export type SecretRow = { name: string; kind: string; version?: number; hint?: string; updated_at_ms?: number; /** You added it, so you may use it. */ mine?: boolean };

/** What is wrong with a typed Claude API key, or "" when it looks like one. A Claude plan token
 * (`sk-ant-oat…`, from `claude setup-token`) is refused: a plan token is not an API key. */
export function claudeKeyProblem(value: string): string {
  const key = value.trim();
  if (!key) return "Paste your Claude API key.";
  if (/\s/.test(key)) return "The key has a space or line break in it.";
  if (key.includes("sk-ant-oat")) return "That is a Claude plan sign-in token, not an API key. Make an API key in the Claude Console.";
  if (!key.startsWith("sk-ant-")) return "A Claude API key starts with sk-ant-.";
  if (key.length < 20) return "That is too short for a Claude API key.";
  return "";
}

/** The saved Claude API key as read (M4-009d): not yet asked, being read, unreadable, or the
 * answer (null: none saved). */
export type KeyRead = "idle" | "checking" | "unknown" | { saved: SecretRow | null };
/** What New task says of the saved Claude API key. */
export function claudeKeyLine(read: KeyRead): string {
  if (read === "idle" || read === "checking") return "Checking your saved Claude API key…";
  if (read === "unknown") return "Couldn't check your saved Claude API key; it is checked when you start.";
  if (!read.saved) return "No Claude API key saved yet. Paste one below; it is saved once and never shown again.";
  return read.saved.hint ? `Your Claude API key is saved (ends in ${read.saved.hint}).` : "Your Claude API key is saved.";
}

/** Your saved Claude API key (`GET /v1/secrets`, admin), or null when there is none. */
export async function getClaudeKey(): Promise<SecretRow | null> {
  const answer = await request<{ secrets?: SecretRow[] }>("GET", "/v1/secrets");
  const keys = (answer?.secrets ?? []).filter((s) => s.kind === "agent_api_key" && (s.name === CLAUDE_KEY_NAME || s.name === ownKeyName()));
  const mine = keys.find((s) => s.mine !== false) ?? null;
  keyName.set(mine?.name ?? (keys.some((s) => s.name === CLAUDE_KEY_NAME) ? ownKeyName() : CLAUDE_KEY_NAME));
  return mine;
}

/** Saves (or replaces) your Claude API key: `PUT /v1/secrets/{name}` `{kind, value}`, sealed
 * by the hub and never returned. Resolves to the saved row (its last four characters). */
export async function saveClaudeKey(value: string): Promise<SecretRow> {
  const answer = await request<{ secret: SecretRow }>("PUT", `/v1/secrets/${keyName()}`, {
    body: { kind: "agent_api_key", value: value.trim() },
    key: true,
  });
  return answer.secret;
}
const REPO = /^[A-Za-z0-9-]{1,39}\/[A-Za-z0-9._-]{1,100}$/;

/** The request body for a form, or what to fix first. Empty repo rows are left out; the hub
 * checks everything again (`400` with its reason). */
export function workspaceBody(form: WorkspaceForm): { body: WorkspaceBody } | { error: string } {
  const name = form.name.trim();
  if (!name) return { error: "Give it a name." };
  const repos: NonNullable<WorkspaceBody["repos"]> = [];
  for (const row of form.repos) {
    const repo = row.repo.trim().replace(/^https:\/\/github\.com\//, "").replace(/\/+$/, "");
    const branch = row.branch.trim();
    const issue = row.issue.trim().replace(/^#/, "");
    if (!repo && !branch && !issue) continue;
    if (!REPO.test(repo) || repo.endsWith("/.") || repo.endsWith("/..")) return { error: `Write each repo as owner/name ("${repo || "…"}").` };
    if (issue && !/^[1-9][0-9]{0,9}$/.test(issue)) return { error: `The issue for ${repo} is a number, like 42.` };
    repos.push({ repo, ...(branch ? { branch } : {}), ...(issue ? { issue: Number(issue) } : {}) });
  }
  const agent = form.agent || "";
  // Every workspace made here reaches both Claude Code's and OpenAI's hosts (M7-012c), so either
  // sign-in works in it and any agent can run there; the agent picks only what runs the task.
  const body: WorkspaceBody = { name, egress: [CLAUDE_CODE_EGRESS, OPENAI_EGRESS] };
  if (repos.length > 0) {
    body.repos = repos;
    body.github = "github_app";
  }
  const prompt = form.prompt.trim();
  if (prompt) body.task = agent ? { prompt, agent } : { prompt };
  // M4-009d: the Claude plan's sign-in or a Claude API key, never both. On the key the workspace
  // copies and borrows no sign-in.
  if (usesClaudeKey(form)) body.credentials = { anthropic: claudeKeyBinding() };
  else if (form.loginFrom) body.login_from = form.loginFrom;
  if (form.noCredentialCheck) body.credential_check = false;
  if (form.forkFrom) body.fork_from = form.forkFrom;
  if (form.build) {
    body.build = { idea: form.build.idea, number: form.build.number };
    if (body.task && form.build.model) body.task.model = form.build.model;
  }
  return { body };
}

/** The sign-in the New task screen offers first: the one this device used last, else the one
 * the org's other workspaces copy, else none (""). Only ids still listed count. */
export function defaultLoginFrom(list: Workspace[], last: string | null): string {
  const listed = (id: string | null | undefined) => !!id && list.some((w) => w.workspace_id === id);
  if (last && listed(last)) return last;
  const copied = list.find((w) => listed(w.login_from));
  return copied?.login_from ?? "";
}

/** What a create or a start came to: running (with the launch thread and any launch error), or
 * waiting in the account's queue at `position` (1 is next). */
export type Started =
  | { kind: "started"; workspace: Workspace; thread_id?: string; launch_error?: { error?: string; message?: string } }
  | { kind: "queued"; workspace: Workspace | null; position: number };

type StartAnswer = { workspace: Workspace; thread_id?: string; launch_error?: { error?: string; message?: string } | null };

function started(answer: StartAnswer): Started {
  return { kind: "started", workspace: answer.workspace, thread_id: answer.thread_id, launch_error: answer.launch_error ?? undefined };
}

function queued(error: unknown): Started | null {
  if (!(error instanceof ApiError) || error.status !== 429 || error.code !== "queued") return null;
  const position = typeof error.body.position === "number" ? error.body.position : 0;
  const workspace = error.body.workspace && typeof error.body.workspace === "object" ? (error.body.workspace as Workspace) : null;
  return { kind: "queued", workspace, position };
}

/** What a create or a start came to, in words for the workspace's page. */
export function startedNote(result: Started): string {
  if (result.kind === "queued") {
    const place = result.position === 1 ? "next in line" : result.position > 1 ? `number ${result.position} in line` : "in line";
    return `Waiting for room under the account's limits: ${place}. Press Start to ask again later.`;
  }
  if (result.launch_error) {
    const why = result.launch_error.message ?? result.launch_error.error ?? "unknown error";
    return `Started, but its task did not launch: ${why}.`;
  }
  return result.thread_id ? "Started. Its task begins once the sandbox is up." : "Started.";
}

export async function listWorkspaces(): Promise<Workspace[]> {
  const answer = await request<{ workspaces?: Workspace[] }>("GET", "/v1/workspaces");
  return answer?.workspaces ?? [];
}

export async function getWorkspace(id: string): Promise<Workspace> {
  return request<Workspace>("GET", `/v1/workspaces/${encodeURIComponent(id)}`);
}

/** `POST /v1/workspaces`; a 429 is the queue, not a failure. Rejects with ApiError otherwise. */
export async function createWorkspace(body: WorkspaceBody): Promise<Started> {
  try {
    return started(await request<StartAnswer>("POST", "/v1/workspaces", { body, key: true }));
  } catch (error) {
    const wait = queued(error);
    if (wait) return wait;
    throw error;
  }
}

/** `POST /v1/workspaces/{id}/start`: a queued or stopped workspace asks for room again. */
export async function startWorkspace(id: string): Promise<Started> {
  try {
    return started(await request<StartAnswer>("POST", `/v1/workspaces/${encodeURIComponent(id)}/start`, { body: {}, key: true }));
  } catch (error) {
    const wait = queued(error);
    if (wait) return wait;
    throw error;
  }
}

/** `POST /v1/workspaces/{id}/runner/wake`: a workspace that went to sleep when idle is up again when it
 * answers. One that is up already is no error. */
export async function wakeWorkspace(id: string): Promise<void> {
  try {
    await request("POST", `/v1/workspaces/${encodeURIComponent(id)}/runner/wake`, { body: {}, key: true });
  } catch (error) {
    if (!(error instanceof ApiError && error.status === 409)) throw error;
  }
}

/** `POST /v1/workspaces/early` (M7-020): starts the copy of a task that is still typed, or keeps the one
 * that waits. The create of the same body but for its name and task then gets it. */
export async function askEarly(body: Omit<WorkspaceBody, "name">): Promise<void> {
  await request("POST", "/v1/workspaces/early", { body });
}
/** `DELETE /v1/workspaces/early`: the words are gone, and so is what waited for them. */
export async function dropEarly(): Promise<void> {
  await request("DELETE", "/v1/workspaces/early");
}
/** `POST /v1/workspaces/{id}/early-wake`: wakes a sleeping copy for a message that is still typed. It
 * answers at once. */
export async function wakeEarly(id: string): Promise<void> {
  await request("POST", `/v1/workspaces/${encodeURIComponent(id)}/early-wake`, { body: {} });
}

/** `DELETE /v1/workspaces/{id}`: stops the sandbox and archives the workspace. */
export async function archiveWorkspace(id: string): Promise<void> {
  await request("DELETE", `/v1/workspaces/${encodeURIComponent(id)}`, { key: true });
}

/** The pull requests the workspace's launch task opened. */
export async function threadLinks(threadId: string): Promise<ThreadLink[]> {
  const answer = await request<{ links?: ThreadLink[] }>("GET", `/v1/threads/${encodeURIComponent(threadId)}/links`);
  return answer?.links ?? [];
}

/** The terminal programs the app offers (the Workspace DO runs a few more): Claude Code's, and
 * the other agents' ChatGPT sign-ins (M4-009a). */
export type TerminalProgram =
  | "login"
  | "setup-token"
  | "status"
  | "codex-login"
  | "codex-status"
  | "omp-login"
  | "teumi-login"
  | "teumi-status";

/** The terminal program each sign-in on New task runs (M7-012c): Claude's `setup-token` (one
 * sign-in round makes the one-year sign-in that tasks and copies use) and Codex's ChatGPT sign-in
 * (the one copies borrow, for Codex, oh-my-pi and Teumi). */
export const SIGNIN_PROGRAM: Record<SigninKind, TerminalProgram> = { claude: "setup-token", chatgpt: "codex-login" };

/** The sign-in programs of the agents other than Claude Code, as the Workspace page lists them. */
export const AGENT_SIGN_INS: { agent: AgentId; program: TerminalProgram; title: string; detail: string }[] = [
  { agent: "codex", program: "codex-login", title: "Sign in to Codex", detail: "Codex's own sign-in, with your ChatGPT account" },
  { agent: "codex", program: "codex-status", title: "Codex sign-in status", detail: "Whether Codex is signed in here" },
  { agent: "omp", program: "omp-login", title: "Sign in to oh-my-pi", detail: "oh-my-pi's ChatGPT sign-in" },
  { agent: "teumi", program: "teumi-login", title: "Sign in to Teumi", detail: "Teumi's ChatGPT sign-in" },
  { agent: "teumi", program: "teumi-status", title: "Teumi sign-in status", detail: "Which providers Teumi is signed in to here" },
];

/** Whether a workspace can reach OpenAI's sign-in (it was made with `@openai`). */
export const reachesOpenAI = (w: Workspace | null | undefined) => {
  const egress = w?.egress ?? [];
  return egress.includes(OPENAI_EGRESS) || egress.includes("auth.openai.com");
};
/** Claude's hosts that Claude Code's sign-in needs (the `@claude-code` preset): its token
 * exchange goes to platform.claude.com. */
const CLAUDE_HOSTS = ["api.anthropic.com", "claude.ai", "platform.claude.com"];
/** Whether a workspace can reach Claude's sign-in: the `@claude-code` preset, or all its hosts. */
export const reachesClaude = (w: Workspace | null | undefined) => {
  const egress = w?.egress ?? [];
  return egress.includes(CLAUDE_CODE_EGRESS) || CLAUDE_HOSTS.every((h) => egress.includes(h));
};
/** Whether a workspace can reach the sign-in of `kind`. */
export const reaches = (kind: SigninKind, w: Workspace | null | undefined) => (kind === "claude" ? reachesClaude(w) : reachesOpenAI(w));

/** `GET /v1/workspaces/{id}/signins` (M7-012c): the owner's sign-ins kept in the workspace. */
export async function getSignins(id: string): Promise<Signins> {
  const answer = await request<Partial<Signins> | null>("GET", `/v1/workspaces/${encodeURIComponent(id)}/signins`);
  return { claude: answer?.claude === true, chatgpt: answer?.chatgpt === true, checked_at: typeof answer?.checked_at === "number" ? answer.checked_at : null };
}

/** The name of the workspace that keeps the sign-ins (M4-009c): the first-run one is made so. */
export const HOME_NAME = "home";

/** The workspace the New task page keeps the sign-ins in (M7-012c), among the caller's own
 * (`me`; a hub that does not say whose a workspace is: any): the one this device copied from
 * last, or that the others copy (defaultLoginFrom), if still listed; else the one named `home`;
 * else the first that holds a sign-in (`signins`, as far as read). "" for none: the page makes
 * `home` when a sign-in starts. */
export function signinHome(list: Workspace[], me: string | null | undefined, last: string | null, signins: Record<string, Signins | undefined>): string {
  const mine = ownWorkspaces(list, me);
  const first = defaultLoginFrom(mine, last);
  if (first) return first;
  const named = mine.find((w) => w.name === HOME_NAME);
  if (named) return named.workspace_id;
  return mine.find((w) => signins[w.workspace_id]?.claude || signins[w.workspace_id]?.chatgpt)?.workspace_id ?? "";
}
/** The caller's own workspaces: only theirs hold sign-ins they may use. */
export const ownWorkspaces = (list: Workspace[], me: string | null | undefined) => list.filter((w) => !w.owner_user_id || !me || w.owner_user_id === me);
/** The workspaces the "Sign-ins from" chooser offers: the home, and the caller's others that hold a
 * sign-in. The chooser shows only when there are two or more. */
export function signinSources(list: Workspace[], me: string | null | undefined, home: string, signins: Record<string, Signins | undefined>): Workspace[] {
  return ownWorkspaces(list, me).filter((w) => w.workspace_id === home || signins[w.workspace_id]?.claude || signins[w.workspace_id]?.chatgpt);
}
/** The name of the sign-in workspace the page makes: `home`, or `home-2`, `home-3`… when the name
 * is taken (by one that cannot reach the sign-in wanted). */
export function homeName(list: Workspace[]): string {
  const names = new Set(list.map((w) => w.name));
  if (!names.has(HOME_NAME)) return HOME_NAME;
  let n = 2;
  while (names.has(`${HOME_NAME}-${n}`)) n += 1;
  return `${HOME_NAME}-${n}`;
}

/** Where a task in `w` starts (M4-016a, the hub's `task_path`): inside the repo when there is
 * exactly one, else /workspace. */
export function taskPath(w: Pick<Workspace, "repos">): string {
  const dirs = (w.repos ?? []).map((r) => r.dir ?? "");
  const dir = dirs.length === 1 ? dirs[0]! : "";
  return dir && dir !== "." && dir !== ".." && /^[A-Za-z0-9._-]+$/.test(dir) ? `/workspace/${dir}` : "/workspace";
}

/** `POST /v1/threads`: a new task in a running workspace, on its sandbox machine, in its repo (one
 * repo) or /workspace, with `agent` (signed in there, or with a model key). Resolves to the thread's id. */
export async function startTask(w: Workspace, agent: AgentId, prompt: string): Promise<string> {
  const text = prompt.trim();
  if (!w.machine_id) throw new ApiError(0, { error: "no_machine", message: "This workspace has no sandbox machine yet." });
  if (!text) throw new ApiError(0, { error: "no_prompt", message: "Write what the agent should do." });
  const answer = await request<{ thread_id: string }>("POST", "/v1/threads", {
    body: {
      machine_id: w.machine_id,
      agent,
      workspace: { path: taskPath(w), spawn: "same_dir" },
      prompt: { parts: [{ type: "text", text }] },
    },
    key: true,
  });
  return answer.thread_id;
}

/** A one-use ticket (60 s) for the workspace's terminal; its owner's only. */
export async function terminalTicket(id: string): Promise<string> {
  const answer = await request<{ ticket: string }>("POST", `/v1/workspaces/${encodeURIComponent(id)}/terminal-ticket`, { body: {} });
  return answer.ticket;
}

/** The terminal's WebSocket URL. 500 columns, so Claude Code's long sign-in URL stays on one line. */
export function terminalUrl(id: string, program: TerminalProgram, ticket: string): string {
  return socketUrl(
    `/v1/workspaces/${encodeURIComponent(id)}/terminal?program=${program}&cols=500&rows=50&ticket=${encodeURIComponent(ticket)}`,
  );
}

/** The hub's own words for a refused workspace call, so the person sees why. */
export function workspaceFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Can't reach Laelaps right now. Try again.";
  if (error.status === 0) return error.message;
  const why = error.message && error.message !== `HTTP ${error.status}` ? `: ${error.message}` : "";
  return `That didn't go through (${error.status})${why}.`;
}

// ---- workspace images (M4-001e) --------------------------------------------------------------

/** One registered workspace image version (`GET /v1/images`, client-api.md §5.14). */
export type ImageVersion = { tag: string; digest?: string; created_at?: string; is_default: boolean };
/** The org's image versions, newest first, and its default tag (null: none yet). */
export type ImageList = { versions: ImageVersion[]; default: string | null };
/** The image versions as read: being read, unreadable, or the answer. */
export type ImagesRead = "checking" | "unknown" | ImageList;

/** `GET /v1/images` (viewer): the versions CI registered, newest first, and the default. */
export async function listImages(): Promise<ImageList> {
  const answer = await request<{ versions?: unknown; default?: unknown } | null>("GET", "/v1/images");
  const rows = Array.isArray(answer?.versions) ? (answer!.versions as Record<string, unknown>[]) : [];
  const versions = rows
    .filter((v) => v && typeof v.tag === "string")
    .map((v) => ({
      tag: v.tag as string,
      ...(typeof v.digest === "string" ? { digest: v.digest } : {}),
      ...(typeof v.created_at === "string" ? { created_at: v.created_at } : {}),
      is_default: v.is_default === true,
    }));
  const tag = typeof answer?.default === "string" ? answer.default : null;
  return { versions, default: tag };
}

/** `POST /v1/images/{tag}/default` (admin): new workspaces start this version from now on. */
export async function makeDefaultImage(tag: string): Promise<ImageVersion> {
  const answer = await request<{ version?: Record<string, unknown> } | null>("POST", `/v1/images/${encodeURIComponent(tag)}/default`, { key: true });
  const v = answer?.version ?? {};
  return { tag: typeof v.tag === "string" ? v.tag : tag, is_default: true, ...(typeof v.created_at === "string" ? { created_at: v.created_at } : {}) };
}

/** The newest registered version when it is not the default yet, else null. */
export function newerImage(list: ImageList): ImageVersion | null {
  const newest = list.versions[0];
  return newest && newest.tag !== list.default ? newest : null;
}

/** What Settings says of the workspace image. */
export function imageLine(read: ImagesRead): string {
  if (read === "checking") return "Checking…";
  if (read === "unknown") return "Couldn't check the image versions.";
  if (!read.default) return read.versions.length > 0 ? "No default yet." : "No image registered yet.";
  return `Default: ${read.default}`;
}

/** The list once `tag` is the default. */
export function withDefault(list: ImageList, tag: string): ImageList {
  return { default: tag, versions: list.versions.map((v) => ({ ...v, is_default: v.tag === tag })) };
}
