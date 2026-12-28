// M4-009b: a copy made with `login_from` borrows its source's ChatGPT session. The source lends
// files with a placeholder for the refresh token (never the real one); the copy's outbound
// handler sends a placeholder refresh to the source's DO, which alone refreshes against OpenAI,
// one at a time, writes the rotated tokens back into its own container before it answers, and
// answers with the placeholder again. Every token here is an obviously fake value.

import { env, runInDurableObject } from "cloudflare:test";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { askBorrow, placeholderOf, stripTokens, type BorrowCheck } from "../src/borrow";
import {
  BORROW_EXPORT_SCRIPT,
  BORROW_IMPORT_SCRIPT,
  IMPORT_SCRIPT,
  OPENAI_EXPORT_DIR,
  WorkspaceCore,
  type Borrowing,
  type KvStore,
  type LoginSource,
} from "../src/core";
import { FakeSandbox } from "../src/fake";
import type { Env, WorkspaceDO } from "../src/index";
import { handleEgress, type EgressLog, type EgressProps } from "../src/outbound";
import { parseTerminal } from "../src/terminal";
import {
  BORROW_MIN_LEFT_MS,
  CODEX_AUTH_FILE,
  HARNESS_TOKEN_FILE,
  LOGIN_EXPORT_DIR,
  LOGIN_IMPORT_DIR,
  type BackupHandle,
  type BorrowRefreshResponse,
  type Result,
} from "../src/types";

declare module "cloudflare:test" {
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type
  interface ProvidedEnv extends Env {}
}

const IMG = "registry.cloudflare.com/acct/workspace:1";
const SRC = "org_a:ws_src";
const COPY = "org_a:ws_new";
const STAND = placeholderOf("ws_src");
const REAL_0 = "rt_fake_real_refresh_token_0";
const ROTATED = "rt_fake_rotated_refresh_token_1";
const T0 = 1_800_000_000_000;

function ok<T>(r: Result<T>): T {
  if (!r.ok) throw new Error(`expected ok, got ${r.error.code}: ${r.error.message}`);
  return r.value;
}
function err<T>(r: Result<T>): { code: string; message: string } {
  if (r.ok) throw new Error("expected an error, got ok");
  return r.error;
}

