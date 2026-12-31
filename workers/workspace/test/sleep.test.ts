// Sleep / wake in the core (plan §4.3, M0-011), with a fake clock and alarm.
import { env, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { WorkspaceCore, type KvStore } from "../src/core";
import { FakeSandbox } from "../src/fake";
import type { WorkspaceDO } from "../src/index";
import { KEEP_CHECK_MS, KEEP_MARGIN_MS, KEEP_MAX_MS, HARNESS_AGENT_DIRS, HARNESS_CLAUDE_DIR, HARNESS_DRIVEN_CLAUDE_DIR, HARNESS_KEPT_TOOLS_DIR, SLEEP_DIRS, SLEEP_PREPARE_SCRIPT, SLEEP_RECORD_PATH, SLEEP_RECORD_SCRIPT, SLEEP_RETRY_MS, WAKE_MARKER, WAKE_MARKER_ENV, WAKE_OWNERS_SCRIPT, type Result } from "../src/types";

function ok<T>(r: Result<T>): T {
  if (!r.ok) throw new Error(`expected ok, got ${r.error.code}: ${r.error.message}`);
  return r.value;
}

const IMG = "registry.cloudflare.com/acct/workspace:1";

function setup() {
  const port = new FakeSandbox();
  const data = new Map<string, unknown>();
  const store: KvStore = {
    get: async <T>(k: string) => data.get(k) as T | undefined,
    put: async <T>(k: string, v: T) => {
      data.set(k, structuredClone(v));
    },
  };
  const clock = { now: 1_000_000 };
  const alarms: number[] = [];
  const core = new WorkspaceCore(port, store, () => clock.now, {
    setAlarm: async (at) => {
      alarms.push(at);
    },
  });
  return { port, core, clock, alarms };
}

const SECRET = { SM_HUB_URL: "http://hub.internal", SM_MACHINE_ID: "mch_ws_x", SM_MACHINE_CREDENTIAL: "smm_secret" };

describe("sleep", () => {
  it("start sets the alarm to the idle time and status shows it", async () => {
    const { core, alarms } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    expect(alarms.at(-1)).toBe(1_030_000);
    const st = ok(await core.status());
    expect(st).toMatchObject({ state: "running", asleep: false, idleAt: 1_030_000, sleepLog: [] });
  });

  it("defaults to ten minutes, takes 0 for never, and rejects other values", async () => {
    const { core, alarms } = setup();
    ok(await core.start({ image: IMG }));
    expect(alarms.at(-1)).toBe(1_000_000 + 600_000);
    const never = setup();
    ok(await never.core.start({ image: IMG, sleepAfterMs: 0 }));
    expect(never.alarms).toEqual([]);
    for (const bad of [1, 4_999, 1.5, "60000", 24 * 3_600_000 + 1]) {
      const r = await setup().core.start({ image: IMG, sleepAfterMs: bad });
      expect(r.ok).toBe(false);
    }
  });

  it("activity and touch push the idle time out", async () => {
    const { core, clock, alarms } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 20_000;
    expect(ok(await core.touch()).idleAt).toBe(1_050_000);
    clock.now += 5_000;
    ok(await core.exec({ cmd: ["echo", "hi"] }));
    expect(alarms.at(-1)).toBe(1_055_000);
    // status is not activity
    clock.now += 5_000;
    ok(await core.status());
    expect(alarms.at(-1)).toBe(1_055_000);
  });

  it("an early alarm only moves itself", async () => {
    const { core, port, clock, alarms } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 10_000;
    await core.onAlarm();
    expect(port.running).toBe(true);
    expect(alarms.at(-1)).toBe(1_030_000);
  });

  it("idle past the timeout backs up every sleep dir, then stops", async () => {
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000, env: SECRET }));
    port.calls.length = 0;
    clock.now += 30_000;
    await core.onAlarm();
    // The sleep dirs made where missing first (an older image may lack Claude Code's, M4-008b, or
    // the other agents', M4-009a), then a
    // look for the setup token and for a ChatGPT sign-in to lend, which `loginStatus` answers
    // from while asleep (M4-008c, M4-009b), and the record of what was running (Dec 29).
    expect(port.calls).toEqual(["exec", "exec", "exec", "exec", ...SLEEP_DIRS.map(() => "backup"), "stop"]);
    expect(port.running).toBe(false);
    const st = ok(await core.status());
    expect(st).toMatchObject({ state: "stopped", asleep: true, sleptAt: 1_030_000, idleAt: null });
    expect(st.sleepLog.map((e) => e.event)).toEqual([...SLEEP_DIRS.map(() => "backup"), "stop"]);
    expect(st.sleepLog.filter((e) => e.event === "backup").map((e) => e.dir)).toEqual([...SLEEP_DIRS]);
    expect(JSON.stringify(st)).not.toContain("smm_secret");
  });

  it("backs up the harness user's Claude Code directory with the workspace (M4-008b)", () => {
    // A sign-in to Claude Code survives sleep and wake: its config dir is in the sleep backup,
    // which is restored into this same workspace only. It is outside /workspace, so turn
    // checkpoints (which back up /workspace alone) never hold it.
    expect(SLEEP_DIRS).toContain(HARNESS_CLAUDE_DIR);
    expect(HARNESS_CLAUDE_DIR).toBe("/home/harness/.claude");
    expect(HARNESS_CLAUDE_DIR.startsWith("/workspace")).toBe(false);
    expect(SLEEP_DIRS.slice(0, 2)).toEqual(["/workspace", "/home/runner/.sm"]);
  });

  it("backs up the other agents' sign-ins too, outside /workspace (M4-009a)", async () => {
    // Codex, omp and Teumi keep their ChatGPT sign-in under the harness user's home: each dir is
    // in the sleep backup, so a sign-in survives sleep and wake in this same workspace, and none
    // is under /workspace, so no turn checkpoint holds one.
    for (const dir of HARNESS_AGENT_DIRS) {
      expect(SLEEP_DIRS).toContain(dir);
      expect(dir.startsWith("/home/harness/")).toBe(true);
      expect(dir.startsWith("/workspace")).toBe(false);
    }
    expect(HARNESS_AGENT_DIRS).toEqual([
      "/home/harness/.codex",
      "/home/harness/.omp",
      "/home/harness/.teumi",
      "/home/harness/.config/teumi",
    ]);
    // Before the backups, a missing dir is made as harness (so the agent can sign in there
    // later), never as root, and an existing one is left alone.
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    await core.onAlarm();
    expect(port.scripts[0]).toBe(SLEEP_PREPARE_SCRIPT);
    for (const dir of [HARNESS_CLAUDE_DIR, ...HARNESS_AGENT_DIRS]) expect(SLEEP_PREPARE_SCRIPT).toContain(` ${dir}`);
    expect(SLEEP_PREPARE_SCRIPT).toContain('[ -d "$d" ] || install -d -o harness -g harness -m 0700 "$d"');
    expect(SLEEP_PREPARE_SCRIPT.indexOf("/home/harness/.config ")).toBeLessThan(SLEEP_PREPARE_SCRIPT.indexOf("/home/harness/.config/teumi"));
    expect(ok(await core.status()).sleepLog.filter((e) => e.event === "backup").map((e) => e.dir)).toEqual([...SLEEP_DIRS]);
  });

  it("backs up the driven claude agent's sessions too, outside /workspace (M1A-017a)", async () => {
    // The `claude` agent the runner drives keeps its sessions in its own Claude Code config dir
    // (the runner's DRIVEN_CLAUDE_CONFIG_DIR), away from the owner's sign-in: a task's
    // conversation survives sleep and wake in this same workspace, and no turn checkpoint holds it.
    expect(HARNESS_DRIVEN_CLAUDE_DIR).toBe("/home/harness/.config/laelaps/claude-driven");
    expect(SLEEP_DIRS).toContain(HARNESS_DRIVEN_CLAUDE_DIR);
    expect(HARNESS_DRIVEN_CLAUDE_DIR.startsWith("/workspace")).toBe(false);
    expect(HARNESS_DRIVEN_CLAUDE_DIR.startsWith(`${HARNESS_CLAUDE_DIR}/`)).toBe(false);
    // Made as harness before the backups where missing, its parent first.
    expect(SLEEP_PREPARE_SCRIPT).toContain(` /home/harness/.config/laelaps ${HARNESS_DRIVEN_CLAUDE_DIR} `);
    expect(SLEEP_PREPARE_SCRIPT.indexOf("/home/harness/.config ")).toBeLessThan(SLEEP_PREPARE_SCRIPT.indexOf("/home/harness/.config/laelaps "));
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    await core.onAlarm();
    expect(port.scripts[0]).toBe(SLEEP_PREPARE_SCRIPT);
    expect(ok(await core.status()).sleepLog.filter((e) => e.event === "backup").map((e) => e.dir)).toContain(HARNESS_DRIVEN_CLAUDE_DIR);
  });

  it("leaves the kept tools folder out of the sleep backup for now, and still makes it where missing (M4-012a)", async () => {
    // A wake that restored it stopped the container (Dec 28, image-check in preview), so it is
    // not kept across sleep until that passes. It is still made, so installers have it.
    expect(HARNESS_KEPT_TOOLS_DIR).toBe("/home/harness/.local");
    expect(SLEEP_DIRS).not.toContain(HARNESS_KEPT_TOOLS_DIR);
    expect(SLEEP_PREPARE_SCRIPT).toContain(` ${HARNESS_KEPT_TOOLS_DIR}; do`);
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    await core.onAlarm();
    expect(port.scripts[0]).toBe(SLEEP_PREPARE_SCRIPT);
    expect(ok(await core.status()).sleepLog.filter((e) => e.event === "backup").map((e) => e.dir)).not.toContain(HARNESS_KEPT_TOOLS_DIR);
  });

  it("a failed mkdir of the sleep dirs does not stop the sleep", async () => {
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    port.failNext("exec", "no mkdir");
    await core.onAlarm();
    expect(port.running).toBe(false);
    expect(ok(await core.status()).asleep).toBe(true);
  });

  it("a failed backup never stops: it keeps the container and retries later", async () => {
    const { core, port, clock, alarms } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    port.failNext("backup", "r2 down");
    await core.onAlarm();
    expect(port.running).toBe(true);
    expect(port.calls).not.toContain("stop");
    expect(alarms.at(-1)).toBe(clock.now + SLEEP_RETRY_MS);
    const st = ok(await core.status());
    expect(st.asleep).toBe(false);
    expect(st.sleepLog.at(-1)).toMatchObject({ event: "sleep_failed", error: "r2 down" });
  });

  it("start while asleep is refused; stop forgets the sleep", async () => {
    const { core, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    await core.onAlarm();
    const r = await core.start({ image: IMG });
    expect(r.ok ? null : r.error.code).toBe("invalid_state");
    ok(await core.stop());
    expect(ok(await core.status()).asleep).toBe(false);
    ok(await core.start({ image: IMG }));
  });
});

