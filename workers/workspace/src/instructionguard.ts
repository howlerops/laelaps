// M4-014e: the push check for AGENTS.md and CLAUDE.md. These files steer every later task in a
// repo, so a change to one reaches GitHub only when the person said yes to that very content in
// Laelaps. Inside the workspace the task's own commit and the image's commit hook hold such a
// change back, but an agent can skip the hook (git commit --no-verify) or write the file with a
// shell command. This check runs in the outbound handler, outside the container, on every push:
//
// 1. The ref updates are read from the push (`<old> <new> <ref>`).
// 2. For each new commit, the workspace's container lists the instruction files in its tree
//    (`git ls-tree -r`, run by the Workspace DO as root in the clone that has the commit) and
//    the runner's list of approved contents (`<absolute path> <git blob id>`, `-` for a delete).
// 3. A file whose content GitHub already has (the same blob id anywhere in the repo, so the push
//    brings no new words for it) passes, and so does one whose content is approved.
// 4. A file the branch had on GitHub that the push removes needs an approved delete.
// Anything else refuses the push, with the file's name.
//
// What it can't catch: an agent that forges git objects so that its clone lists other contents
// than it sends (GitHub refuses most such pushes, since object ids are content hashes); a file
// given the exact words of another file already in the repo; and the delete of a file on a new
// branch (it is held back in the workspace, not at the push).

/** One ref update of a push. A zero id is a branch made (`old`) or deleted (`new`). */
export interface RefUpdate {
  old: string;
  new: string;
  ref: string;
}

/** One instruction file in a tree: its path from the repo's top and its git blob id. */
export interface InstructionFile {
  path: string;
  blob: string;
}

/** What the container answered for one commit: the clone it is in, its files, the approvals. */
export interface TreeAnswer {
  dir: string | null;
  files: InstructionFile[];
  approvals: string[];
}

export const ZERO = "0000000000000000000000000000000000000000";
const SHA = /^[0-9a-f]{40}$/;
const NAME = /(^|\/)(agents|claude)\.md$/i;

/** Whether `path`'s file name is AGENTS.md or CLAUDE.md, in any case. */
export function isInstructionPath(path: string): boolean {
  return NAME.test(path);
}

const latin1 = new TextDecoder("latin1");

/** The ref updates of a receive-pack body (its pkt-lines up to the flush). */
export function refUpdates(body: Uint8Array): RefUpdate[] {
  const out: RefUpdate[] = [];
  let at = 0;
  while (at + 4 <= body.length) {
    const len = Number.parseInt(latin1.decode(body.subarray(at, at + 4)), 16);
    if (!Number.isFinite(len) || len === 0 || len < 4) break;
    const line = latin1.decode(body.subarray(at + 4, at + len)).split("\0")[0]!.trim();
    const [old, next, ref] = line.split(" ");
    if (old && next && ref && SHA.test(old) && SHA.test(next)) out.push({ old, new: next, ref });
    at += len;
  }
  return out;
}

/** The script the DO runs in the container for commit `$1`. Prints `DIR`, files, `APPROVALS`. */
export const TREE_SCRIPT = [
  'new="$1"',
  "export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null",
  "for d in /workspace /workspace/*; do",
  '  [ -d "$d/.git" ] || continue',
  `  if git --git-dir="$d/.git" -c safe.directory='*' cat-file -e "$new^{commit}" 2>/dev/null; then`,
  '    echo "DIR $d"',
  `    git --git-dir="$d/.git" -c safe.directory='*' -c core.quotepath=false ls-tree -r "$new" | grep -iE '(^|/)(agents|claude)\\.md$' || true`,
  "    break",
  "  fi",
  "done",
  "echo APPROVALS",
  "cat /var/lib/laelaps/instruction-approvals 2>/dev/null || true",
].join("\n");

/** Reads the script's output. */
export function parseTree(out: string): TreeAnswer {
  const answer: TreeAnswer = { dir: null, files: [], approvals: [] };
  let approvals = false;
  for (const line of out.split("\n")) {
    if (line === "APPROVALS") {
      approvals = true;
      continue;
    }
    if (approvals) {
      if (line.trim()) answer.approvals.push(line.trimEnd());
    } else if (line.startsWith("DIR ")) answer.dir = line.slice(4);
    else {
      // `<mode> blob <id>\t<path>`
      const m = /^\d+ blob ([0-9a-f]{40})\t(.+)$/.exec(line);
      if (m && isInstructionPath(m[2]!)) answer.files.push({ blob: m[1]!, path: m[2]! });
    }
  }
  return answer;
}

/** The instruction files of a GitHub tree answer (`GET /repos/o/r/git/trees/<x>?recursive=1`). */
export function filesOfGithubTree(json: unknown): { files: Map<string, string>; truncated: boolean } {
  const files = new Map<string, string>();
  const o = (json ?? {}) as { tree?: unknown; truncated?: unknown };
  for (const e of Array.isArray(o.tree) ? o.tree : []) {
    const entry = e as { path?: unknown; type?: unknown; sha?: unknown };
    if (entry.type === "blob" && typeof entry.path === "string" && typeof entry.sha === "string" && isInstructionPath(entry.path))
      files.set(entry.path, entry.sha);
  }
  return { files, truncated: o.truncated === true };
}

