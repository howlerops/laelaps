// M4-014d: the credential check on what a workspace sends to GitHub. With no approval questions
// (M4-014a), an agent, or an instruction hidden in a repo, could commit a copied sign-in, a key
// or a private dotfile and push it, to a public repo too. The outbound handler runs outside the
// container, so the agent cannot switch this off: every push (git's receive-pack, its pack read
// object by object) and every body sent to the GitHub API is checked before it leaves, and one
// that holds a credential or such a file is refused with what was found (never the value).
//
// What it can't catch: a credential it has no pattern for, one split or encoded (base64 inside a
// file, compressed, encrypted), a file name it does not list, and anything sent to a host other
// than GitHub that the egress allowlist lets through.

import { inflateSync } from "node:zlib";

/** What a check found: the kind of credential or file, and where, for the refusal. */
export interface Finding {
  kind: string;
  where: string;
}

/** Bytes of pack data the check inflates before it refuses a push as too large to check. */
export const MAX_INFLATED = 64 * 1024 * 1024;

const PATTERNS: readonly [string, RegExp][] = [
  ["an Anthropic key or Claude sign-in", /sk-ant-[a-z]{2,8}[0-9]{0,3}-[A-Za-z0-9_-]{20,}/],
  ["an OpenAI key", /\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_-]{40,}/],
  ["a GitHub token", /\bgh[pousr]_[A-Za-z0-9]{30,}|\bgithub_pat_[A-Za-z0-9_]{30,}/],
  ["a sign-in token (JWT)", /\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}/],
  ["a private key", /-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----/],
  ["an AWS access key", /\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/],
];

const ENV_OK = new Set([".env.example", ".env.sample", ".env.template", ".env.defaults", ".env.dist"]);
const FILES = new Set([
  ".credentials.json",
  ".netrc",
  ".git-credentials",
  "oauth-token",
  "id_rsa",
  "id_dsa",
  "id_ecdsa",
  "id_ed25519",
]);
// `.sm` is where the runner writes files someone attached to a task (sidecar::bridge::files):
// never pushed, whoever committed them.
const DIRS = new Set([".teumi", ".sm"]);

/** The first credential pattern in `text`, or null. */
export function credentialIn(text: string, where: string): Finding | null {
  for (const [kind, re] of PATTERNS) if (re.test(text)) return { kind, where };
  return null;
}

/** Whether a file or directory name in a commit is one that holds sign-ins or secrets. */
export function privateName(name: string, isDir: boolean): string | null {
  if (isDir) return DIRS.has(name) ? `the ${name} folder` : null;
  if ((name === ".env" || name.startsWith(".env.")) && !ENV_OK.has(name)) return `a ${name} file`;
  return FILES.has(name) ? `a ${name} file` : null;
}

const latin1 = new TextDecoder("latin1");

/** Reads git pkt-lines up to the flush (`0000`); the offset after it, or -1 if malformed. */
function afterCommands(body: Uint8Array): number {
  let at = 0;
  while (at + 4 <= body.length) {
    const len = Number.parseInt(latin1.decode(body.subarray(at, at + 4)), 16);
    if (!Number.isFinite(len)) return -1;
    if (len === 0) return at + 4;
    if (len < 4) return -1;
    at += len;
  }
  return -1;
}

/** Tree entries: `<mode> <name>\0<20-byte id>`, repeated. */
function treeFinding(data: Uint8Array): Finding | null {
  let at = 0;
  while (at < data.length) {
    const space = data.indexOf(0x20, at);
    const nul = data.indexOf(0x00, space + 1);
    if (space < 0 || nul < 0) return null;
    const mode = latin1.decode(data.subarray(at, space));
    const name = new TextDecoder().decode(data.subarray(space + 1, nul));
    const what = privateName(name, mode === "40000");
    if (what) return { kind: what, where: "a commit's files" };
    at = nul + 21;
  }
  return null;
}

/**
 * Checks a receive-pack body: the ref commands, then the pack, each object inflated and read for
 * credentials (blobs, commits, tags and deltas' inserted bytes) and private names (trees).
 * Throws when the pack cannot be read, so the caller refuses it rather than let it through.
 */
export function checkReceivePack(body: Uint8Array): Finding | null {
  const start = afterCommands(body);
  if (start < 0) throw new Error("the push's commands could not be read");
  if (start === body.length) return null; // a delete-only push has no pack
  const pack = body.subarray(start);
  if (latin1.decode(pack.subarray(0, 4)) !== "PACK") throw new Error("the push has no pack");
  const view = new DataView(pack.buffer, pack.byteOffset, pack.byteLength);
  const count = view.getUint32(8);
  let at = 12;
  let inflated = 0;
  for (let i = 0; i < count; i++) {
    if (at >= pack.length) throw new Error("the pack ends early");
    let byte = pack[at++]!;
    const type = (byte >> 4) & 7;
    while (byte & 0x80) byte = pack[at++]!;
    if (type === 6) {
      // OFS_DELTA: a varint offset to its base.
      do byte = pack[at++]!;
      while (byte & 0x80);
    } else if (type === 7) {
      at += 20; // REF_DELTA: its base's id
    } else if (type < 1 || type > 4) {
      throw new Error("the pack has an object of an unknown type");
    }
    const r = inflateSync(pack.subarray(at), { info: true } as never) as unknown as {
      buffer: Uint8Array;
      engine: { bytesWritten: number };
    };
    at += r.engine.bytesWritten;
    inflated += r.buffer.length;
    if (inflated > MAX_INFLATED) throw new Error("the push is too large to check");
    const data = r.buffer;
    const found = type === 2 ? treeFinding(data) : credentialIn(latin1.decode(data), "a pushed file or commit");
    if (found) return found;
  }
  return null;
}

