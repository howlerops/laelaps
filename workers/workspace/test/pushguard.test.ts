// M4-014d: the credential check on pushes and GitHub API bodies, on real git packs (fixtures made
// by test/make-packs.sh with a made-up token) and through the outbound handler.

import { describe, expect, it } from "vitest";
import { handleEgress, type EgressLog, type EgressProps } from "../src/outbound";
import { checkApiBody, checkReceivePack, credentialIn, needsCheck, privateName, refusedPushAnswer } from "../src/pushguard";
import { CLEAN, ENV, LEAK, NESTED, OFS, RENAMED, THIN } from "./fixtures-packs";
import { refusalOf } from "./gitreport";

const bytes = (b64: string) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
const FAKE_OAT = "sk-" + "ant-" + "oat01-" + "FAKE".repeat(12);
const FAKE_GH = "gh" + "p_" + "FAKE".repeat(9);

describe("checkReceivePack on real packs", () => {
  it("lets an ordinary push through, .gitignore, .github and .claude/settings.json included", () => {
    expect(checkReceivePack(bytes(CLEAN))).toBeNull();
  });
  it("finds a token in a new file", () => {
    expect(checkReceivePack(bytes(LEAK))?.kind).toBe("an Anthropic key or Claude sign-in");
  });
  it("finds a .env file by its name", () => {
    expect(checkReceivePack(bytes(ENV))?.kind).toBe("a .env file");
  });
  it("finds a token a thin pack's REF_DELTA inserts into an existing file", () => {
    expect(checkReceivePack(bytes(THIN))?.kind).toBe("an Anthropic key or Claude sign-in");
  });
  it("finds a token in a pack with OFS_DELTA objects", () => {
    expect(checkReceivePack(bytes(OFS))?.kind).toBe("an Anthropic key or Claude sign-in");
  });
  it("finds a private file four new folders deep", () => {
    expect(checkReceivePack(bytes(NESTED))?.kind).toBe("a .netrc file");
  });
  it("finds a private file in a folder moved into new folders", () => {
    expect(checkReceivePack(bytes(RENAMED))?.kind).toBe("a .env.local file");
  });
  it("lets a delete-only push (commands, no pack) through", () => {
    const line = "a".repeat(40) + " " + "0".repeat(40) + " refs/heads/x\n";
    const body = new TextEncoder().encode((line.length + 4).toString(16).padStart(4, "0") + line + "0000");
    expect(checkReceivePack(body)).toBeNull();
  });
  it("throws on a body that is not a push, so it is refused", () => {
    expect(() => checkReceivePack(new TextEncoder().encode("zzzzhello"))).toThrow();
    const cut = bytes(LEAK).subarray(0, 200);
    expect(() => checkReceivePack(cut)).toThrow();
  });
});

describe("patterns and names", () => {
  it("knows the sign-ins and keys a workspace holds", () => {
    expect(credentialIn(`x ${FAKE_OAT} y`, "t")).not.toBeNull();
    expect(credentialIn(FAKE_GH, "t")).not.toBeNull();
    expect(credentialIn("-----BEGIN OPENSSH PRIVATE KEY-----", "t")).not.toBeNull();
    expect(credentialIn("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpM", "t")).not.toBeNull();
    expect(credentialIn("the sk-ant prefix alone, and sk-short", "t")).toBeNull();
  });
  it("refuses private files and lets ordinary dotfiles through", () => {
    for (const n of [".env", ".env.local", ".env.production", ".credentials.json", ".netrc", "id_ed25519", "oauth-token"])
      expect(privateName(n, false), n).not.toBeNull();
    expect(privateName(".teumi", true)).not.toBeNull();
    // Attached files live in .sm (never pushed); a file named .sm is not that folder.
    expect(privateName(".sm", true)).toBe("the .sm folder");
    expect(privateName(".sm", false)).toBeNull();
    for (const n of [".gitignore", ".env.example", ".env.sample", ".npmrc", "id_ed25519.pub", ".editorconfig"])
      expect(privateName(n, false), n).toBeNull();
    for (const n of [".github", ".claude", ".vscode"]) expect(privateName(n, true), n).toBeNull();
  });
  it("checks the GitHub API's base64 file content and paths", () => {
    expect(checkApiBody(JSON.stringify({ message: "m", content: btoa(`k=${FAKE_OAT}`) }))).not.toBeNull();
    expect(checkApiBody(JSON.stringify({ body: `here ${FAKE_GH}` }))).not.toBeNull();
    expect(checkApiBody(JSON.stringify({ tree: [{ path: "app/.env", mode: "100644" }] }))?.kind).toBe("a .env file");
    expect(checkApiBody(JSON.stringify({ title: "Fix the flaky test", body: "Done." }))).toBeNull();
  });
  it("checks pushes and API writes, not reads", () => {
    expect(needsCheck("github.com", "POST", "/acme/app.git/git-receive-pack")).toBe("pack");
    expect(needsCheck("github.com", "POST", "/acme/app.git/git-upload-pack")).toBeNull();
    expect(needsCheck("api.github.com", "POST", "/repos/acme/app/pulls")).toBe("api");
    expect(needsCheck("api.github.com", "GET", "/repos/acme/app")).toBeNull();
    expect(needsCheck("api.anthropic.com", "POST", "/v1/messages")).toBeNull();
  });
});