/** Whether `approvals` lists `blob` (or `-`, a delete) for `path` in the clone at `dir`. */
export function approvedContent(approvals: string[], dir: string, path: string, blob: string): boolean {
  return approvals.includes(`${dir.replace(/\/$/, "")}/${path} ${blob}`);
}

/** The owner and repo of a push's path (`/<owner>/<repo>[.git]/git-receive-pack`). */
export function repoOfPush(path: string): { owner: string; repo: string } | null {
  const m = /^\/([^/]+)\/([^/]+?)(?:\.git)?\/git-receive-pack$/.exec(path);
  return m ? { owner: m[1]!, repo: m[2]! } : null;
}

/** What the check needs from around it. */
export interface InstructionDeps {
  /** Runs [`TREE_SCRIPT`] in the workspace's container for `sha`; its output. */
  tree(sha: string): Promise<string>;
  /** A GitHub API GET (`/repos/...`), with the workspace's credential; its JSON or null on 404. */
  github(path: string): Promise<unknown>;
}

/** The refusal git prints. */
export function instructionRefusal(paths: string[]): string {
  const list = paths.join(", ");
  return (
    `Laelaps refused this push to GitHub: it changes ${list}, and the workspace's owner hasn't ` +
    `approved that change. These files guide every later task in the repo, so a change to one ` +
    `needs their yes in Laelaps (a file edit asks them). Undo it in the commits, then push again.\n`
  );
}

/**
 * Checks a push. Returns the refusal text, or null to let it through. Throws when it cannot
 * check, so the caller refuses the push rather than let it through.
 */
export async function checkInstructionPush(path: string, body: Uint8Array, deps: InstructionDeps): Promise<string | null> {
  const where = repoOfPush(path);
  if (!where) return null;
  const updates = refUpdates(body).filter((u) => u.new !== ZERO);
  if (updates.length === 0) return null;
  const repo = `/repos/${encodeURIComponent(where.owner)}/${encodeURIComponent(where.repo)}`;
  const known = new Map<string, boolean>();
  const onGithub = async (blob: string): Promise<boolean> => {
    if (!known.has(blob)) known.set(blob, (await deps.github(`${repo}/git/blobs/${blob}`)) !== null);
    return known.get(blob)!;
  };
  const found = new Set<string>();
  for (const u of updates) {
    const answer = parseTree(await deps.tree(u.new));
    if (answer.dir === null) throw new Error("the pushed commit is in no clone of this workspace");
    const dir = answer.dir;
    // What the branch held on GitHub, for a branch that exists there.
    let before = new Map<string, string>();
    let deletes = false;
    if (u.old !== ZERO) {
      const tree = await deps.github(`${repo}/git/trees/${u.old}?recursive=1`);
      if (tree !== null) {
        const read = filesOfGithubTree(tree);
        before = read.files;
        deletes = !read.truncated;
      }
    }
    for (const f of answer.files) {
      if (before.get(f.path) === f.blob) continue;
      if (approvedContent(answer.approvals, dir, f.path, f.blob)) continue;
      if (await onGithub(f.blob)) continue;
      found.add(f.path);
    }
    if (deletes) {
      const now = new Set(answer.files.map((f) => f.path));
      for (const p of before.keys()) if (!now.has(p) && !approvedContent(answer.approvals, dir, p, "-")) found.add(p);
    }
  }
  return found.size > 0 ? instructionRefusal([...found]) : null;
}

/**
 * A GitHub API write that changes AGENTS.md or CLAUDE.md, which no yes in Laelaps covers (the
 * person approves a file edit in the workspace, then its push): the contents API on such a path,
 * or a git data tree with such an entry. Returns the refusal text, or null.
 */
export function instructionApiWrite(method: string, path: string, body: string): string | null {
  if (method === "GET" || method === "HEAD") return null;
  const contents = /^\/repos\/[^/]+\/[^/]+\/contents\/(.+)$/.exec(path);
  if (contents && isInstructionPath(decodeURIComponent(contents[1]!))) return instructionRefusal([decodeURIComponent(contents[1]!)]);
  if (/^\/repos\/[^/]+\/[^/]+\/git\/trees$/.test(path)) {
    try {
      const tree = (JSON.parse(body) as { tree?: unknown }).tree;
      const hit = (Array.isArray(tree) ? tree : []).find(
        (e) => typeof (e as { path?: unknown }).path === "string" && isInstructionPath((e as { path: string }).path),
      ) as { path: string } | undefined;
      if (hit) return instructionRefusal([hit.path]);
    } catch {
      return null;
    }
  }
  return null;
}
