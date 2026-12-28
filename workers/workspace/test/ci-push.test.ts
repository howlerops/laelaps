// M1A-017f: a push the workspace's owner allowed a CI change for. Before a push to github.com the
// outbound handler asks the hub for a token that may change CI files (`pushToken`); the hub gives
// one only where the repo's switch is off and the owner said yes within the hour. It is used for
// that push alone and never kept; with none, the push goes with the usual token. Every token here
// is an obviously fake value.

import { describe, expect, it } from "vitest";
import { FreshTokens, handleEgress, pushRepo, type EgressLog, type EgressProps } from "../src/outbound";
import type { CredentialRule, RefreshGrant } from "../src/types";

const T0 = 1_800_000_000_000;
const HOUR = 60 * 60 * 1000;
const token = (tag: string) => "gh" + "s_" + "TESTONLY".repeat(3) + tag;
const GRANT: RefreshGrant = { orgId: "org_acme", workspaceId: "ws_1", expiresMs: T0 + 12 * HOUR, grant: "g".repeat(43) };
const GIT_RULE: CredentialRule = {
  id: "github-git-1",
  host: "github.com",
  paths: ["/acme/app.git/*", "/acme/app/*"],
  header: "authorization",
  format: "Bearer {}",
  value: token("usual"),
  expiresMs: T0 + HOUR,
};
const PROPS: EgressProps = { workspace: "org_acme:ws_1", allow: ["github.com"], rules: [GIT_RULE], refresh: GRANT, pushCheck: false };

async function push(path: string, widened: string | null, method = "POST") {
  const asked: string[] = [];
  const sent: Request[] = [];
  const logs: EgressLog[] = [];
  await handleEgress(new Request(`https://github.com${path}`, { method }), PROPS, {
    fetch: async (r) => {
      sent.push(r);
      return new Response("ok");
    },
    secret: async () => null,
    log: (e) => logs.push(e),
    fresh: new FreshTokens(),
    now: () => T0,
    pushToken: async (g, repo) => {
      expect(g).toEqual(GRANT);
      asked.push(repo);
      return widened;
    },
  });
  return { asked, auth: sent[0]?.headers.get("authorization") ?? null, logs };
}

describe("pushRepo", () => {
  it("names the repo of a git push to github.com and nothing else", () => {
    expect(pushRepo("github.com", "/acme/app.git/git-receive-pack")).toBe("acme/app");
    expect(pushRepo("github.com", "/acme/my.repo/git-receive-pack")).toBe("acme/my.repo");
    expect(pushRepo("github.com", "/acme/app.git/git-upload-pack")).toBe(null);
    expect(pushRepo("github.com", "/acme/app.git/info/refs")).toBe(null);
    expect(pushRepo("api.github.com", "/acme/app.git/git-receive-pack")).toBe(null);
    expect(pushRepo("github.com", "/acme/../x/git-receive-pack")).toBe(null);
  });
});

describe("handleEgress: a push the owner allowed a CI change for", () => {
  it("goes with the hub's token that may change CI files, for that push alone", async () => {
    const first = await push("/acme/app.git/git-receive-pack", token("ci"));
    expect(first.asked).toEqual(["acme/app"]);
    expect(first.auth).toBe(`Bearer ${token("ci")}`);
    expect(first.logs.map((l) => l.event)).toContain("egress_ci_push");
    expect(JSON.stringify(first.logs)).not.toContain(token("ci"));
  });

  it("goes with the usual token when the hub gives none", async () => {
    const r = await push("/acme/app.git/git-receive-pack", null);
    expect(r.asked).toEqual(["acme/app"]);
    expect(r.auth).toBe(`Bearer ${token("usual")}`);
    expect(r.logs.map((l) => l.event)).not.toContain("egress_ci_push");
  });

  it("never asks for a fetch, only for a push", async () => {
    const r = await push("/acme/app.git/git-upload-pack", token("ci"));
    expect(r.asked).toEqual([]);
    expect(r.auth).toBe(`Bearer ${token("usual")}`);
  });
});