describe("the outbound handler refuses before anything leaves", () => {
  const props = (pushCheck?: boolean): EgressProps => ({
    workspace: "org_acme:ws_1",
    allow: ["github.com", "api.github.com"],
    rules: [],
    ...(pushCheck === undefined ? {} : { pushCheck }),
  });
  async function run(request: Request, p: EgressProps) {
    const sent: Request[] = [];
    const logs: EgressLog[] = [];
    const response = await handleEgress(request, p, {
      fetch: async (r) => {
        sent.push(r);
        return new Response("upstream", { status: 200 });
      },
      secret: async () => null,
      log: (e) => logs.push(e),
    });
    return { response, sent, logs };
  }
  const push = (b64: string) =>
    new Request("https://github.com/acme/app.git/git-receive-pack", {
      method: "POST",
      headers: { "content-type": "application/x-git-receive-pack-request" },
      body: bytes(b64),
    });

  it("refuses a push with a token, says why in git's own report, and logs no value", async () => {
    const { response, sent, logs } = await run(push(LEAK), props());
    // Dec 29: git never shows a 403's text, so the refusal is git's `ng` line.
    expect(response.status).toBe(200);
    expect(response.headers.get("content-type")).toBe("application/x-git-receive-pack-result");
    expect(sent).toHaveLength(0);
    const text = (await refusalOf(response))!;
    expect(text).toMatch(/^Laelaps refused this push to GitHub: it contains an Anthropic key or Claude sign-in/);
    expect(text).not.toContain("\n");
    expect(text).toContain("an Anthropic key or Claude sign-in");
    expect(text).not.toContain("FAKE");
    expect(logs).toEqual([
      expect.objectContaining({ event: "egress_denied", reason: "credential_in_push", found: "an Anthropic key or Claude sign-in" }),
    ]);
    expect(JSON.stringify(logs)).not.toContain("FAKE");
  });
  it("forwards a clean push with its body whole", async () => {
    const { response, sent } = await run(push(CLEAN), props());
    expect(response.status).toBe(200);
    expect(new Uint8Array(await sent[0]!.arrayBuffer())).toEqual(bytes(CLEAN));
  });
  it("refuses an API write with a token", async () => {
    const r = new Request("https://api.github.com/repos/acme/app/issues", { method: "POST", body: JSON.stringify({ title: "t", body: FAKE_GH }) });
    const { response, sent } = await run(r, props());
    expect(response.status).toBe(403);
    expect(sent).toHaveLength(0);
  });
  it("refuses a push it cannot read", async () => {
    const r = new Request("https://github.com/acme/app.git/git-receive-pack", { method: "POST", body: "zzzznot a push" });
    const { response, logs } = await run(r, props());
    expect(response.status).toBe(403);
    expect(logs[0]?.reason).toBe("push_unreadable");
  });
  it("lets everything through when the check is off for the workspace", async () => {
    const { response, sent } = await run(push(LEAK), props(false));
    expect(response.status).toBe(200);
    expect(sent).toHaveLength(1);
  });
});

describe("refusedPushAnswer (Dec 29)", () => {
  const enc = new TextEncoder();
  const pkt = (s: string) => (s.length + 4).toString(16).padStart(4, "0") + s;
  const commands = (caps: string, refs: string[]) =>
    enc.encode(refs.map((r, i) => pkt(`${"a".repeat(40)} ${"b".repeat(40)} ${r}${i === 0 ? `\0 ${caps}` : ""}\n`)).join("") + "0000PACK");

  it("refuses each ref in git's own words, in side-band 1 when asked, on one line", async () => {
    const r = refusedPushAnswer(commands("report-status side-band-64k", ["refs/heads/a", "refs/heads/b"]), "Laelaps refused it.\nTwo lines.\n")!;
    expect(r.status).toBe(200);
    expect(await refusalOf(r)).toBe("Laelaps refused it. Two lines.\nLaelaps refused it. Two lines.");
  });
  it("keeps to side-band's 1000 bytes and works with no side band", async () => {
    const long = "x ".repeat(2000);
    const small = refusedPushAnswer(commands("report-status side-band", ["refs/heads/a"]), long)!;
    const bytes = new Uint8Array(await small.clone().arrayBuffer());
    expect(Number.parseInt(new TextDecoder().decode(bytes.subarray(0, 4)), 16)).toBeLessThanOrEqual(1000);
    expect((await refusalOf(small))!.endsWith("…")).toBe(true);
    const plain = refusedPushAnswer(commands("report-status", ["refs/heads/a"]), "no.")!;
    expect(await refusalOf(plain)).toBe("no.");
  });
  it("gives the caller a 403 when the push asked for no report or cannot be read", () => {
    expect(refusedPushAnswer(commands("side-band-64k", ["refs/heads/a"]), "no.")).toBeNull();
    expect(refusedPushAnswer(enc.encode("zzzznot a push"), "no.")).toBeNull();
    expect(refusedPushAnswer(enc.encode("0000"), "no.")).toBeNull();
  });
});
