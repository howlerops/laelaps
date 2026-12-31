// M4-014e: the push check for AGENTS.md and CLAUDE.md, on its own and through the outbound
// handler, with a fake container answer and a fake GitHub.

import { describe, expect, it } from "vitest";
import { checkInstructionPush, instructionApiWrite, parseTree, refUpdates, repoOfPush, ZERO } from "../src/instructionguard";
import { handleEgress, type EgressLog, type EgressProps } from "../src/outbound";
import { CLEAN } from "./fixtures-packs";
import { refusalOf } from "./gitreport";

const bytes = (b64: string) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
const NEW = "1".repeat(40);
const OLD = "2".repeat(40);
const A = "a".repeat(40);
const B = "b".repeat(40);
const pkt = (line: string) => (line.length + 4).toString(16).padStart(4, "0") + line;
const commands = (old: string, next: string) => new TextEncoder().encode(pkt(`${old} ${next} refs/heads/sm/fix\0report-status\n`) + "0000");
const tree = (files: [string, string][], approvals: string[] = [], dir = "/workspace/app") =>
  [`DIR ${dir}`, ...files.map(([blob, path]) => `100644 blob ${blob}\t${path}`), "APPROVALS", ...approvals, ""].join("\n");

/** A GitHub with `blobs` and, for `OLD`, a tree holding `before`. */
function github(blobs: string[], before: [string, string][] = []) {
  const asked: string[] = [];
  const get = async (path: string): Promise<unknown> => {
    asked.push(path);
    const blob = /\/git\/blobs\/([0-9a-f]{40})$/.exec(path);
    if (blob) return blobs.includes(blob[1]!) ? { sha: blob[1] } : null;
    if (path.includes(`/git/trees/${OLD}`)) return { tree: before.map(([sha, p]) => ({ path: p, type: "blob", sha })), truncated: false };
    return null;
  };
  return { get, asked };
}

describe("reading a push", () => {
  it("reads its ref updates and the repo", () => {
    expect(refUpdates(commands(ZERO, NEW))).toEqual([{ old: ZERO, new: NEW, ref: "refs/heads/sm/fix" }]);
    expect(repoOfPush("/acme/app.git/git-receive-pack")).toEqual({ owner: "acme", repo: "app" });
  });
  it("reads the container's answer", () => {
    const answer = parseTree(tree([[A, "AGENTS.md"], [B, "docs/claude.md"]], ["/workspace/app/AGENTS.md " + A]));
    expect(answer.dir).toBe("/workspace/app");
    expect(answer.files).toEqual([{ blob: A, path: "AGENTS.md" }, { blob: B, path: "docs/claude.md" }]);
    expect(answer.approvals).toEqual(["/workspace/app/AGENTS.md " + A]);
  });
});

describe("checkInstructionPush", () => {
  const run = (body: Uint8Array, answer: string, gh: ReturnType<typeof github>) =>
    checkInstructionPush("/acme/app.git/git-receive-pack", body, { tree: async () => answer, github: gh.get });

  it("refuses new words for AGENTS.md that nobody approved", async () => {
    const refusal = await run(commands(ZERO, NEW), tree([[A, "AGENTS.md"]]), github([]));
    expect(refusal).toContain("it changes AGENTS.md");
  });
  it("lets through the content the person approved", async () => {
    expect(await run(commands(ZERO, NEW), tree([[A, "AGENTS.md"]], [`/workspace/app/AGENTS.md ${A}`]), github([]))).toBeNull();
  });
  it("refuses a change after the approved one: a yes covers that content only", async () => {
    const refusal = await run(commands(ZERO, NEW), tree([[B, "AGENTS.md"]], [`/workspace/app/AGENTS.md ${A}`]), github([]));
    expect(refusal).toContain("AGENTS.md");
  });
  it("lets through a file GitHub already has, unchanged", async () => {
    expect(await run(commands(ZERO, NEW), tree([[A, "CLAUDE.md"]]), github([A]))).toBeNull();
  });
  it("refuses a delete of the branch's AGENTS.md unless it was approved", async () => {
    expect(await run(commands(OLD, NEW), tree([]), github([], [[A, "AGENTS.md"]]))).toContain("AGENTS.md");
    expect(await run(commands(OLD, NEW), tree([], ["/workspace/app/AGENTS.md -"]), github([], [[A, "AGENTS.md"]]))).toBeNull();
  });
  it("throws when the commit is in no clone, so the push is refused", async () => {
    await expect(run(commands(ZERO, NEW), "APPROVALS\n", github([]))).rejects.toThrow();
  });
  it("leaves a branch delete alone", async () => {
    expect(await run(commands(OLD, ZERO), "", github([]))).toBeNull();
  });
});