describe("wake", () => {
  async function asleep() {
    const s = setup();
    ok(await s.core.start({ image: IMG, instance: "standard-1", sleepAfterMs: 30_000, env: SECRET }));
    s.clock.now += 30_000;
    await s.core.onAlarm();
    s.port.calls.length = 0;
    return s;
  }

  it("starts the same image, restores every backup, then creates the marker", async () => {
    const { core, port, clock } = await asleep();
    clock.now += 60_000;
    const fresh = { ...SECRET, SM_MACHINE_CREDENTIAL: "smm_fresh" };
    const w = ok(await core.wake({ env: fresh }));
    expect(w).toMatchObject({ state: "running", restored: SLEEP_DIRS.length });
    expect(port.calls).toEqual(["start", "exec", ...SLEEP_DIRS.map(() => "restoreBackup"), "exec", "exec"]);
    // Every folder is made before its backup comes back (a missing parent failed the restore),
    // and after the restores each entry goes back to its owner (Dec 27).
    expect(port.scripts.slice(-2)).toEqual([SLEEP_PREPARE_SCRIPT, WAKE_OWNERS_SCRIPT]);
    expect(port.image).toBe(IMG);
    expect(port.instance).toBe("standard-1");
    expect(port.mode).toBe("runner");
    expect(port.env).toEqual({ ...fresh, [WAKE_MARKER_ENV]: WAKE_MARKER });
    const st = ok(await core.status());
    expect(st).toMatchObject({ state: "running", asleep: false, idleAt: clock.now + 30_000 });
    expect(st.sleepLog.map((e) => e.event).slice(-(SLEEP_DIRS.length + 3))).toEqual([
      "wake_start",
      ...SLEEP_DIRS.map(() => "wake_restore"),
      "wake_owners",
      "wake_ready",
    ]);
    expect(st.sleepLog.find((e) => e.event === "wake_owners")).toMatchObject({ fixed: 0 });
    expect(JSON.stringify(st)).not.toContain("smm_fresh");
  });

  it("wakes on a newer image the hub names, restores onto it and keeps it (M4-001h)", async () => {
    const { core, port } = await asleep();
    const NEW = `${IMG}-new`;
    ok(await core.wake({ env: SECRET, image: NEW }));
    expect(port.image).toBe(NEW);
    expect(port.calls).toEqual(["start", "exec", ...SLEEP_DIRS.map(() => "restoreBackup"), "exec", "exec"]);
    expect(ok(await core.status()).image).toBe(NEW);
  });

  it("a failed wake on a newer image keeps the old one for the next try", async () => {
    const { core, port } = await asleep();
    port.failNext("restoreBackup", "corrupt");
    const r = await core.wake({ env: SECRET, image: `${IMG}-new` });
    expect(r.ok).toBe(false);
    ok(await core.wake({ env: SECRET }));
    expect(port.image).toBe(IMG);
  });

  it("idle mode gets no marker", async () => {
    const { core, port } = await asleep();
    ok(await core.wake({ mode: "idle" }));
    expect(port.calls).toEqual(["start", "exec", ...SLEEP_DIRS.map(() => "restoreBackup"), "exec"]);
    expect(port.env).toBeUndefined();
  });

  it("a failed restore stops the container again and stays asleep", async () => {
    const { core, port } = await asleep();
    port.failNext("restoreBackup", "corrupt");
    const r = await core.wake({ env: SECRET });
    expect(r.ok ? null : r.error.code).toBe("sandbox_error");
    expect(port.running).toBe(false);
    expect(ok(await core.status()).asleep).toBe(true);
    ok(await core.wake({ env: SECRET }));
  });

  it("a nested sleep folder the image lacks is made before its restore", async () => {
    const { core, port } = await asleep();
    ok(await core.wake({ env: SECRET }));
    expect(SLEEP_PREPARE_SCRIPT).toContain(HARNESS_DRIVEN_CLAUDE_DIR);
    expect(SLEEP_PREPARE_SCRIPT).toContain("/home/harness/.config/laelaps");
    expect(port.calls.indexOf("exec")).toBeLessThan(port.calls.indexOf("restoreBackup"));
  });

  it("a failed folder step stops the container again and stays asleep", async () => {
    const { core, port } = await asleep();
    port.shExit = 1;
    const r = await core.wake({ env: SECRET });
    expect(r.ok ? null : r.error.message).toContain("making the sleep folders exited 1");
    expect(port.running).toBe(false);
    expect(ok(await core.status()).asleep).toBe(true);
    ok(await core.wake({ env: SECRET }));
  });

  it("is refused when not asleep", async () => {
    const { core } = setup();
    expect((await core.wake({})).ok).toBe(false);
    ok(await core.start({ image: IMG }));
    expect((await core.wake({})).ok).toBe(false);
  });

  it("a stop after a wake deletes the sleep backups; a stop while asleep keeps them", async () => {
    const woke = await asleep();
    ok(await woke.core.wake({ env: SECRET }));
    expect(woke.port.backups.size).toBe(SLEEP_DIRS.length);
    ok(await woke.core.stop());
    expect(woke.port.backups.size).toBe(0);

    const still = await asleep();
    ok(await still.core.stop());
    expect(still.port.backups.size).toBe(SLEEP_DIRS.length);
  });

  it("the next sleep deletes the previous sleep's backups", async () => {
    const { core, port, clock } = await asleep();
    const first = [...port.backups.keys()];
    ok(await core.wake({ env: SECRET }));
    clock.now += 30_000;
    await core.onAlarm();
    for (const id of first) expect(port.backups.has(id)).toBe(false);
    expect(port.backups.size).toBe(SLEEP_DIRS.length);
  });
});