/** A fake access token: a JWT whose `exp` is `expMs`. */
function access(expMs: number, n = 1): string {
  const b = (o: object) => btoa(JSON.stringify(o)).replace(/=+$/, "").replace(/\+/g, "-").replace(/\//g, "_");
  return `${b({ alg: "none" })}.${b({ exp: Math.floor(expMs / 1000), n })}.sig`;
}

/** A KvStore that keeps everything put into it, to check no token reaches DO storage. */
function store(): KvStore & { puts: string[] } {
  const data = new Map<string, unknown>();
  const puts: string[] = [];
  return {
    puts,
    get: async <T>(k: string) => data.get(k) as T | undefined,
    put: async <T>(k: string, v: T) => {
      puts.push(JSON.stringify(v));
      data.set(k, structuredClone(v));
    },
  };
}

interface Upstream {
  requests: { url: string; contentType: string; body: string }[];
  answer: (body: string) => Response;
}

/** A source that lends and a copy that borrows, sharing one bucket; the hub and OpenAI are fakes. */
function world() {
  const bucket = new Map<string, BackupHandle>();
  const clock = { now: T0 };
  const sourcePort = new FakeSandbox(bucket);
  const sourceStore = store();
  const checks: { copy: string; wake: boolean }[] = [];
  const hub: { answer: BorrowCheck } = { answer: { ok: true } };
  const events: string[] = [];
  const upstream: Upstream = {
    requests: [],
    answer: () =>
      Response.json({ access_token: access(clock.now + 3_600_000), id_token: "id_fake_new", refresh_token: ROTATED, expires_in: 3600 }),
  };
  // eslint-disable-next-line prefer-const
  let source: WorkspaceCore;
  const borrowing: Borrowing = {
    self: SRC,
    check: async (copy, wake) => {
      checks.push({ copy, wake });
      if (!hub.answer.ok) return hub.answer;
      if (wake && ok(await source.status()).asleep) ok(await source.wake({ mode: "idle" }));
      return { ok: true };
    },
    fetch: async (request) => {
      const body = await request.text();
      upstream.requests.push({ url: request.url, contentType: request.headers.get("content-type") ?? "", body });
      events.push("upstream");
      return upstream.answer(body);
    },
  };
  source = new WorkspaceCore(sourcePort, sourceStore, () => clock.now, { setAlarm: async () => undefined }, undefined, borrowing);
  const asked: { name: string; req: unknown }[] = [];
  const logins: LoginSource = {
    self: COPY,
    filesFrom: async () => ({ ok: false, error: { code: "invalid_state", message: "no files" } }),
    exportFrom: async (name, req) => {
      asked.push({ name, req });
      return source.exportLogin(req ?? {});
    },
  };
  const targetPort = new FakeSandbox(bucket);
  const targetStore = store();
  const target = new WorkspaceCore(targetPort, targetStore, () => clock.now, undefined, logins);
  // The fake's `store` is when the rotated tokens are written: before the answer goes out.
  const fakeExec = sourcePort.exec.bind(sourcePort);
  sourcePort.exec = async (cmd, opts) => {
    if (cmd[0] === "sm" && cmd[2] === "store") events.push("store");
    return fakeExec(cmd, opts);
  };
  return { bucket, clock, source, sourcePort, sourceStore, target, targetPort, targetStore, checks, hub, upstream, asked, events };
}

/** A running source signed in to Codex (and Claude Code). */
async function signedIn(w: ReturnType<typeof world>, claude = true) {
  ok(await w.source.start({ image: IMG, egress: ["auth.openai.com", "chatgpt.com"] }));
  w.sourcePort.files.add(CODEX_AUTH_FILE);
  if (claude) w.sourcePort.files.add(HARNESS_TOKEN_FILE);
}

function codexRefresh(token = STAND) {
  return {
    copy: COPY,
    body: JSON.stringify({ client_id: "app_fake", grant_type: "refresh_token", refresh_token: token, refresh_reason: "proactive_expiry" }),
    contentType: "application/json",
  };
}

function body(r: BorrowRefreshResponse): Record<string, unknown> {
  return JSON.parse(r.body) as Record<string, unknown>;
}

const FAKE_SECRETS = [REAL_0, ROTATED];
function holdsNoRealToken(text: string) {
  for (const t of FAKE_SECRETS) expect(text).not.toContain(t);
}

let logs: ReturnType<typeof vi.spyOn>[] = [];
beforeEach(() => {
  logs = (["log", "info", "warn", "error", "debug"] as const).map((m) => vi.spyOn(console, m));
});
afterEach(() => {
  for (const l of logs) {
    // Borrowing never logs anything, tokens least of all.
    expect(l).not.toHaveBeenCalled();
    l.mockRestore();
  }
});

describe("lending: the source's export", () => {
  it("stages the Claude token and the copy's ChatGPT files, made with the placeholder for this source", async () => {
    const w = world();
    await signedIn(w);
    w.sourcePort.calls.length = 0;
    const out = ok(await w.source.exportLogin({ chatgpt: true, copy: COPY }));
    expect(out).toMatchObject({ temporary: true, claude: true, chatgpt: true, handle: { dir: LOGIN_EXPORT_DIR } });
    expect(w.sourcePort.scripts).toEqual([BORROW_EXPORT_SCRIPT]);
    expect(BORROW_EXPORT_SCRIPT).toContain(`install -d -m 0700 ${LOGIN_EXPORT_DIR} ${OPENAI_EXPORT_DIR}`);
    // The real auth.json is never copied: only `sm openai-borrow export` reads it, and writes the copy's files.
    expect(BORROW_EXPORT_SCRIPT).not.toContain(".codex");
    // Nor the driven claude agent's sessions (M1A-017a), which only the sleep backup keeps.
    expect(BORROW_EXPORT_SCRIPT).not.toContain("claude-driven");
    expect(BORROW_IMPORT_SCRIPT).not.toContain("claude-driven");
    expect(w.sourcePort.borrowCalls.map((c) => c.args)).toEqual([
      ["check"],
      ["export", "--source", "ws_src", OPENAI_EXPORT_DIR],
    ]);
    // test -s, check, stage, export, backup, rm.
    expect(w.sourcePort.calls).toEqual(["exec", "exec", "exec", "exec", "backup", "exec"]);
    expect(w.checks).toEqual([]);
  });

  it("refuses a source without its own Codex sign-in, a copy of another org, and plain cores", async () => {
    const w = world();
    ok(await w.source.start({ image: IMG }));
    const none = err(await w.source.exportLogin({ chatgpt: true, copy: COPY }));
    expect(none).toMatchObject({ code: "invalid_state" });
    expect(none.message).toMatch(/codex-login/);
    w.sourcePort.files.add(CODEX_AUTH_FILE);
    expect(err(await w.source.exportLogin({ chatgpt: true, copy: "org_b:ws_new" })).code).toBe("invalid_argument");
    expect(err(await w.source.exportLogin({ chatgpt: true, copy: SRC })).code).toBe("invalid_argument");
    expect(err(await w.source.exportLogin({ chatgpt: "yes" })).code).toBe("invalid_argument");
    const plain = new WorkspaceCore(new FakeSandbox(), store());
    expect(err(await plain.exportLogin({ chatgpt: true, copy: COPY })).code).toBe("invalid_state");
  });

  it("an asleep source is woken through the hub, never lent from its sleep backup", async () => {
    const w = world();
    ok(await w.source.start({ image: IMG, sleepAfterMs: 30_000 }));
    w.sourcePort.files.add(CODEX_AUTH_FILE);
    w.clock.now += 30_000;
    await w.source.onAlarm();
    expect(ok(await w.source.loginStatus({}))).toMatchObject({ chatgpt: true });
    const out = ok(await w.source.exportLogin({ chatgpt: true, copy: COPY }));
    expect(w.checks).toEqual([{ copy: COPY, wake: true }]);
    expect(out).toMatchObject({ temporary: true, chatgpt: true, claude: false });
    expect(out.handle.dir).toBe(LOGIN_EXPORT_DIR);
    // A source that cannot be woken lends nothing.
    const w2 = world();
    ok(await w2.source.start({ image: IMG, sleepAfterMs: 30_000 }));
    w2.sourcePort.files.add(CODEX_AUTH_FILE);
    w2.clock.now += 30_000;
    await w2.source.onAlarm();
    w2.hub.answer = { ok: false, status: 409, message: "the source is archived" };
    expect(err(await w2.source.exportLogin({ chatgpt: true, copy: COPY })).message).toMatch(/could not be woken: the source is archived/);
  });
});

describe("borrowing: the copy's start", () => {
  it("installs the borrowed files, names the source in its outbound handler, and keeps it across a wake", async () => {
    const w = world();
    await signedIn(w);
    ok(await w.target.start({ image: IMG, egress: ["auth.openai.com"], loginFrom: SRC, borrowChatgpt: true }));
    expect(w.asked).toEqual([{ name: SRC, req: { chatgpt: true, copy: COPY } }]);
    expect([...w.targetPort.restoredTo.values()]).toEqual([LOGIN_IMPORT_DIR]);
    expect(w.targetPort.scripts).toEqual([BORROW_IMPORT_SCRIPT]);
    expect(BORROW_IMPORT_SCRIPT).toContain(`sm openai-borrow import ${LOGIN_IMPORT_DIR}/openai`);
    expect(BORROW_IMPORT_SCRIPT).toContain(`trap 'rm -rf ${LOGIN_IMPORT_DIR}' EXIT`);
    expect(w.targetPort.outbound?.borrow).toEqual({ source: SRC, id: "ws_src" });
    expect(w.bucket.size).toBe(0);
    // A start without borrowing forgets it.
    ok(await w.target.stop());
    ok(await w.target.start({ image: IMG, egress: ["auth.openai.com"], loginFrom: SRC }));
    expect(w.targetPort.outbound?.borrow).toBeUndefined();
    expect(w.targetPort.scripts.at(-1)).toBe(IMPORT_SCRIPT);
    // Nothing of a token went into the copy's or the source's storage.
    for (const put of [...w.targetStore.puts, ...w.sourceStore.puts]) holdsNoRealToken(put);
  });

  it("a borrowing copy wakes with its source in the outbound handler", async () => {
    const w = world();
    await signedIn(w);
    ok(await w.target.start({ image: IMG, egress: ["auth.openai.com"], loginFrom: SRC, borrowChatgpt: true, sleepAfterMs: 30_000 }));
    w.clock.now += 30_000;
    await w.target.onAlarm();
    expect(ok(await w.target.status()).asleep).toBe(true);
    ok(await w.target.wake({}));
    expect(w.targetPort.outbound?.borrow).toEqual({ source: SRC, id: "ws_src" });
  });

  it("refuses borrowChatgpt without loginFrom, and a source that lends none", async () => {
    const w = world();
    expect(err(await w.target.start({ image: IMG, borrowChatgpt: true })).code).toBe("invalid_argument");
    expect(err(await w.target.start({ image: IMG, loginFrom: SRC, borrowChatgpt: 1 })).code).toBe("invalid_argument");
    ok(await w.source.start({ image: IMG }));
    w.sourcePort.files.add(HARNESS_TOKEN_FILE);
    const e = err(await w.target.start({ image: IMG, loginFrom: SRC, borrowChatgpt: true }));
    expect(e.code).toBe("invalid_state");
    expect(e.message).toMatch(/cannot borrow the ChatGPT sign-in: .*codex-login/);
    expect(w.targetPort.calls).toEqual([]);
  });

  it("the copy's terminal refuses a second ChatGPT sign-in; status still runs", async () => {
    const w = world();
    await signedIn(w);
    ok(await w.target.start({ image: IMG, egress: ["auth.openai.com"], loginFrom: SRC, borrowChatgpt: true }));
    for (const program of ["codex-login", "omp-login", "teumi-login"]) {
      const e = err(await w.target.openTerminal(new URLSearchParams({ program })));
      expect(e.code).toBe("invalid_argument");
      expect(e.message).toMatch(/borrows its ChatGPT sign-in from workspace ws_src: sign in there instead/);
    }
    ok(await w.target.openTerminal(new URLSearchParams({ program: "codex-status" })));
    expect(typeof parseTerminal(new URLSearchParams({ program: "codex-login" }))).toBe("object");
    // The source itself may sign in again.
    ok(await w.source.openTerminal(new URLSearchParams({ program: "codex-login" })));
  });
});

describe("the single refresher (the source's borrowRefresh)", () => {
  it("refreshes upstream with the real token, writes the rotated tokens back before it answers, and answers with the placeholder", async () => {
    const w = world();
    await signedIn(w);
    w.sourcePort.calls.length = 0;
    const r = await w.source.borrowRefresh(codexRefresh());
    w.events.push("answered");
    expect(r.status).toBe(200);
    const b = body(r);
    expect(b["refresh_token"]).toBe(STAND);
    expect(b["access_token"]).toBe(access(T0 + 3_600_000));
    expect(b["expires_in"]).toBe(3600);
    holdsNoRealToken(r.body);
    // Upstream got the copy's request with the real token in place of the placeholder.
    expect(w.upstream.requests).toHaveLength(1);
    const up = w.upstream.requests[0]!;
    expect(up.url).toBe("https://auth.openai.com/oauth/token");
    expect(JSON.parse(up.body)).toEqual({ client_id: "app_fake", grant_type: "refresh_token", refresh_token: REAL_0, refresh_reason: "proactive_expiry" });
    expect(w.events).toEqual(["upstream", "store", "answered"]);
    const stored = w.sourcePort.borrowCalls.find((c) => c.args[0] === "store");
    expect(JSON.parse(stored?.env?.["SM_OPENAI_REFRESH"] ?? "{}")).toMatchObject({ refresh_token: ROTATED });
    // The owner was checked, without a wake.
    expect(w.checks).toEqual([{ copy: COPY, wake: false }]);
    expect(w.sourcePort.refreshToken).toBe(ROTATED);
    for (const put of w.sourceStore.puts) holdsNoRealToken(put);
  });

  it("takes omp's and Teumi's form-encoded refresh the same way", async () => {
    const w = world();
    await signedIn(w);
    const form = new URLSearchParams({ grant_type: "refresh_token", client_id: "app_fake", refresh_token: STAND }).toString();
    const r = await w.source.borrowRefresh({ copy: COPY, body: form, contentType: "application/x-www-form-urlencoded" });
    expect(r.status).toBe(200);
    const sent = new URLSearchParams(w.upstream.requests[0]!.body);
    expect(sent.get("refresh_token")).toBe(REAL_0);
    expect(sent.get("client_id")).toBe("app_fake");
    expect(w.upstream.requests[0]!.contentType).toBe("application/x-www-form-urlencoded");
    expect(body(r)["refresh_token"]).toBe(STAND);
  });

  it("lends a cached answer while 10 minutes or more are left, rechecking the owner each time, then refreshes with the rotated token", async () => {
    const w = world();
    await signedIn(w);
    expect((await w.source.borrowRefresh(codexRefresh())).status).toBe(200);
    w.clock.now += 3_600_000 - BORROW_MIN_LEFT_MS - 1_000;
    const again = await w.source.borrowRefresh(codexRefresh());
    expect(again.status).toBe(200);
    expect(body(again)["expires_in"]).toBe(BORROW_MIN_LEFT_MS / 1000 + 1);
    expect(w.upstream.requests).toHaveLength(1);
    expect(w.checks).toHaveLength(2);
    // Under 10 minutes left: a new refresh, with the token the last one rotated to.
    w.clock.now += 2_000;
    w.upstream.answer = () => Response.json({ access_token: access(w.clock.now + 3_600_000, 2), refresh_token: "rt_fake_rotated_2", expires_in: 3600 });
    const fresh = await w.source.borrowRefresh(codexRefresh());
    expect(fresh.status).toBe(200);
    expect(w.upstream.requests).toHaveLength(2);
    expect(JSON.parse(w.upstream.requests[1]!.body).refresh_token).toBe(ROTATED);
    expect(fresh.body).not.toContain("rt_fake_rotated_2");
  });

  it("serializes refreshes: two copies at once make one upstream call", async () => {
    const w = world();
    await signedIn(w);
    const first = w.source.borrowRefresh(codexRefresh());
    const second = w.source.borrowRefresh({ ...codexRefresh(), copy: "org_a:ws_other" });
    const [a, b] = await Promise.all([first, second]);
    expect(a.status).toBe(200);
    expect(b.status).toBe(200);
    expect(w.upstream.requests).toHaveLength(1);
    expect(body(a)["access_token"]).toBe(body(b)["access_token"]);
  });

  it("passes OpenAI's refusal on with every token-like field removed, and leaves the file alone", async () => {
    const w = world();
    await signedIn(w);
    w.upstream.answer = () =>
      Response.json(
        { error: { message: "Your refresh token has already been used", code: "refresh_token_reused", refresh_token: REAL_0 }, access_token: "x" },
        { status: 401 },
      );
    const r = await w.source.borrowRefresh(codexRefresh());
    expect(r.status).toBe(401);
    expect(body(r)).toEqual({ error: { message: "Your refresh token has already been used", code: "refresh_token_reused" } });
    holdsNoRealToken(r.body);
    expect(w.sourcePort.borrowCalls.some((c) => c.args[0] === "store")).toBe(false);
    // A non-JSON refusal becomes a plain error.
    w.upstream.answer = () => new Response(`oops ${REAL_0}`, { status: 500 });
    const plain = await w.source.borrowRefresh(codexRefresh());
    expect(plain).toEqual({ status: 500, body: JSON.stringify({ error: "upstream_error" }), contentType: "application/json" });
  });

  it("answers nothing it could not save first", async () => {
    const w = world();
    await signedIn(w);
    w.sourcePort.borrowExit.set("store", 1);
    const r = await w.source.borrowRefresh(codexRefresh());
    expect(r.status).toBe(500);
    expect(r.body).not.toContain("access");
    holdsNoRealToken(r.body);
  });

  it("refuses what is not a refresh of its own placeholder, and a copy the hub refuses, before reading any token", async () => {
    const w = world();
    await signedIn(w);
    const refused = async (req: unknown, status: number) => {
      const r = await w.source.borrowRefresh(req);
      expect(r.status, JSON.stringify(req)).toBe(status);
      expect(body(r)["error"]).toBe("laelaps_borrow_refused");
    };
    await refused(codexRefresh(placeholderOf("ws_elsewhere")), 400);
    await refused({ ...codexRefresh(), copy: "org_b:ws_new" }, 400);
    await refused({ ...codexRefresh(), copy: SRC }, 400);
    await refused({ ...codexRefresh(), body: JSON.stringify({ grant_type: "authorization_code", refresh_token: STAND }) }, 400);
    await refused({ ...codexRefresh(), body: "x".repeat(20_000) }, 400);
    await refused(null, 400);
    w.hub.answer = { ok: false, status: 403, message: "only the workspace's owner may borrow its ChatGPT sign-in" };
    await refused(codexRefresh(), 403);
    w.hub.answer = { ok: false, status: 409, message: "the source workspace is archived" };
    await refused(codexRefresh(), 409);
    expect(w.upstream.requests).toEqual([]);
    expect(w.sourcePort.borrowCalls.some((c) => c.args[0] === "token")).toBe(false);
  });

  it("a source without its own sign-in (or a borrower) has nothing to refresh with", async () => {
    const w = world();
    ok(await w.source.start({ image: IMG }));
    expect((await w.source.borrowRefresh(codexRefresh())).status).toBe(409);
    w.sourcePort.files.add(CODEX_AUTH_FILE);
    w.sourcePort.refreshToken = placeholderOf("ws_other");
    expect((await w.source.borrowRefresh(codexRefresh())).status).toBe(409);
    expect(w.upstream.requests).toEqual([]);
  });

  it("an asleep source is woken through the hub for a refresh", async () => {
    const w = world();
    ok(await w.source.start({ image: IMG, sleepAfterMs: 30_000 }));
    w.sourcePort.files.add(CODEX_AUTH_FILE);
    w.clock.now += 30_000;
    await w.source.onAlarm();
    expect(w.sourcePort.running).toBe(false);
    const r = await w.source.borrowRefresh(codexRefresh());
    expect(r.status).toBe(200);
    expect(w.checks).toEqual([
      { copy: COPY, wake: false },
      { copy: COPY, wake: true },
    ]);
    // Not woken: 503 or the hub's own refusal.
    const w2 = world();
    const r2 = await w2.source.borrowRefresh(codexRefresh());
    expect(r2.status).toBe(503);
  });

  it("a new sign-in in the source's terminal drops the cached answer", async () => {
    const w = world();
    await signedIn(w);
    await w.source.borrowRefresh(codexRefresh());
    await w.source.refreshLogin();
    await w.source.borrowRefresh(codexRefresh());
    expect(w.upstream.requests).toHaveLength(2);
  });
});

describe("the copy's outbound handler", () => {
  function copyProps(): EgressProps {
    return {
      workspace: COPY,
      allow: ["auth.openai.com", "chatgpt.com", "api.openai.com", "registry.npmjs.org"],
      rules: [],
      borrow: { source: SRC, id: "ws_src" },
    };
  }

  async function egress(request: Request, p: EgressProps = copyProps(), answer?: BorrowRefreshResponse | Error) {
    const sent: Request[] = [];
    const borrowed: { source: string; copy: string; body: string; contentType: string }[] = [];
    const logged: EgressLog[] = [];
    const response = await handleEgress(request, p, {
      fetch: async (r) => {
        sent.push(r);
        return new Response("upstream", { status: 200 });
      },
      secret: async () => null,
      log: (e) => logged.push(e),
      borrow: async (source, req) => {
        borrowed.push({ source, ...req });
        if (answer instanceof Error) throw answer;
        return answer ?? { status: 200, body: JSON.stringify({ access_token: "at_fake", refresh_token: STAND }), contentType: "application/json" };
      },
    });
    return { response, sent, borrowed, logged };
  }

  const tokenUrl = "https://auth.openai.com/oauth/token";

  it("hands a placeholder refresh (Codex's JSON, omp's and Teumi's form) to the source's DO", async () => {
    const json = JSON.stringify({ client_id: "app_fake", grant_type: "refresh_token", refresh_token: STAND });
    const a = await egress(new Request(tokenUrl, { method: "POST", headers: { "content-type": "application/json" }, body: json }));
    expect(a.response.status).toBe(200);
    expect(await a.response.json()).toEqual({ access_token: "at_fake", refresh_token: STAND });
    expect(a.sent).toEqual([]);
    expect(a.borrowed).toEqual([{ source: SRC, copy: COPY, body: json, contentType: "application/json" }]);
    expect(a.logged).toEqual([{ event: "egress_borrow", workspace: COPY, method: "POST", host: "auth.openai.com", path: "/oauth/token", status: 200 }]);
    const form = new URLSearchParams({ grant_type: "refresh_token", client_id: "app_fake", refresh_token: STAND }).toString();
    const b = await egress(
      new Request(tokenUrl, { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" }, body: form }),
    );
    expect(b.response.status).toBe(200);
    expect(b.borrowed[0]?.body).toBe(form);
    for (const line of [...a.logged, ...b.logged]) expect(JSON.stringify(line)).not.toContain(STAND);
  });

  it("refuses the placeholder anywhere else: another path, a revoke, another source, a header, the URL", async () => {
    const cases: Request[] = [
      new Request("https://auth.openai.com/oauth/revoke", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ token: STAND }) }),
      new Request("https://auth.openai.com/oauth/token?x=1", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ grant_type: "refresh_token", refresh_token: STAND }) }),
      new Request(tokenUrl, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ grant_type: "refresh_token", refresh_token: placeholderOf("ws_other") }) }),
      new Request(tokenUrl, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ grant_type: "token_exchange", subject_token: STAND }) }),
      new Request("https://chatgpt.com/backend-api/codex/responses", { method: "POST", headers: { authorization: `Bearer ${STAND}` }, body: "{}" }),
      new Request(`https://registry.npmjs.org/x?t=${encodeURIComponent(STAND)}`),
      new Request(tokenUrl, { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" }, body: `grant_type=refresh_token&refresh_token=${encodeURIComponent(placeholderOf("ws_other"))}` }),
    ];
    for (const request of cases) {
      const { response, sent, borrowed, logged } = await egress(request);
      expect(response.status, request.url).toBe(400);
      expect(sent).toEqual([]);
      expect(borrowed).toEqual([]);
      expect(logged.map((l) => l.reason)).toEqual(["borrowed_elsewhere"]);
    }
  });

  it("passes everything else on unchanged, bodies included", async () => {
    const plain = JSON.stringify({ client_id: "app_fake", grant_type: "authorization_code", code: "code_fake" });
    const { response, sent, borrowed } = await egress(
      new Request(tokenUrl, { method: "POST", headers: { "content-type": "application/json" }, body: plain }),
    );
    expect(response.status).toBe(200);
    expect(borrowed).toEqual([]);
    expect(await sent[0]!.text()).toBe(plain);
    const model = await egress(new Request("https://chatgpt.com/backend-api/codex/responses", { method: "POST", body: "{\"input\":[]}" }));
    expect(model.sent).toHaveLength(1);
    // A workspace that does not borrow is not touched by any of this.
    const { borrow: _none, ...notBorrowing } = copyProps();
    const own = await egress(
      new Request(tokenUrl, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ refresh_token: STAND }) }),
      notBorrowing,
    );
    expect(own.sent).toHaveLength(1);
  });

  it("a source that does not answer is a 503 for the agent", async () => {
    const json = JSON.stringify({ grant_type: "refresh_token", refresh_token: STAND });
    const { response } = await egress(new Request(tokenUrl, { method: "POST", headers: { "content-type": "application/json" }, body: json }), copyProps(), new Error("gone"));
    expect(response.status).toBe(503);
    expect(((await response.json()) as { error: string }).error).toBe("laelaps_borrow_refused");
  });
});

