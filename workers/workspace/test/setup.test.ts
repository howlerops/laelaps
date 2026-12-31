// M4-008d: Copy my setup. A copy made with `login_from` and `copySetup` also gets its source's
// settings files: the runner stages them by its allowlist (`sm setup-copy export`, never a
// credential) inside the login export, and the copy installs them from the same restore
// (`sm setup-copy import`) before the login's import script deletes it. An asleep source gives
// Claude Code's settings alone, from its own sleep backup of ~/.claude. Best effort: a source or
// image that cannot make the copy still starts, and the answer says it was not copied. Only
// backup handles cross between objects; nothing is logged.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  IMPORT_SCRIPT,
  SETUP_EXPORT_CMD,
  SETUP_IMPORT_CLAUDE_CMD,
  SETUP_IMPORT_CMD,
  WorkspaceCore,
  type Borrowing,
  type KvStore,
  type LoginSource,
} from "../src/core";
import { FakeSandbox } from "../src/fake";
import {
  CODEX_AUTH_FILE,
  HARNESS_CLAUDE_DIR,
  HARNESS_TOKEN_FILE,
  LOGIN_EXPORT_DIR,
  LOGIN_IMPORT_DIR,
  SETUP_EXPORT_DIR,
  SETUP_IMPORT_DIR,
  type BackupHandle,
  type ExportLoginRequest,
  type Result,
} from "../src/types";

const IMG = "registry.cloudflare.com/acct/workspace:1";
const SRC = "org_a:ws_src";
const COPY = "org_a:ws_new";

function ok<T>(r: Result<T>): T {
  if (!r.ok) throw new Error(`expected ok, got ${r.error.code}: ${r.error.message}`);
  return r.value;
}
function err<T>(r: Result<T>): { code: string; message: string } {
  if (r.ok) throw new Error("expected an error, got ok");
  return r.error;
}

function store(): KvStore {
  const data = new Map<string, unknown>();
  return {
    get: async <T>(k: string) => data.get(k) as T | undefined,
    put: async <T>(k: string, v: T) => {
      data.set(k, structuredClone(v));
    },
  };
}

/** A source and a copy sharing a bucket; the copy asks the source with the request it makes. */
function pair() {
  const bucket = new Map<string, BackupHandle>();
  const clock = { now: 1_000_000 };
  const sourcePort = new FakeSandbox(bucket);
  // eslint-disable-next-line prefer-const
  let source: WorkspaceCore;
  const borrowing: Borrowing = {
    self: SRC,
    check: async (_copy, wake) => {
      if (wake && ok(await source.status()).asleep) ok(await source.wake({ mode: "idle" }));
      return { ok: true };
    },
    fetch: async () => new Response("{}", { status: 500 }),
  };
  source = new WorkspaceCore(sourcePort, store(), () => clock.now, { setAlarm: async () => undefined }, undefined, borrowing);
  const asked: (ExportLoginRequest | undefined)[] = [];
  const logins: LoginSource = {
    self: COPY,
    filesFrom: async () => ({ ok: false, error: { code: "invalid_state", message: "no files" } }),
    exportFrom: async (_name, req) => {
      asked.push(req);
      return source.exportLogin(req ?? {});
    },
  };
  const targetPort = new FakeSandbox(bucket);
  const target = new WorkspaceCore(targetPort, store(), () => clock.now, undefined, logins);
  return { bucket, clock, source, sourcePort, target, targetPort, asked };
}

let logs: ReturnType<typeof vi.spyOn>[] = [];
beforeEach(() => {
  logs = (["log", "info", "warn", "error", "debug"] as const).map((m) => vi.spyOn(console, m));
});
afterEach(() => {
  for (const l of logs) {
    expect(l).not.toHaveBeenCalled();
    l.mockRestore();
  }
});

describe("the fixed commands", () => {
  it("name only the staging and scratch dirs, inside the login export and import", () => {
    expect(SETUP_EXPORT_DIR.startsWith(`${LOGIN_EXPORT_DIR}/`)).toBe(true);
    expect(SETUP_IMPORT_DIR.startsWith(`${LOGIN_IMPORT_DIR}/`)).toBe(true);
    expect(SETUP_EXPORT_CMD).toEqual(["sm", "setup-copy", "export", SETUP_EXPORT_DIR]);
    expect(SETUP_IMPORT_CMD).toEqual(["sm", "setup-copy", "import", SETUP_IMPORT_DIR]);
    expect(SETUP_IMPORT_CLAUDE_CMD).toEqual(["sm", "setup-copy", "import-claude", LOGIN_IMPORT_DIR]);
    // The login's import script still deletes the whole import dir, setup included.
    expect(IMPORT_SCRIPT).toContain(`rm -rf ${LOGIN_IMPORT_DIR}`);
  });
});

