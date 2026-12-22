// M6-001b: GitHub App tokens in the outbound handler. A rule with `expiresMs` is one; within
// REFRESH_BEFORE_MS of its expiry the handler asks the hub (the A2A Worker, `askForFresh`) for
// fresh tokens with the start's refresh grant, shares one refresh between requests, keeps the
// fresh tokens in memory only, and never injects a token past its expiry. The Workspace DO passes
// the grant to the handler's props and nowhere else. Every token here is an obviously fake value.

import { env, runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import type { DirectoryBackupGatewayBinding } from "@cloudflare/sandbox";
import { FakeSandbox } from "../src/fake";
import type { Env, WorkspaceDO } from "../src/index";
import {
  askForFresh,
  FreshTokens,
  handleEgress,
  REFRESH_BEFORE_MS,
  REFRESH_RETRY_MS,
  type EgressLog,
  type EgressProps,
  type FreshRule,
} from "../src/outbound";
import { CloudflareSandbox } from "../src/sandbox";
import type { CredentialRule, RefreshGrant, Result } from "../src/types";

declare module "cloudflare:test" {
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type
  interface ProvidedEnv extends Env {}
}

const T0 = 1_800_000_000_000;
const HOUR = 60 * 60 * 1000;
const token = (n: number) => "gh" + "s_" + "TESTONLY".repeat(3) + n;

const GRANT: RefreshGrant = { orgId: "org_acme", workspaceId: "ws_1", expiresMs: T0 + 12 * HOUR, grant: "g".repeat(43) };

function rule(id: string, host: string, paths: string[], format: string, n: number, expiresMs: number): CredentialRule {
  return { id, host, paths, header: "authorization", format, value: token(n), expiresMs };
}
const API_RULE = rule("github-api-1", "api.github.com", ["/repos/acme/app/*"], "Bearer {}", 1, T0 + HOUR);
const GIT_RULE = rule("github-git-1", "github.com", ["/acme/app.git/*", "/acme/app/*"], "Basic {basic:x-access-token}", 1, T0 + HOUR);

function props(refresh: RefreshGrant | null = GRANT): EgressProps {
  return {
    workspace: "org_acme:ws_1",
    allow: ["api.github.com", "github.com"],
    rules: [API_RULE, GIT_RULE],
    ...(refresh ? { refresh } : {}),
  };
}

/** A hub that answers each refresh with the next token number, or fails. */
function hub(opts: { fail?: boolean } = {}) {
  const asked: RefreshGrant[] = [];
  let n = 1;
  return {
    asked,
    ask: async (g: RefreshGrant): Promise<FreshRule[] | null> => {
      asked.push(g);
      if (opts.fail) return null;
      n += 1;
      return [
        { id: API_RULE.id, value: token(n), expiresMs: T0 + 2 * HOUR },
        { id: GIT_RULE.id, value: token(n), expiresMs: T0 + 2 * HOUR },
      ];
    },
  };
}

async function run(request: Request, at: number, ask: (g: RefreshGrant) => Promise<FreshRule[] | null>, fresh: FreshTokens, p = props()) {
  const sent: Request[] = [];
  const logs: EgressLog[] = [];
  const response = await handleEgress(request, p, {
    fetch: async (r) => {
      sent.push(r);
      return new Response("upstream", { status: 200 });
    },
    secret: async () => null,
    log: (e) => logs.push(e),
    refresh: ask,
    fresh,
    now: () => at,
  });
  return { response, auth: sent[0]?.headers.get("authorization") ?? null, logs };
}

const API = () => new Request("https://api.github.com/repos/acme/app/pulls", { method: "POST" });

describe("handleEgress: GitHub App tokens", () => {
  it("injects the start's token while it has more than five minutes left, asking nothing", async () => {
    const h = hub();
    const { response, auth, logs } = await run(API(), T0 + HOUR - REFRESH_BEFORE_MS - 1, h.ask, new FreshTokens());
    expect(response.status).toBe(200);
    expect(auth).toBe(`Bearer ${token(1)}`);
    expect(h.asked).toHaveLength(0);
    expect(JSON.stringify(logs)).not.toContain(token(1));
  });

  it("refreshes within five minutes of expiry and injects the fresh token, for git too", async () => {
    const h = hub();
    const fresh = new FreshTokens();
    const at = T0 + HOUR - REFRESH_BEFORE_MS + 1;
    const first = await run(API(), at, h.ask, fresh);
    expect(first.auth).toBe(`Bearer ${token(2)}`);
    expect(h.asked).toEqual([GRANT]);
    expect(first.logs.map((l) => l.event)).toEqual(["egress_refresh", "egress_credential"]);
    expect(first.logs[0]?.reason).toBeUndefined();
    // The fresh token serves the next request, and git's rule too, without asking again.
    const git = await run(new Request("https://github.com/acme/app.git/git-receive-pack", { method: "POST" }), at + 1000, h.ask, fresh);
    expect(git.auth).toBe(`Basic ${btoa(`x-access-token:${token(2)}`)}`);
    expect(h.asked).toHaveLength(1);
    // Long after the start's token expired, the fresh one still works.
    const later = await run(API(), T0 + HOUR + 10 * 60 * 1000, h.ask, fresh);
    expect(later.auth).toBe(`Bearer ${token(2)}`);
    for (const l of [...first.logs, ...git.logs, ...later.logs]) expect(JSON.stringify(l)).not.toMatch(/ghs_/);
  });

  it("shares one refresh between requests that need it at once", async () => {
    const h = hub();
    const fresh = new FreshTokens();
    const at = T0 + HOUR - 60_000;
    const all = await Promise.all([run(API(), at, h.ask, fresh), run(API(), at, h.ask, fresh), run(API(), at, h.ask, fresh)]);
    expect(h.asked).toHaveLength(1);
    for (const r of all) expect(r.auth).toBe(`Bearer ${token(2)}`);
  });

  it("keeps using a token that still works when a refresh fails, and waits before asking again", async () => {
    const h = hub({ fail: true });
    const fresh = new FreshTokens();
    const at = T0 + HOUR - 60_000;
    const first = await run(API(), at, h.ask, fresh);
    expect(first.auth).toBe(`Bearer ${token(1)}`);
    expect(first.logs[0]).toMatchObject({ event: "egress_refresh", reason: "refresh_failed", binding: API_RULE.id });
    await run(API(), at + REFRESH_RETRY_MS - 1, h.ask, fresh);
    expect(h.asked).toHaveLength(1);
    await run(API(), at + REFRESH_RETRY_MS, h.ask, fresh);
    expect(h.asked).toHaveLength(2);
  });

  it("never injects an expired token: 503 until a refresh works", async () => {
    const fresh = new FreshTokens();
    const expired = await run(API(), T0 + HOUR, hub({ fail: true }).ask, fresh);
    expect(expired.response.status).toBe(503);
    expect(expired.auth).toBeNull();
    expect(expired.logs.at(-1)).toMatchObject({ event: "egress_denied", reason: "credential_expired", binding: API_RULE.id });
    // Without a grant there is nothing to refresh with.
    const h = hub();
    const noGrant = await run(API(), T0 + HOUR, h.ask, new FreshTokens(), props(null));
    expect(noGrant.response.status).toBe(503);
    expect(h.asked).toHaveLength(0);
    // The client's own authorization never goes through either.
    const own = new Request("https://api.github.com/repos/acme/app/pulls", { headers: { authorization: "Bearer mine" } });
    const dropped = await run(own, T0 + HOUR, hub({ fail: true }).ask, new FreshTokens());
    expect(dropped.auth).toBeNull();
  });

  it("keeps each grant's tokens apart, and at most `limit` grants", async () => {
    const fresh = new FreshTokens(2);
    const other: RefreshGrant = { ...GRANT, grant: "h".repeat(43) };
    await fresh.refresh(GRANT, hub().ask, T0);
    expect(fresh.get(other, API_RULE.id)).toBeUndefined();
    expect(fresh.get(GRANT, API_RULE.id)?.value).toBe(token(2));
    await fresh.refresh(other, hub().ask, T0);
    await fresh.refresh({ ...GRANT, grant: "i".repeat(43) }, hub().ask, T0);
    expect(fresh.get(GRANT, API_RULE.id)).toBeUndefined();
    expect(fresh.get(other, API_RULE.id)?.value).toBe(token(2));
  });
});

describe("askForFresh", () => {
  it("posts the grant to the A2A Worker's internal refresh route and reads the tokens", async () => {
    const calls: Request[] = [];
    const a2a = {
      fetch: async (input: RequestInfo | URL, init?: RequestInit) => {
        const r = new Request(input, init);
        calls.push(r.clone());
        return Response.json({
          credentials: [{ id: "github-api-1", host: "api.github.com", paths: ["/repos/acme/app/*"], header: "authorization", format: "Bearer {}", value: token(7), expiresMs: T0 + HOUR }],
        });
      },
    };
    expect(await askForFresh(a2a, GRANT)).toEqual([{ id: "github-api-1", value: token(7), expiresMs: T0 + HOUR }]);
    expect(calls).toHaveLength(1);
    expect(calls[0]?.method).toBe("POST");
    expect(calls[0]?.url).toBe("https://a2a.internal/internal/workspaces/ws_1/credentials/refresh");
    expect(await calls[0]?.json()).toEqual(GRANT);
  });

  it("is null when it cannot: no binding, a refusal, a malformed answer, a network failure", async () => {
    expect(await askForFresh(undefined, GRANT)).toBeNull();
    const answering = (body: unknown, status = 200) => ({ fetch: async () => Response.json(body, { status }) });
    expect(await askForFresh(answering({ error: { code: "forbidden" } }, 403), GRANT)).toBeNull();
    expect(await askForFresh(answering({ credentials: "x" }), GRANT)).toBeNull();
    expect(await askForFresh(answering({ credentials: [{ id: "a", value: `${token(1)}\nx`, expiresMs: 1 }] }), GRANT)).toBeNull();
    expect(await askForFresh(answering({ credentials: [{ id: "a", value: token(1) }] }), GRANT)).toBeNull();
    expect(
      await askForFresh(
        {
          fetch: async () => {
            throw new Error("down");
          },
        },
        GRANT,
      ),
    ).toBeNull();
  });
});

// ---- the Workspace DO and the port: the grant goes to the handler's props only -----------------

let n = 0;
function ws() {
  return env.WORKSPACE.getByName(`refresh-${++n}`);
}
function ok<T>(r: Result<T>): T {
  if (!r.ok) throw new Error(`expected ok, got ${r.error.code}: ${r.error.message}`);
  return r.value;
}
const IMG = "registry.cloudflare.com/acct/workspace:1";

describe("Workspace DO: the refresh grant", () => {
  it("goes to the outbound handler with the rules, and nowhere the sandbox or storage sees", async () => {
    const s = ws();
    ok(await s.start({ image: IMG, mode: "idle", egress: ["github.com"], credentials: [API_RULE, GIT_RULE], credentialRefresh: GRANT }));
    const status = ok(await s.status());
    await runInDurableObject(s, async (inst: WorkspaceDO, state) => {
      const port = inst.port as FakeSandbox;
      expect(port.outbound?.refresh).toEqual(GRANT);
      expect(port.outbound?.rules.map((r) => r.expiresMs)).toEqual([T0 + HOUR, T0 + HOUR]);
      const stored = JSON.stringify([...(await state.storage.list()).entries()]);
      expect(stored).not.toContain(GRANT.grant);
      expect(stored).not.toContain(token(1));
      expect(JSON.stringify(port.env ?? {})).not.toContain(GRANT.grant);
    });
    expect(JSON.stringify(status)).not.toContain(GRANT.grant);
  });

  it("is dropped when no rule expires", async () => {
    const s = ws();
    const plain: CredentialRule = { ...API_RULE };
    delete plain.expiresMs;
    ok(await s.start({ image: IMG, mode: "idle", credentials: [plain], credentialRefresh: GRANT }));
    await runInDurableObject(s, (inst: WorkspaceDO) => {
      expect((inst.port as FakeSandbox).outbound?.refresh).toBeUndefined();
    });
  });

  it("refuses a malformed grant or expiry without echoing a value", async () => {
    const bad: [string, Record<string, unknown>][] = [
      ["grant not an object", { credentialRefresh: "x" }],
      ["short grant", { credentialRefresh: { ...GRANT, grant: "abc" } }],
      ["grant with a newline", { credentialRefresh: { ...GRANT, grant: `${GRANT.grant}\n` } }],
      ["no workspace", { credentialRefresh: { ...GRANT, workspaceId: "" } }],
      ["expiry not a number", { credentialRefresh: { ...GRANT, expiresMs: "soon" } }],
      ["rule expiry negative", { credentials: [{ ...API_RULE, expiresMs: -1 }] }],
      ["rule expiry on a secret", { credentials: [{ id: "a", host: "api.github.com", paths: ["/*"], header: "authorization", format: "{}", secret: "X", expiresMs: T0 }] }],
    ];
    for (const [what, extra] of bad) {
      const r = await ws().start({ image: IMG, mode: "idle", credentials: [API_RULE], ...extra } as never);
      expect(r.ok, what).toBe(false);
      if (!r.ok) {
        expect(r.error.code, what).toBe("invalid_argument");
        expect(r.error.message, what).not.toContain(GRANT.grant);
        expect(r.error.message, what).not.toContain(token(1));
      }
    }
  });

  it("reaches the real port's Egress props", async () => {
    const seen: EgressProps[] = [];
    const container = {
      running: false,
      images: { workspace: `registry.cloudflare.com/acct/ws@sha256:${"ab".repeat(32)}` },
      start() {
        this.running = true;
      },
      monitor: () => new Promise(() => undefined),
      exec: () => Promise.resolve({ output: () => Promise.resolve({ exitCode: 0, stdout: new Uint8Array(), stderr: new Uint8Array() }) }),
      destroy: async () => undefined,
      interceptOutboundHttp: async () => undefined,
      interceptOutboundHttps: async () => undefined,
      interceptAllOutboundHttp: async () => undefined,
    };
    const port = new CloudflareSandbox({
      container: container as unknown as Container,
      gateway: ((o: unknown) => ({ o })) as unknown as DirectoryBackupGatewayBinding,
      backupBinding: "BACKUPS",
      backupPrefix: "backups/",
      egress: (p) => {
        seen.push(p);
        return {} as Fetcher;
      },
      workspace: "org_acme:ws_1",
    });
    await port.start({ image: "workspace", instance: "standard-2", mode: "idle", outbound: { allow: ["github.com"], rules: [GIT_RULE], refresh: GRANT } });
    expect(seen).toEqual([{ workspace: "org_acme:ws_1", allow: ["github.com"], rules: [GIT_RULE], refresh: GRANT }]);
  });
});