describe("helpers", () => {
  it("stripTokens keeps the error and its code, drops anything token-like", () => {
    expect(
      stripTokens({ error: "invalid_grant", error_description: "bad", id_token: "x", nested: { access_token: "y", ok: REAL_0, keep: 1 } }, REAL_0),
    ).toEqual({ error: "invalid_grant", error_description: "bad", nested: { keep: 1 } });
  });

  it("askBorrow asks the A2A Worker with ids only and maps its refusals", async () => {
    const asked: { url: string; body: string }[] = [];
    let status = 200;
    const a2a = {
      fetch: async (url: RequestInfo | URL, init?: RequestInit) => {
        asked.push({ url: String(url), body: String(init?.body) });
        return Response.json(status === 200 ? { ok: true } : { message: "only the workspace's owner may borrow" }, { status });
      },
    } as unknown as Fetcher;
    expect(await askBorrow(a2a, SRC, COPY, true)).toEqual({ ok: true });
    expect(asked[0]).toEqual({
      url: "https://a2a.internal/internal/workspaces/ws_src/borrow",
      body: JSON.stringify({ org_id: "org_a", copy: "ws_new", wake: true }),
    });
    status = 403;
    expect(await askBorrow(a2a, SRC, COPY, false)).toEqual({ ok: false, status: 403, message: "only the workspace's owner may borrow" });
    status = 500;
    expect(await askBorrow(a2a, SRC, COPY, false)).toMatchObject({ ok: false, status: 503 });
    expect(await askBorrow(undefined, SRC, COPY, false)).toMatchObject({ ok: false, status: 503 });
    expect(await askBorrow(a2a, SRC, "org_b:ws_new", false)).toMatchObject({ ok: false, status: 503 });
  });
});