/** Checks a GitHub API body: the text itself, and any base64 `content` (the contents and blob APIs). */
export function checkApiBody(text: string): Finding | null {
  const plain = credentialIn(text, "a GitHub API request");
  if (plain) return plain;
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }
  const stack: unknown[] = [parsed];
  while (stack.length > 0) {
    const v = stack.pop();
    if (Array.isArray(v)) stack.push(...v);
    else if (v && typeof v === "object") {
      const o = v as Record<string, unknown>;
      if (typeof o["path"] === "string") {
        const name = o["path"].split("/").at(-1) ?? "";
        const what = privateName(name, false);
        if (what) return { kind: what, where: "a GitHub API request" };
      }
      if (typeof o["content"] === "string" && o["content"].length > 0) {
        try {
          const decoded = latin1.decode(Uint8Array.from(atob(o["content"].replace(/\s/g, "")), (c) => c.charCodeAt(0)));
          const found = credentialIn(decoded, "a file sent through the GitHub API");
          if (found) return found;
        } catch {
          // not base64: the text was checked above
        }
      }
      stack.push(...Object.values(o));
    }
  }
  return null;
}

/** Whether a request to `host` carries content to check. */
export function needsCheck(host: string, method: string, path: string): "pack" | "api" | null {
  if (method === "GET" || method === "HEAD" || method === "OPTIONS") return null;
  if (host === "github.com") return path.endsWith("/git-receive-pack") ? "pack" : null;
  if (host === "api.github.com" || host === "uploads.github.com") return "api";
  return null;
}

/** The refusal: git prints the body of a failed push, so it says what to do. */
export function refusalText(f: Finding | null, error?: string): string {
  const why = f
    ? `it contains ${f.kind} (in ${f.where})`
    : `Laelaps could not check it for credentials (${error ?? "unreadable"})`;
  return (
    `Laelaps refused this push to GitHub: ${why}. Remove it from the commits ` +
    `(for a file, also add it to .gitignore), then push again. Sign-ins, keys and private ` +
    `dotfiles like .env are never pushed from a Laelaps workspace.\n`
  );
}

/** One pkt-line (git's protocol framing): four hex digits of length, then the payload. */
function pkt(payload: Uint8Array): Uint8Array {
  const out = new Uint8Array(payload.length + 4);
  out.set(new TextEncoder().encode((payload.length + 4).toString(16).padStart(4, "0")));
  out.set(payload, 4);
  return out;
}

function concat(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

/** The longest reason a refusal carries, on one line. A side-band packet is 1000 bytes at most (header and band byte included), and a longer report is split across packets. */
const REASON_MAX = 600;

/**
 * git's own answer to a receive-pack that Laelaps refuses (Dec 29): `unpack ok`, then `ng <ref>
 * <reason>` for each ref, so git prints `! [remote rejected] … (reason)` and the runner's page
 * says why. A 403's text is never shown by git, only "the remote end hung up". `null` when the
 * push's commands cannot be read or it did not ask for a report: the caller answers 403 then.
 * `reason` must never hold a credential: it names only the kind of thing found and where.
 */
export function refusedPushAnswer(body: Uint8Array, reason: string): Response | null {
  const refs: string[] = [];
  let caps: string[] = [];
  let at = 0;
  for (;;) {
    if (at + 4 > body.length) return null;
    const len = Number.parseInt(latin1.decode(body.subarray(at, at + 4)), 16);
    if (!Number.isFinite(len) || (len !== 0 && len < 4) || at + len > body.length) return null;
    if (len === 0) break;
    const [line, extra] = latin1.decode(body.subarray(at + 4, at + len)).replace(/\n$/, "").split("\0");
    if (refs.length === 0) caps = (extra ?? "").split(" ");
    const ref = line!.split(" ")[2];
    if (!ref || /[\s\0]/.test(ref)) return null;
    refs.push(ref);
    at += len;
  }
  if (refs.length === 0 || !caps.some((c) => c === "report-status" || c === "report-status-v2")) return null;
  let why = reason.replace(/\s+/g, " ").trim();
  if (why.length > REASON_MAX) why = `${why.slice(0, REASON_MAX - 1)}…`;
  const enc = new TextEncoder();
  const report = concat([
    pkt(enc.encode("unpack ok\n")),
    ...refs.map((ref) => pkt(enc.encode(`ng ${ref} ${why}\n`))),
    enc.encode("0000"),
  ]);
  const band = caps.includes("side-band-64k") ? 65515 : caps.includes("side-band") ? 995 : 0;
  let out = report;
  if (band > 0) {
    const chunks: Uint8Array[] = [];
    for (let i = 0; i < report.length; i += band) {
      chunks.push(pkt(concat([new Uint8Array([1]), report.subarray(i, i + band)])));
    }
    out = concat([...chunks, enc.encode("0000")]);
  }
  return new Response(out, {
    status: 200,
    headers: { "content-type": "application/x-git-receive-pack-result", "cache-control": "no-cache" },
  });
}
