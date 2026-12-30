// Dec 30 (Jacob: "Delete backups too"): deleting a workspace deletes its own sleep backups and
// the hub's checkpoints of it, asleep or awake. A backup it lent a copy or fork a moment ago stays
// until that copy can have restored it; a delete that fails is tried again by the alarm and shows
// in `status`; a sleep or wake under way keeps nothing.

import { describe, expect, it } from "vitest";
import { DELETE_RETRY_MS, LEND_MS, WorkspaceCore, type KvStore, type LoginSource } from "../src/core";
import { FakeSandbox } from "../src/fake";
import { HARNESS_CLAUDE_DIR, HARNESS_TOKEN_FILE, SLEEP_DIRS, type BackupHandle, type Result } from "../src/types";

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

/** A source and a copy of one org sharing one bucket, as R2 is shared between DOs. */
function pair() {
  const bucket = new Map<string, BackupHandle>();
  const clock = { now: 1_000_000 };
  const alarms: number[] = [];
  const sourcePort = new FakeSandbox(bucket);
  const source = new WorkspaceCore(sourcePort, store(), () => clock.now, { setAlarm: async (at) => void alarms.push(at) });
  const logins: LoginSource = {
    self: "org_a:ws_new",
    filesFrom: async () => source.exportFiles({}),
    exportFrom: async () => source.exportLogin({}),
  };
  const copyPort = new FakeSandbox(bucket);
  const copy = new WorkspaceCore(copyPort, store(), () => clock.now, { setAlarm: async () => undefined }, logins);
  return { bucket, clock, alarms, source, sourcePort, copy, copyPort };
}

async function asleep(core: WorkspaceCore, port: FakeSandbox, clock: { now: number }) {
  ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
  port.files.add(HARNESS_TOKEN_FILE);
  clock.now += 30_000;
  await core.onAlarm();
  expect(ok(await core.status()).asleep).toBe(true);
}

