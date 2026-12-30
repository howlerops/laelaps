// M4-008c: a new workspace starts with a copy of its owner's Claude login, Sprite-style. Only the
// setup token file moves, from the source's container or sleep backup into the new container,
// through this Worker's R2 bucket. Only backup handles cross between objects; nothing is logged.

import { env, runInDurableObject } from "cloudflare:test";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EXPORT_SCRIPT, IMPORT_SCRIPT, WorkspaceCore, type KvStore, type LoginSource } from "../src/core";
import { FakeSandbox } from "../src/fake";
import type { Env, WorkspaceDO } from "../src/index";
import {
  HARNESS_AGENT_DIRS,
  HARNESS_CLAUDE_DIR,
  HARNESS_DRIVEN_CLAUDE_DIR,
  HARNESS_TOKEN_FILE,
  LOGIN_EXPORT_DIR,
  LOGIN_IMPORT_DIR,
  LOGIN_MISSING_CLEAR_SCRIPT,
  LOGIN_MISSING_SET_SCRIPT,
  type BackupHandle,
  type Result,
} from "../src/types";

declare module "cloudflare:test" {
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type
  interface ProvidedEnv extends Env {}
}

function ok<T>(r: Result<T>): T {
  if (!r.ok) throw new Error(`expected ok, got ${r.error.code}: ${r.error.message}`);
  return r.value;
}

function err<T>(r: Result<T>): { code: string; message: string } {
  if (r.ok) throw new Error("expected an error, got ok");
  return r.error;
}

const IMG = "registry.cloudflare.com/acct/workspace:1";

function store(): KvStore {
  const data = new Map<string, unknown>();
  return {
    get: async <T>(k: string) => data.get(k) as T | undefined,
    put: async <T>(k: string, v: T) => {
      data.set(k, structuredClone(v));
    },
  };
}

/** Two workspaces of one org sharing a bucket, the new one able to ask the source. */
function pair(sourceName = "org_a:ws_src", targetName = "org_a:ws_new") {
  const bucket = new Map<string, BackupHandle>();
  const clock = { now: 1_000_000 };
  const sourcePort = new FakeSandbox(bucket);
  const source = new WorkspaceCore(sourcePort, store(), () => clock.now, { setAlarm: async () => undefined });
  const asked: string[] = [];
  const logins: LoginSource = {
    self: targetName,
    filesFrom: async () => ({ ok: false, error: { code: "invalid_state", message: "no files" } }),
    exportFrom: async (name) => {
      asked.push(name);
      return source.exportLogin({});
    },
  };
  const targetPort = new FakeSandbox(bucket);
  const target = new WorkspaceCore(targetPort, store(), () => clock.now, undefined, logins);
  return { bucket, clock, source, sourcePort, target, targetPort, asked, sourceName };
}

let logs: ReturnType<typeof vi.spyOn>[] = [];
beforeEach(() => {
  logs = (["log", "info", "warn", "error", "debug"] as const).map((m) => vi.spyOn(console, m));
});
afterEach(() => {
  for (const l of logs) {
    // The copy never logs anything.
    expect(l).not.toHaveBeenCalled();
    l.mockRestore();
  }
});