describe("exportLogin with setup", () => {
  it("running: stages the settings inside the export before the backup, then unstages it all", async () => {
    const { source, sourcePort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    sourcePort.calls.length = 0;
    const out = ok(await source.exportLogin({ setup: true }));
    expect(out).toMatchObject({ temporary: true, setup: "staged", handle: { dir: LOGIN_EXPORT_DIR } });
    expect(sourcePort.setupCalls).toEqual([["export", SETUP_EXPORT_DIR]]);
    // test -s, the login script, setup-copy export, backup, rm -rf.
    expect(sourcePort.calls).toEqual(["exec", "exec", "exec", "backup", "exec"]);
  });

  it("without setup asked, nothing of it runs", async () => {
    const { source, sourcePort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    const out = ok(await source.exportLogin({}));
    expect(out.setup).toBeUndefined();
    expect(sourcePort.setupCalls).toEqual([]);
  });

  it("an image without setup-copy still exports the login, with no setup and no half-made dir", async () => {
    const { source, sourcePort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    sourcePort.setupExit = 127;
    sourcePort.calls.length = 0;
    const out = ok(await source.exportLogin({ setup: true }));
    expect(out.setup).toBeUndefined();
    expect(out.temporary).toBe(true);
    // test -s, the login script, setup-copy export (failed), rm -rf setup, backup, rm -rf export.
    expect(sourcePort.calls).toEqual(["exec", "exec", "exec", "exec", "backup", "exec"]);
  });

  it("asleep: the sleep backup of ~/.claude, from which only Claude Code's settings can come", async () => {
    const { source, sourcePort, clock } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    clock.now += 30_000;
    await source.onAlarm();
    const out = ok(await source.exportLogin({ setup: true }));
    expect(out).toMatchObject({ temporary: false, setup: "claude", handle: { dir: HARNESS_CLAUDE_DIR } });
    expect(sourcePort.setupCalls).toEqual([]);
  });

  it("lending ChatGPT: the setup rides in the same staged export", async () => {
    const { source, sourcePort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(CODEX_AUTH_FILE);
    const out = ok(await source.exportLogin({ chatgpt: true, copy: COPY, setup: true }));
    expect(out).toMatchObject({ temporary: true, chatgpt: true, setup: "staged" });
    expect(sourcePort.setupCalls).toEqual([["export", SETUP_EXPORT_DIR]]);
  });

  it("refuses a setup that is not a boolean", async () => {
    const { source, sourcePort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    expect(err(await source.exportLogin({ setup: "yes" })).code).toBe("invalid_argument");
  });
});

describe("start with copySetup", () => {
  it("installs the staged settings from the login's restore, then the login, and answers the counts", async () => {
    const { source, sourcePort, target, targetPort, bucket, asked } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    const started = ok(await target.start({ image: IMG, loginFrom: SRC, copySetup: true }));
    expect(asked).toEqual([{ setup: true }]);
    expect(started.setup).toEqual({ copied: true, files: 3, skipped: 1 });
    expect([...targetPort.restoredTo.values()]).toEqual([LOGIN_IMPORT_DIR]);
    expect(targetPort.setupCalls).toEqual([["import", SETUP_IMPORT_DIR]]);
    // The settings first, then the login script, which deletes everything restored.
    expect(targetPort.scripts).toEqual([IMPORT_SCRIPT]);
    expect(targetPort.calls).toEqual(["start", "restoreBackup", "exec", "exec", "deleteBackup"]);
    expect(bucket.size).toBe(0);
  });

  it("from an asleep source: Claude Code's settings from its sleep backup, which is left alone", async () => {
    const { source, sourcePort, target, targetPort, bucket, clock } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    clock.now += 30_000;
    await source.onAlarm();
    const before = bucket.size;
    const started = ok(await target.start({ image: IMG, loginFrom: SRC, copySetup: true }));
    expect(started.setup).toMatchObject({ copied: true });
    expect(targetPort.setupCalls).toEqual([["import-claude", LOGIN_IMPORT_DIR]]);
    expect(targetPort.calls).not.toContain("deleteBackup");
    expect(bucket.size).toBe(before);
  });

  it("a copy whose image lacks setup-copy still starts with the login, and says the setup was not copied", async () => {
    const { source, sourcePort, target, targetPort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    targetPort.setupExit = 127;
    const started = ok(await target.start({ image: IMG, loginFrom: SRC, copySetup: true }));
    expect(started.setup).toEqual({ copied: false });
    expect(targetPort.running).toBe(true);
    expect(targetPort.scripts).toEqual([IMPORT_SCRIPT]);
  });

  it("a source that staged none: not copied, and nothing is run for it on the copy", async () => {
    const { source, sourcePort, target, targetPort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    sourcePort.setupExit = 1;
    const started = ok(await target.start({ image: IMG, loginFrom: SRC, copySetup: true }));
    expect(started.setup).toEqual({ copied: false });
    expect(targetPort.setupCalls).toEqual([]);
  });

  it("without copySetup the answer has no setup and the source is not asked for it", async () => {
    const { source, sourcePort, target, targetPort, asked } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    const started = ok(await target.start({ image: IMG, loginFrom: SRC }));
    expect(started.setup).toBeUndefined();
    expect(asked).toEqual([{}]);
    expect(targetPort.setupCalls).toEqual([]);
  });

  it("a borrowing copy gets the setup too", async () => {
    const { source, sourcePort, target, targetPort, asked } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(CODEX_AUTH_FILE);
    const started = ok(await target.start({ image: IMG, loginFrom: SRC, borrowChatgpt: true, copySetup: true }));
    expect(asked).toEqual([{ chatgpt: true, copy: COPY, setup: true }]);
    expect(started.setup).toMatchObject({ copied: true });
    expect(targetPort.setupCalls).toEqual([["import", SETUP_IMPORT_DIR]]);
  });

  it("odd counts are dropped, never passed on", async () => {
    const { source, sourcePort, target, targetPort } = pair();
    ok(await source.start({ image: IMG }));
    sourcePort.files.add(HARNESS_TOKEN_FILE);
    targetPort.setupOutput = '{"files":"/home/harness/.claude","skipped":-1}';
    expect(ok(await target.start({ image: IMG, loginFrom: SRC, copySetup: true })).setup).toEqual({ copied: true });
  });

  it("refuses copySetup without loginFrom, or not a boolean", async () => {
    const { target } = pair();
    expect(err(await target.start({ image: IMG, copySetup: true })).message).toMatch(/copySetup goes with loginFrom/);
    expect(err(await target.start({ image: IMG, loginFrom: SRC, copySetup: 1 })).code).toBe("invalid_argument");
  });
});