describe("the Durable Object's alarm", () => {
  it("is set by start and runs the sleep check", async () => {
    const s = env.WORKSPACE.getByName("sleep-alarm");
    ok(await s.start({ image: IMG, sleepAfterMs: 5_000 }));
    await runInDurableObject(s, async (_inst: WorkspaceDO, state) => {
      expect(await state.storage.getAlarm()).not.toBeNull();
    });
    // Not idle yet: the alarm runs, finds activity, and leaves the workspace running.
    expect(await runDurableObjectAlarm(s)).toBe(true);
    expect(ok(await s.status()).state).toBe("running");
    ok(await s.touch({}));
  });
});

describe("a container that stops on its own (Dec 29)", () => {
  // Cloudflare stops a container shortly after its DO goes quiet unless the DO set an inactivity
  // timeout, and a DO restarted by a deploy has none. The Ideas computer stopped that way at
  // 17:21Z: no sleep backup, the DO said "not asleep", and nothing could wake it.
  it("every start, wake, activity and alarm sets the timeout past the sleep time", async () => {
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    expect(port.timeout).toBe(30_000 + KEEP_MARGIN_MS);
    port.timeout = null; // as a deploy's restart leaves it
    clock.now += 10_000;
    await core.onAlarm();
    expect(port.timeout).toBe(30_000 + KEEP_MARGIN_MS);
    port.timeout = null;
    ok(await core.touch());
    expect(port.timeout).toBe(30_000 + KEEP_MARGIN_MS);
    port.timeout = null;
    await core.resumed();
    expect(port.timeout).toBe(30_000 + KEEP_MARGIN_MS);
    // Woken, it gets one again.
    clock.now += 30_000;
    await core.onAlarm();
    expect(port.running).toBe(false);
    ok(await core.wake({ env: SECRET }));
    expect(port.timeout).toBe(30_000 + KEEP_MARGIN_MS);
  });

  it("is never shorter than the sleep, and never past the runtime's 6 hours", async () => {
    const long = setup();
    ok(await long.core.start({ image: IMG, sleepAfterMs: 24 * 3_600_000 }));
    expect(long.port.timeout).toBe(KEEP_MAX_MS);
    const never = setup();
    ok(await never.core.start({ image: IMG, sleepAfterMs: 0 }));
    expect(never.port.timeout).toBe(KEEP_MAX_MS);
  });

  it("idle still sleeps with its backups, also after a restart cleared the timeout", async () => {
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    port.timeout = null; // a deploy restarted the DO; the container still runs
    clock.now += 31_000;
    await core.onAlarm();
    expect(port.running).toBe(false);
    const st = ok(await core.status());
    expect(st).toMatchObject({ asleep: true });
    expect(st.sleepLog.filter((e) => e.event === "backup")).toHaveLength(SLEEP_DIRS.length);
    expect(st.sleepLog.some((e) => e.event === "lost")).toBe(false);
  });

  it("counts as asleep, so a wake brings it back from the last sleep and the newest checkpoint", async () => {
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000, env: SECRET }));
    clock.now += 30_000;
    await core.onAlarm(); // a real sleep: every folder backed up
    ok(await core.wake({ env: SECRET }));
    const slept = new Map([...port.backups.values()].map((h) => [h.dir, h.id]));
    // A turn settles: the hub backs /workspace up for its checkpoint.
    const turn = ok(await core.backup({ dir: "/workspace" })).handle;
    port.vanish();
    const st = ok(await core.status());
    expect(st).toMatchObject({ state: "stopped", asleep: true });
    expect(st.sleepLog.at(-1)).toMatchObject({ event: "lost" });
    port.restoredTo.clear();
    port.calls.length = 0;
    const w = ok(await core.wake({ env: SECRET }));
    expect(w).toMatchObject({ state: "running", restored: SLEEP_DIRS.length });
    expect(port.restoredTo.has(turn.id)).toBe(true);
    expect(port.restoredTo.has(slept.get("/workspace") as string)).toBe(false);
    for (const dir of SLEEP_DIRS.filter((d) => d !== "/workspace")) {
      expect(port.restoredTo.has(slept.get(dir) as string)).toBe(true);
    }
    // The checkpoint's backup is the hub's: no sleep or stop here deletes it.
    clock.now += 30_000;
    await core.onAlarm();
    ok(await core.wake({ env: SECRET }));
    ok(await core.stop());
    expect(port.backups.has(turn.id)).toBe(true);
  });

  it("one lost before the DO kept track wakes with the hub's newest checkpoint, if newer than the sleep", async () => {
    async function lostAfterSleep() {
      const s = setup();
      ok(await s.core.start({ image: IMG, sleepAfterMs: 30_000, env: SECRET }));
      s.clock.now += 30_000;
      await s.core.onAlarm(); // the last sleep, at 1_030_000
      ok(await s.core.wake({ env: SECRET }));
      const slept = new Map([...s.port.backups.values()].map((h) => [h.dir, h.id]));
      // The hub's checkpoint, made outside this DO's record (as on the old code).
      const hubs = { id: "bak-hub", dir: "/workspace", size: 1, sha256: "0".repeat(64), format: "tar+zstd/1" };
      s.port.backups.set(hubs.id, hubs);
      s.port.vanish();
      s.clock.now += 60_000;
      expect(ok(await s.core.status()).asleep).toBe(true);
      s.port.restoredTo.clear();
      return { ...s, slept, hubs };
    }
    // Newer than the sleep: it comes back in place of the sleep's /workspace, and stays the hub's.
    const a = await lostAfterSleep();
    ok(await a.core.wake({ env: SECRET, newestCheckpoint: { handle: a.hubs, at: new Date(1_040_000).toISOString() } }));
    expect(a.port.restoredTo.has(a.hubs.id)).toBe(true);
    expect(a.port.restoredTo.has(a.slept.get("/workspace") as string)).toBe(false);
    a.clock.now += 30_000;
    await a.core.onAlarm();
    ok(await a.core.wake({ env: SECRET }));
    ok(await a.core.stop());
    expect(a.port.backups.has(a.hubs.id)).toBe(true);
    // Older than the sleep: the sleep's /workspace stays.
    const b = await lostAfterSleep();
    ok(await b.core.wake({ env: SECRET, newestCheckpoint: { handle: b.hubs, at: new Date(1_020_000).toISOString() } }));
    expect(b.port.restoredTo.has(b.hubs.id)).toBe(false);
    expect(b.port.restoredTo.has(b.slept.get("/workspace") as string)).toBe(true);
    // A malformed one is ignored.
    const c = await lostAfterSleep();
    ok(await c.core.wake({ env: SECRET, newestCheckpoint: { handle: {}, at: "never" } }));
    expect(c.port.restoredTo.has(c.slept.get("/workspace") as string)).toBe(true);
  });

  it("one that never slept wakes from its newest checkpoint alone", async () => {
    const { core, port } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000, env: SECRET }));
    const turn = ok(await core.backup({ dir: "/workspace" })).handle;
    port.vanish();
    expect(ok(await core.status()).asleep).toBe(true);
    const w = ok(await core.wake({ env: SECRET }));
    expect(w.restored).toBe(1);
    expect(port.restoredTo.has(turn.id)).toBe(true);
    expect(port.mode).toBe("runner");
  });

  it("a stop keeps its backups, and an explicit stop is never taken for lost", async () => {
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    await core.onAlarm();
    ok(await core.wake({ env: SECRET }));
    port.vanish();
    ok(await core.stop());
    expect(port.backups.size).toBe(SLEEP_DIRS.length);
    const st = ok(await core.status());
    expect(st).toMatchObject({ state: "stopped", asleep: false });
    // Stopped by hand, it starts fresh.
    ok(await core.start({ image: IMG }));
  });
});

