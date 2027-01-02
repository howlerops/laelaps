import { expect, test } from "nsh/test";
import { macLine } from "../macApp";
import { macHint, shortPath } from "../screens/ThisMac";
import { addedTo, type Around, type Child, codeIn, type MacState, reason, thisMac } from "../thisMac";

/** A program that says and ends what the test tells it to. */
function program() {
  const hear: Record<string, ((value: never) => void)[]> = { stdout: [], stderr: [], exit: [] };
  const child = {
    killed: false,
    on(event: string, f: (value: never) => void) {
      hear[event]!.push(f);
    },
    kill() {
      child.killed = true;
      child.end(null);
    },
    say: (line: string) => hear.stdout!.forEach((f) => f(line as never)),
    end: (code: number | null) => hear.exit!.forEach((f) => f({ code } as never)),
  };
  return child;
}

function mac(status: string) {
  const at = {
    status,
    now: 0,
    started: [] as { args: string[]; child: ReturnType<typeof program> }[],
    approved: [] as string[][],
    waits: [] as { ms: number; then: () => void; off: boolean }[],
    refuse: null as Error | null,
  };
  const around: Around = {
    start(args) {
      const child = program();
      at.started.push({ args, child });
      return child as unknown as Child;
    },
    run: async () => ({ code: 0, stdout: at.status, stderr: "" }),
    hub: () => "https://hub.example.com",
    others: (machine) => machine === "mch_theirs",
    approve: async (code, name) => {
      if (at.refuse) throw at.refuse;
      at.approved.push([code, name]);
    },
    name: async () => "Studio",
    wait(ms, then) {
      const one = { ms, then, off: false };
      at.waits.push(one);
      return () => {
        one.off = true;
      };
    },
  };
  return { at, it: thisMac(around, () => at.now) };
}

const ADDED = "hub:        https://hub.example.com\nmachine:    mch_1\ncredential: present\n";
const NONE = "credential: none (run `sm login --hub <url>`)\n";
const turns = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

test("reads the code, the hub and the reason from what the program prints", () => {
  expect(codeIn("    ABCD-2345")).toBe("ABCD-2345");
  expect(codeIn("open https://hub.example.com/device?user_code=ABCD-2345")).toBe(null);
  expect(addedTo(ADDED)).toBe("https://hub.example.com");
  expect(addedTo(NONE)).toBe(null);
  expect(reason(["connected", "Error: the hub is gone", ""])).toBe("the hub is gone");
});

test("a Mac that is added runs at once, in the folder chosen", async () => {
  const { at, it } = mac(ADDED);
  await it.resume("/Users/a/code");
  expect(at.started.map((s) => s.args)).toEqual([["rc", "--app", "--dir", "/Users/a/code"]]);
  expect(it.state().at).toBe("on");
});

test("the button adds a new Mac: the code it shows is approved here, then it runs", async () => {
  const { at, it } = mac(NONE);
  const connecting = it.connect();
  await turns();
  expect(at.started[0]!.args).toEqual(["login", "--hub", "https://hub.example.com", "--yes"]);
  expect(it.state().at).toBe("adding");
  at.started[0]!.child.say("    ABCD-2345");
  at.started[0]!.child.say("    ABCD-2345");
  at.started[0]!.child.end(0);
  await connecting;
  expect(at.approved).toEqual([["ABCD-2345", "Studio"]]);
  expect(at.started[1]!.args).toEqual(["rc", "--app"]);
  expect(it.state().at).toBe("on");
});

test("a start by itself adds nothing, and a Mac of another hub stays with it", async () => {
  const none = mac(NONE);
  await none.it.resume();
  expect(none.it.state()).toEqual({ at: "left", hub: "" });
  const other = mac(ADDED.replace("hub.example.com", "other.example.com"));
  await other.it.connect();
  expect(other.it.state()).toEqual({ at: "left", hub: "https://other.example.com" });
  expect(none.at.started.length + other.at.started.length).toBe(0);
});

test("a Mac somebody else added before is added again, for who is signed in now", async () => {
  const { at, it } = mac(ADDED.replace("mch_1", "mch_theirs"));
  await it.resume();
  expect(it.state()).toEqual({ at: "left", hub: "" });
  void it.connect();
  await turns();
  expect(at.started[0]!.args[0]).toBe("login");
});

test("an approval the hub refuses says why and ends the login", async () => {
  const { at, it } = mac(NONE);
  at.refuse = new Error("Your role does not allow that.");
  const connecting = it.connect();
  await turns();
  at.started[0]!.child.say("    ABCD-2345");
  await connecting;
  expect(at.started[0]!.child.killed).toBe(true);
  expect(it.state()).toEqual({ at: "failed", why: "Your role does not allow that." });
});

test("it starts again after it stops, less often each time, and soon again after a good run", async () => {
  const { at, it } = mac(ADDED);
  await it.resume();
  for (const ms of [1_000, 3_000, 10_000, 30_000, 60_000, 60_000]) {
    at.started.at(-1)!.child.say("Error: no network");
    at.started.at(-1)!.child.end(1);
    expect(it.state()).toEqual({ at: "again", why: "no network" });
    expect(at.waits.at(-1)!.ms).toBe(ms);
    at.waits.at(-1)!.then();
    await turns();
    expect(it.state().at).toBe("on");
  }
  at.now += 120_000;
  at.started.at(-1)!.child.end(1);
  expect(at.waits.at(-1)!.ms).toBe(1_000);
});

test("a terminal that does it already is left alone and looked for again", async () => {
  const { at, it } = mac(ADDED);
  await it.resume();
  at.started[0]!.child.say("Error: another `sm rc` is running on /Users/a/.local/state/laelaps");
  at.started[0]!.child.end(1);
  expect(it.state()).toEqual({ at: "elsewhere" });
  expect(at.waits[0]!.ms).toBe(60_000);
});

test("stop ends the program and nothing starts after it", async () => {
  const { at, it } = mac(ADDED);
  await it.resume();
  it.stop();
  expect(at.started[0]!.child.killed).toBe(true);
  expect(it.state()).toEqual({ at: "off" });
  expect(at.waits.length).toBe(0);
});

test("every state says what it means or what to do", () => {
  for (const state of [{ at: "off" }, { at: "adding" }, { at: "on" }, { at: "again", why: "" }, { at: "elsewhere" }, { at: "left", hub: "" }, { at: "left", hub: "https://x.test" }] as MacState[]) {
    expect(macHint(state).length > 10).toBe(true);
    expect(macLine(state).length > 10).toBe(true);
  }
  expect(shortPath("/Users/ada/code/shop")).toBe("~/code/shop");
  expect(shortPath("/Volumes/Work")).toBe("/Volumes/Work");
});