describe("through the outbound handler", () => {
  const props = (pushCheck?: boolean): EgressProps => ({
    workspace: "org_acme:ws_1",
    allow: ["github.com", "api.github.com"],
    rules: [],
    ...(pushCheck === undefined ? {} : { pushCheck }),
  });
  async function run(answer: string, p: EgressProps, blobs: string[] = []) {
    const sent: Request[] = [];
    const logs: EgressLog[] = [];
    const response = await handleEgress(
      new Request("https://github.com/acme/app.git/git-receive-pack", { method: "POST", body: bytes(CLEAN) }),
      p,
      {
        fetch: async (r) => {
          const url = new URL(r.url);
          if (url.hostname === "api.github.com") {
            const blob = /\/git\/blobs\/([0-9a-f]{40})$/.exec(url.pathname);
            return blob && blobs.includes(blob[1]!) ? Response.json({ sha: blob[1] }) : new Response("{}", { status: 404 });
          }
          sent.push(r);
          return new Response("upstream", { status: 200 });
        },
        secret: async () => null,
        log: (e) => logs.push(e),
        instructionTree: async () => answer,
      },
    );
    return { response, sent, logs };
  }

  it("refuses an unapproved AGENTS.md push and sends nothing on", async () => {
    const { response, sent, logs } = await run(tree([[A, "AGENTS.md"]]), props());
    expect(await refusalOf(response)).toContain("hasn't approved that change");
    expect(sent).toHaveLength(0);
    expect(logs).toEqual([expect.objectContaining({ reason: "instruction_unapproved" })]);
  });
  it("still checks with the credential check switched off", async () => {
    const { response } = await run(tree([[A, "AGENTS.md"]]), props(false));
    expect(await refusalOf(response)).toContain("hasn't approved that change");
  });
  it("lets an approved push through, body whole", async () => {
    const { response, sent } = await run(tree([[A, "AGENTS.md"]], [`/workspace/app/AGENTS.md ${A}`]), props());
    expect(response.status).toBe(200);
    expect(new Uint8Array(await sent[0]!.arrayBuffer())).toEqual(bytes(CLEAN));
  });
  it("refuses when the container can't say what the push holds", async () => {
    const { response } = await run("APPROVALS\n", props());
    expect(await refusalOf(response)).toContain("could not check");
  });
});

describe("GitHub API writes", () => {
  it("refuses a contents write or a git tree with AGENTS.md, and leaves others alone", () => {
    expect(instructionApiWrite("PUT", "/repos/acme/app/contents/docs/AGENTS.md", "{}")).toContain("docs/AGENTS.md");
    expect(instructionApiWrite("POST", "/repos/acme/app/git/trees", JSON.stringify({ tree: [{ path: "CLAUDE.md", mode: "100644", type: "blob", sha: "x" }] }))).toContain("CLAUDE.md");
    expect(instructionApiWrite("PUT", "/repos/acme/app/contents/README.md", "{}")).toBeNull();
    expect(instructionApiWrite("POST", "/repos/acme/app/pulls", "{}")).toBeNull();
  });
});
