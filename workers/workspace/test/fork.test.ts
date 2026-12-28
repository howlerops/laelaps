// M4-013a: a fork of a workspace starts with its source's files, Sprite-style: the project files
// and the kept tools folder move through this Worker's R2 bucket, from the source's container or
// its sleep backups. Never the runner's state or a sign-in (those move with `loginFrom` only).

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FORK_PREPARE_SCRIPT, WorkspaceCore, type KvStore, type LoginSource } from "../src/core";
import { FakeSandbox } from "../src/fake";
import {
  FORK_DIRS,
  HARNESS_CLAUDE_DIR,
  HARNESS_KEPT_TOOLS_DIR,
  SLEEP_DIRS,
  WAKE_MARKER,
  WAKE_MARKER_ENV,
  type BackupHandle,
  type Result,
} from "../src/types";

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

/** A source and a fork of it in one org, sharing a bucket. */
function pair() {
  const bucket = new Map<string, BackupHandle>();
  const clock = { now: 1_000_000 };
  const sourcePort = new FakeSandbox(bucket);
  const source = new WorkspaceCore(sourcePort, store(), () => clock.now, { setAlarm: async () => undefined });
  const asked: string[] = [];
  const logins: LoginSource = {
    self: "org_a:ws_fork",
    exportFrom: async () => ({ ok: false, error: { code: "invalid_state", message: "no login" } }),
    filesFrom: async (name) => {
      asked.push(name);
      return source.exportFiles();
    },
  };
  const forkPort = new FakeSandbox(bucket);
  const fork = new WorkspaceCore(forkPort, store(), () => clock.now, undefined, logins);
  return { bucket, clock, source, sourcePort, fork, forkPort, asked };
}

let logs: ReturnType<typeof vi.spyOn>[] = [];
beforeEach(() => {
  logs = (["log", "info", "warn", "error", "debug"] as const).map((m) => vi.spyOn(console, m));
});
afterEach(() => {
  for (const spy of logs) {
    expect(spy).not.toHaveBeenCalled();
    spy.mockRestore();
  }
});

describe("fork (M4-013a)", () => {
  it("copies only the project files and the kept tools", () => {
    // The kept tools folder is out for now, as in SLEEP_DIRS: restoring it stopped the container.
    expect(FORK_DIRS).toEqual(["/workspace"]);
    expect(FORK_DIRS).not.toContain(HARNESS_KEPT_TOOLS_DIR);
    for (const dir of FORK_DIRS) expect(SLEEP_DIRS).toContain(dir);
    expect(FORK_DIRS).not.toContain("/home/runner/.sm");
    expect(FORK_DIRS).not.toContain(HARNESS_CLAUDE_DIR);
    for (const dir of FORK_DIRS) expect(dir.startsWith("/home/harness/.c")).toBe(false);
  });

  it("from a running source: fresh backups, restored before the runner goes on, then deleted", async () => {
    const { source, sourcePort, fork, forkPort, asked, bucket } = pair();
    ok(await source.start({ image: IMG }));
    const started = ok(await fork.start({ image: IMG, mode: "runner", env: { SM_HUB_URL: "https://hub" }, forkFrom: "org_a:ws_src" }));
    expect(started.forked).toEqual({ dirs: FORK_DIRS.length });
    expect(asked).toEqual(["org_a:ws_src"]);
    // The source made a backup of each directory, after making a missing kept folder.
    expect(sourcePort.scripts).toContain(FORK_PREPARE_SCRIPT);
    // The fork's runner waited for the marker until both were restored into their own dirs.
    expect(forkPort.env).toMatchObject({ SM_HUB_URL: "https://hub", [WAKE_MARKER_ENV]: WAKE_MARKER });
    expect([...forkPort.restoredTo.values()].sort()).toEqual([...FORK_DIRS].sort());
    const calls = forkPort.calls;
    expect(calls.indexOf("start")).toBeLessThan(calls.indexOf("restoreBackup"));
    expect(calls.lastIndexOf("restoreBackup")).toBeLessThan(calls.lastIndexOf("exec"));
    // The fork's backups are gone from the bucket; the source still runs.
    expect(bucket.size).toBe(0);
    expect(sourcePort.running).toBe(true);
  });

  it("from an asleep source: its own sleep backups, left in the bucket", async () => {
    const { clock, source, fork, forkPort, bucket } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    await source.onAlarm();
    expect(ok(await source.status()).asleep).toBe(true);
    const before = bucket.size;
    ok(await fork.start({ image: IMG, mode: "runner", forkFrom: "org_a:ws_src" }));
    expect([...forkPort.restoredTo.values()].sort()).toEqual([...FORK_DIRS].sort());
    expect(bucket.size).toBe(before);
  });

  it("from a stopped source: the start fails before anything runs", async () => {
    const { source, fork, forkPort } = pair();
    ok(await source.start({ image: IMG }));
    ok(await source.stop());
    const e = err(await fork.start({ image: IMG, forkFrom: "org_a:ws_src" }));
    expect(e.code).toBe("invalid_state");
    expect(e.message).toContain("stopped");
    expect(forkPort.running).toBe(false);
  });

  it("a failed restore stops the fork and still deletes its backups", async () => {
    const { source, fork, forkPort, bucket } = pair();
    ok(await source.start({ image: IMG }));
    const restore = forkPort.restoreBackup.bind(forkPort);
    let n = 0;
    forkPort.restoreBackup = async (h, dir) => {
      if (++n === FORK_DIRS.length) throw new Error("restore failed");
      return restore(h, dir);
    };
    expect(err(await fork.start({ image: IMG, forkFrom: "org_a:ws_src" })).code).toBe("internal");
    expect(forkPort.running).toBe(false);
    expect(bucket.size).toBe(0);
  });

  it("checks forkFrom's form and org", async () => {
    const { fork } = pair();
    expect(err(await fork.start({ image: IMG, forkFrom: "nope" })).message).toContain("forkFrom");
    expect(err(await fork.start({ image: IMG, forkFrom: "org_b:ws_src" })).message).toContain("same org");
    expect(err(await fork.start({ image: IMG, forkFrom: "org_a:ws_fork" })).message).toContain("another workspace");
  });

  it("a workspace that cannot ask another refuses forkFrom", async () => {
    const plain = new WorkspaceCore(new FakeSandbox(), store());
    expect(err(await plain.start({ image: IMG, forkFrom: "org_a:ws_src" })).code).toBe("invalid_argument");
  });
});