describe("deleting a workspace deletes its backups", () => {
  it("asleep: every sleep backup and the checkpoints passed in go, and it never wakes again", async () => {
    const { source, sourcePort, clock, bucket } = pair();
    await asleep(source, sourcePort, clock);
    expect(bucket.size).toBe(SLEEP_DIRS.length);
    const checkpoint: BackupHandle = { id: "ckpt_1", dir: "/workspace", size: 1, sha256: "0", format: "squashfs" };
    bucket.set(checkpoint.id, checkpoint);
    expect(ok(await source.forget({ also: [checkpoint] }))).toEqual({ deleted: SLEEP_DIRS.length + 1, waiting: 0 });
    expect(bucket.size).toBe(0);
    expect(ok(await source.status())).toMatchObject({ asleep: false, deleted: true, backupsToDelete: 0 });
    expect(err(await source.wake({})).message).toMatch(/deleted/);
    expect(err(await source.start({ image: IMG })).message).toMatch(/deleted/);
    expect(err(await source.exportLogin({})).message).toMatch(/deleted/);
  });

  it("awake: the container stops and nothing is left", async () => {
    const { source, sourcePort, bucket } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    expect(ok(await source.forget({}))).toEqual({ deleted: 0, waiting: 0 });
    expect(sourcePort.running).toBe(false);
    expect(bucket.size).toBe(0);
  });

  it("a sleep backup lent to a copy a moment ago stays until the copy can have restored it", async () => {
    const { source, sourcePort, clock, bucket, copy, copyPort, alarms } = pair();
    await asleep(source, sourcePort, clock);
    const lentId = [...bucket.values()].find((h) => h.dir === HARNESS_CLAUDE_DIR)!.id;
    // The source is deleted while the copy, just given the source's own sleep backup of the
    // Claude config dir, is about to restore it.
    const real = copyPort.restoreBackup.bind(copyPort);
    let out: { deleted: number; waiting: number } | undefined;
    copyPort.restoreBackup = async (h, dir) => {
      out ??= ok(await source.forget({}));
      return real(h, dir);
    };
    ok(await copy.start({ image: IMG, loginFrom: "org_a:ws_src" }));
    expect(out?.waiting).toBe(SLEEP_DIRS.length);
    expect(copyPort.restoredTo.has(lentId)).toBe(true);
    // Once the lending window is over, the alarm deletes the source's; nothing of the copy goes.
    expect(alarms.at(-1)).toBe(clock.now + LEND_MS);
    clock.now += LEND_MS;
    await source.onAlarm();
    expect(bucket.has(lentId)).toBe(false);
    expect([...bucket.values()].filter((h) => h.name === "sleep")).toEqual([]);
    expect(ok(await source.status()).backupsToDelete).toBe(0);
    expect(copyPort.running).toBe(true);
  });

  it("deleting a copy deletes only the copy's own backups, never its source's", async () => {
    const { source, sourcePort, clock, bucket, copy, copyPort } = pair();
    await asleep(source, sourcePort, clock);
    ok(await copy.start({ image: IMG, sleepAfterMs: 30_000, loginFrom: "org_a:ws_src" }));
    const sourceOwn = [...bucket.keys()];
    expect(sourceOwn.length).toBe(SLEEP_DIRS.length);
    clock.now += 30_000;
    await copy.onAlarm();
    expect(ok(await copy.forget({})).deleted).toBe(SLEEP_DIRS.length);
    for (const id of sourceOwn) expect(bucket.has(id)).toBe(true);
    // The source still wakes from its own.
    ok(await source.wake({}));
    expect(sourcePort.running).toBe(true);
    expect(copyPort.running).toBe(false);
  });

  it("a delete that fails is kept, shown and tried again by the alarm", async () => {
    const { source, sourcePort, clock, bucket, alarms } = pair();
    await asleep(source, sourcePort, clock);
    sourcePort.failNext("deleteBackup", "R2 unavailable");
    const out = ok(await source.forget({}));
    expect(out).toEqual({ deleted: SLEEP_DIRS.length - 1, waiting: 1 });
    expect(bucket.size).toBe(1);
    expect(ok(await source.status()).backupsToDelete).toBe(1);
    expect(alarms.at(-1)).toBe(clock.now + DELETE_RETRY_MS);
    clock.now += DELETE_RETRY_MS;
    await source.onAlarm();
    expect(bucket.size).toBe(0);
    expect(ok(await source.status()).backupsToDelete).toBe(0);
  });

  it("a sleep under way when it is deleted keeps nothing", async () => {
    const { source, sourcePort, clock, bucket } = pair();
    ok(await source.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    // The delete lands while the sleep backs up its folders.
    const real = sourcePort.backup.bind(sourcePort);
    let deleting: Promise<unknown> | undefined;
    sourcePort.backup = async (dir, name) => {
      const h = await real(dir, name);
      deleting ??= source.forget({});
      return h;
    };
    await source.onAlarm();
    await deleting;
    await source.onAlarm();
    expect(bucket.size).toBe(0);
    expect(ok(await source.status())).toMatchObject({ asleep: false, deleted: true });
  });

  it("a wake under way when it is deleted does not leave the workspace running", async () => {
    const { source, sourcePort, clock, bucket } = pair();
    await asleep(source, sourcePort, clock);
    const real = sourcePort.restoreBackup.bind(sourcePort);
    let deleting: Promise<unknown> | undefined;
    sourcePort.restoreBackup = async (h, dir) => {
      deleting ??= source.forget({});
      await deleting;
      return real(h, dir).catch(() => undefined);
    };
    const woke = await source.wake({});
    expect(woke.ok).toBe(false);
    expect(sourcePort.running).toBe(false);
    expect(bucket.size).toBe(0);
    expect(ok(await source.status())).toMatchObject({ asleep: false, deleted: true });
  });
});