describe("between Workspace DOs", () => {
  it("a copy borrows from another DO through the namespace; without the hub the source refuses to refresh", async () => {
    const from = env.WORKSPACE.getByName("org_t:ws_lend");
    ok(await from.start({ image: IMG }));
    await runInDurableObject(from, (inst: WorkspaceDO) => {
      (inst.port as FakeSandbox).files.add(CODEX_AUTH_FILE);
    });
    expect(ok(await from.loginStatus({}))).toMatchObject({ chatgpt: true, present: false });
    const to = env.WORKSPACE.getByName("org_t:ws_borrow");
    const named = await runInDurableObject(to, (_inst: WorkspaceDO, state: DurableObjectState) => state.id.name);
    const started = await to.start({ image: IMG, egress: ["auth.openai.com"], loginFrom: "org_t:ws_lend", borrowChatgpt: true });
    if (named === undefined) {
      // A runtime that does not give a DO its name cannot name the copy for the source's checks.
      expect(err(started).message).toMatch(/cannot borrow a ChatGPT sign-in/);
      return;
    }
    ok(started);
    await runInDurableObject(to, (inst: WorkspaceDO) => {
      const port = inst.port as FakeSandbox;
      expect(port.scripts).toEqual([BORROW_IMPORT_SCRIPT]);
      expect(port.outbound?.borrow).toEqual({ source: "org_t:ws_lend", id: "ws_lend" });
    });
    const r = await from.borrowRefresh({
      copy: "org_t:ws_borrow",
      body: JSON.stringify({ grant_type: "refresh_token", refresh_token: placeholderOf("ws_lend") }),
      contentType: "application/json",
    });
    // No A2A binding in the test pool: the owner check cannot be made, so nothing is lent.
    expect(r.status).toBe(503);
  });
});