describe("what a sleep stopped (Dec 29)", () => {
  it("is recorded before the sleep backup, names and ports only", async () => {
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000 }));
    clock.now += 30_000;
    port.calls.length = 0;
    await core.onAlarm();
    expect(port.scripts).toContain(SLEEP_RECORD_SCRIPT);
    expect(port.calls.indexOf("exec")).toBeLessThan(port.calls.indexOf("backup"));
    expect(SLEEP_RECORD_SCRIPT).toContain("/comm");
    expect(SLEEP_RECORD_SCRIPT).not.toContain("cmdline");
    expect(SLEEP_RECORD_SCRIPT).toContain(`f=${SLEEP_RECORD_PATH}`);
    expect(SLEEP_RECORD_PATH.startsWith("/home/runner/.sm/")).toBe(true);
  });

  it("a wake from older backups drops the old record, so no old list is taken for current", async () => {
    const { core, port, clock } = setup();
    ok(await core.start({ image: IMG, sleepAfterMs: 30_000, env: SECRET }));
    clock.now += 30_000;
    await core.onAlarm();
    ok(await core.wake({ env: SECRET }));
    port.vanish();
    ok(await core.status());
    port.calls.length = 0;
    ok(await core.wake({ env: SECRET }));
    expect(port.calls.filter((c) => c === "exec").length).toBe(4);
    // An ordinary wake keeps the record for the runner.
    const plain = setup();
    ok(await plain.core.start({ image: IMG, sleepAfterMs: 30_000, env: SECRET }));
    plain.clock.now += 30_000;
    await plain.core.onAlarm();
    plain.port.calls.length = 0;
    ok(await plain.core.wake({ env: SECRET }));
    expect(plain.port.calls.filter((c) => c === "exec").length).toBe(3);
  });
});