describe("exportLogin", () => {
  it("while running: stages only the token file, backs that up and unstages it", async () => {
    const { source, sourcePort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    sourcePort.calls.length = 0;
    const out = ok(await source.exportLogin({}));
    expect(out.temporary).toBe(true);
    expect(out.handle.dir).toBe(LOGIN_EXPORT_DIR);
    expect(sourcePort.scripts).toEqual([EXPORT_SCRIPT]);
    expect(EXPORT_SCRIPT).toContain(`cp -p ${HARNESS_TOKEN_FILE} ${LOGIN_EXPORT_DIR}/oauth-token`);
    expect(EXPORT_SCRIPT).not.toContain(".credentials.json");
    expect(sourcePort.calls).toEqual(["exec", "exec", "backup", "exec"]);
  });

  it("refuses a source without a token, and a stopped one", async () => {
    const { source } = pair();
    expect(err(await source.exportLogin({})).message).toMatch(/stopped/);
    ok(await source.start({ image: IMG }));
    const none = err(await source.exportLogin({}));
    expect(none.code).toBe("invalid_state");
    expect(none.message).toMatch(/setup-token/);
  });

  it("while asleep: its own sleep backup of the config dir, which the copier must keep", async () => {
    const { source, sourcePort, clock } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    clock.now += 30_000;
    await source.onAlarm();
    expect(ok(await source.status()).asleep).toBe(true);
    expect(ok(await source.loginStatus({}))).toMatchObject({ present: true });
    const out = ok(await source.exportLogin({}));
    expect(out).toMatchObject({ temporary: false, handle: { dir: HARNESS_CLAUDE_DIR } });
  });

  it("never carries the other agents' sign-ins: only the Claude token file moves (M4-009a)", async () => {
    // Codex, omp and Teumi keep their ChatGPT sign-ins in their own dirs, which the sleep backup
    // holds; a copy takes the Claude Code config dir's backup alone, and the scripts name no
    // other dir. A ChatGPT session is only ever borrowed, without its refresh token (M4-009b,
    // borrow.test.ts), never copied.
    for (const dir of HARNESS_AGENT_DIRS) {
      expect(EXPORT_SCRIPT).not.toContain(dir);
      expect(IMPORT_SCRIPT).not.toContain(dir);
    }
    expect(EXPORT_SCRIPT).not.toMatch(/codex|\.omp|teumi/);
    expect(IMPORT_SCRIPT).not.toMatch(/codex|\.omp|teumi/);
    // Nor the driven claude agent's sessions (M1A-017a), which only the sleep backup keeps.
    expect(EXPORT_SCRIPT).not.toContain(HARNESS_DRIVEN_CLAUDE_DIR);
    expect(IMPORT_SCRIPT).not.toContain(HARNESS_DRIVEN_CLAUDE_DIR);
    expect(EXPORT_SCRIPT).not.toContain("claude-driven");
    expect(IMPORT_SCRIPT).not.toContain("claude-driven");
    const { source, sourcePort, clock, target, targetPort, sourceName } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    clock.now += 30_000;
    await source.onAlarm();
    const out = ok(await source.exportLogin({}));
    expect(out.handle.dir).toBe(HARNESS_CLAUDE_DIR);
    ok(await target.start({ image: IMG, loginFrom: sourceName }));
    // One restore, of the Claude Code config dir's backup, into the import dir.
    expect([...targetPort.restoredTo.entries()]).toEqual([[out.handle.id, LOGIN_IMPORT_DIR]]);
  });

  it("asleep without a token: refused", async () => {
    const { source, clock } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    await source.onAlarm();
    expect(ok(await source.loginStatus({})).present).toBe(false);
    expect(err(await source.exportLogin({})).code).toBe("invalid_state");
  });
});

describe("start with loginFrom", () => {
  it("copies the token into the new container before it answers, then drops the temporary backup", async () => {
    const { source, sourcePort, target, targetPort, bucket, asked, sourceName } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    ok(await target.start({ image: IMG, loginFrom: sourceName }));
    expect(asked).toEqual([sourceName]);
    expect(targetPort.running).toBe(true);
    // Restored into the import dir only, then the script keeps only the token and removes the rest.
    expect([...targetPort.restoredTo.values()]).toEqual([LOGIN_IMPORT_DIR]);
    expect(targetPort.scripts).toEqual([IMPORT_SCRIPT]);
    expect(IMPORT_SCRIPT).toContain(`install -o harness -g harness -m 0600 "$f" ${HARNESS_TOKEN_FILE}`);
    expect(IMPORT_SCRIPT).toContain(`rm -rf ${LOGIN_IMPORT_DIR}`);
    expect(bucket.size).toBe(0);
    expect(targetPort.calls).toEqual(["start", "restoreBackup", "exec", "deleteBackup"]);
  });

  it("copies from an asleep source's sleep backup and leaves that backup alone", async () => {
    const { source, sourcePort, target, targetPort, bucket, clock, sourceName } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    clock.now += 30_000;
    await source.onAlarm();
    const before = bucket.size;
    ok(await target.start({ image: IMG, loginFrom: sourceName }));
    expect(bucket.size).toBe(before);
    expect(targetPort.calls).not.toContain("deleteBackup");
    expect([...targetPort.restoredTo.values()]).toEqual([LOGIN_IMPORT_DIR]);
  });

  it("a source without a login fails the start before anything runs", async () => {
    const { source, target, targetPort, sourceName } = pair();
    ok(await source.start({ image: IMG }));
    const e = err(await target.start({ image: IMG, loginFrom: sourceName }));
    expect(e.code).toBe("invalid_state");
    expect(e.message).toMatch(/cannot copy the Claude login/);
    expect(targetPort.calls).toEqual([]);
  });

  it("a failed import stops the new container and still drops the temporary backup", async () => {
    const { source, sourcePort, target, targetPort, bucket, sourceName } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    targetPort.shExit = 3;
    const e = err(await target.start({ image: IMG, loginFrom: sourceName }));
    expect(e.code).toBe("sandbox_error");
    expect(targetPort.running).toBe(false);
    expect(bucket.size).toBe(0);
  });

  it("refuses a mismatched source: another org, itself, not a name, or no way to ask", async () => {
    const { target } = pair();
    for (const bad of ["org_b:ws_src", "org_a:ws_new", "ws_src", "", 7, "org_a:ws src"]) {
      const e = err(await target.start({ image: IMG, loginFrom: bad }));
      expect(e.code, String(bad)).toBe("invalid_argument");
    }
    const plain = new WorkspaceCore(new FakeSandbox(), store());
    expect(err(await plain.start({ image: IMG, loginFrom: "org_a:ws_src" })).code).toBe("invalid_argument");
  });
});

// Dec 29, sorting-visualizer: a lost container comes back with /workspace only, so the sign-in
// it was given at its start was gone and its agent could not start. Each wake now copies it
// again where it is missing, and leaves one that is there alone.
describe("wake with loginFrom", () => {
  async function asleep(lost: boolean) {
    const t = pair();
    ok(await t.source.start({ image: IMG }));
    t.sourcePort.files.add(HARNESS_TOKEN_FILE);
    ok(await t.target.start({ image: IMG, loginFrom: t.sourceName, sleepAfterMs: 30_000 }));
    t.targetPort.files.add(HARNESS_TOKEN_FILE);
    if (lost) {
      t.targetPort.vanish();
      t.targetPort.files.delete(HARNESS_TOKEN_FILE);
      expect(ok(await t.target.status()).asleep).toBe(true);
    } else {
      t.clock.now += 30_000;
      await t.target.onAlarm();
    }
    t.asked.length = 0;
    t.targetPort.scripts.length = 0;
    t.targetPort.restoredTo.clear();
    return t;
  }

  it("after a lost container, copies the sign-in again before the runner goes on", async () => {
    const { target, targetPort, asked, sourceName, bucket } = await asleep(true);
    const w = ok(await target.wake({ loginFrom: sourceName }));
    expect(w.login).toBe("copied");
    expect(asked).toEqual([sourceName]);
    expect([...targetPort.restoredTo.values()]).toContain(LOGIN_IMPORT_DIR);
    expect(targetPort.scripts).toContain(IMPORT_SCRIPT);
    expect(targetPort.scripts).toContain(LOGIN_MISSING_CLEAR_SCRIPT);
    expect(targetPort.scripts).not.toContain(LOGIN_MISSING_SET_SCRIPT);
    // The copy's temporary backup is gone; the sleep's own backups stay for the next sleep.
    expect([...bucket.values()].some((h) => h.dir === "/run/laelaps-login-export")).toBe(false);
    expect(ok(await target.status()).sleepLog.at(-2)).toMatchObject({ event: "wake_login", login: "copied" });
  });

  it("leaves a sign-in that is there alone", async () => {
    const { target, targetPort, asked, sourceName } = await asleep(false);
    targetPort.files.add(HARNESS_TOKEN_FILE);
    const w = ok(await target.wake({ loginFrom: sourceName }));
    expect(w.login).toBe("kept");
    expect(asked).toEqual([]);
    expect(targetPort.scripts).not.toContain(IMPORT_SCRIPT);
  });

  it("when it cannot be copied, still wakes and leaves the runner its note; the next wake copies it", async () => {
    const t = await asleep(true);
    // The source lost its own sign-in meanwhile.
    t.sourcePort.files.delete(HARNESS_TOKEN_FILE);
    const w = ok(await t.target.wake({ loginFrom: t.sourceName }));
    expect(w).toMatchObject({ state: "running", login: "missing" });
    expect(t.targetPort.scripts).toContain(LOGIN_MISSING_SET_SCRIPT);
    // A sleep, the source signed in again, a wake: the sign-in comes back and the note goes.
    t.clock.now += 30_000;
    await t.target.onAlarm();
    t.sourcePort.files.add(HARNESS_TOKEN_FILE);
    t.targetPort.scripts.length = 0;
    const again = ok(await t.target.wake({ loginFrom: t.sourceName }));
    expect(again.login).toBe("copied");
    expect(t.targetPort.scripts).toContain(LOGIN_MISSING_CLEAR_SCRIPT);
  });

  it("a source the hub found gone gives the note, and asks no one", async () => {
    const { target, targetPort, asked } = await asleep(true);
    const w = ok(await target.wake({ loginLost: true }));
    expect(w.login).toBe("missing");
    expect(asked).toEqual([]);
    expect(targetPort.scripts).toContain(LOGIN_MISSING_SET_SCRIPT);
  });

  it("a workspace given no sign-in wakes as before", async () => {
    const { target, targetPort } = await asleep(true);
    const w = ok(await target.wake({}));
    expect(w.login).toBeUndefined();
    expect(targetPort.scripts).not.toContain(LOGIN_MISSING_SET_SCRIPT);
    expect(err(await new WorkspaceCore(new FakeSandbox(), store()).wake({ loginLost: 1 })).code).toBe("invalid_argument");
  });
});

describe("loginStatus", () => {
  it("looks in the container while it runs and remembers it for while it sleeps", async () => {
    const { source, sourcePort } = pair();
    expect(ok(await source.loginStatus({}))).toEqual({ present: false, chatgpt: false, checkedAt: null });
    ok(await source.start({ image: IMG }));
    expect(ok(await source.loginStatus({})).present).toBe(false);
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    await source.refreshLogin();
    expect(ok(await source.loginStatus({}))).toEqual({ present: true, chatgpt: false, checkedAt: 1_000_000 });
    ok(await source.stop());
    expect(ok(await source.loginStatus({})).present).toBe(false);
  });
});

describe("between Workspace DOs", () => {
  it("one DO copies another's login through the namespace, by name", async () => {
    const from = env.WORKSPACE.getByName("org_t:ws_src");
    ok(await from.start({ image: IMG }));
    await runInDurableObject(from, (inst: WorkspaceDO) => {
      (inst.port as FakeSandbox).files.add(HARNESS_TOKEN_FILE);
    });
    expect(ok(await from.loginStatus({})).present).toBe(true);
    const to = env.WORKSPACE.getByName("org_t:ws_new");
    ok(await to.start({ image: IMG, loginFrom: "org_t:ws_src" }));
    await runInDurableObject(to, (inst: WorkspaceDO) => {
      const port = inst.port as FakeSandbox;
      expect([...port.restoredTo.values()]).toEqual([LOGIN_IMPORT_DIR]);
      expect(port.scripts).toEqual([IMPORT_SCRIPT]);
    });
    // A DO that knows its name refuses another org's source (the hub checks it either way).
    const named = await runInDurableObject(to, (_inst: WorkspaceDO, state: DurableObjectState) => state.id.name);
    if (named !== undefined) {
      const other = env.WORKSPACE.getByName("org_u:ws_new");
      expect(err(await other.start({ image: IMG, loginFrom: "org_t:ws_src" })).code).toBe("invalid_argument");
    }
  });

  it("a DO that does not know its own name still checks the source's form", async () => {
    const plain = new WorkspaceCore(new FakeSandbox(), store(), Date.now, undefined, {
      self: undefined,
      filesFrom: async () => ({ ok: false, error: { code: "invalid_state", message: "no files" } }),
      exportFrom: async () => ({ ok: false, error: { code: "invalid_state", message: "no login" } }),
    });
    expect(err(await plain.start({ image: IMG, loginFrom: "not a name" })).code).toBe("invalid_argument");
    expect(err(await plain.start({ image: IMG, loginFrom: "org_a:ws_src" })).code).toBe("invalid_state");
  });
});