describe("the Durable Object's alarm while it runs (Dec 29)", () => {
  it("comes at least every KEEP_CHECK_MS, so a restarted DO sets the timeout soon", async () => {
    const s = env.WORKSPACE.getByName("keep-check");
    ok(await s.start({ image: IMG, sleepAfterMs: 600_000 }));
    await runInDurableObject(s, async (_inst: WorkspaceDO, state) => {
      const at = await state.storage.getAlarm();
      expect(at).not.toBeNull();
      expect((at as number) - Date.now()).toBeLessThanOrEqual(KEEP_CHECK_MS);
    });
    expect(await runDurableObjectAlarm(s)).toBe(true);
    expect(ok(await s.status()).state).toBe("running");
    await runInDurableObject(s, async (_inst: WorkspaceDO, state) => {
      expect(await state.storage.getAlarm()).not.toBeNull();
    });
  });
});

describe("wake owners (Dec 27)", () => {
  it("gives every restored folder of the runner and the agent back to its user, after the restores", () => {
    expect(WAKE_OWNERS_SCRIPT).toContain("fix runner /home/runner/.sm");
    for (const dir of SLEEP_DIRS.filter((d) => d.startsWith("/home/harness/"))) {
      expect(WAKE_OWNERS_SCRIPT).toContain(` ${dir}`);
    }
    expect(WAKE_OWNERS_SCRIPT).toContain("fix harness /workspace");
    expect(WAKE_OWNERS_SCRIPT).toContain('! -user "$u" -exec chown -h "$u:$u"');
  });
});
