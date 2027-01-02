// The shared list of actions (ui/actionList.ts) against the screens and the hub: `node --test
// ui/actions.test.mjs`. It fails when a button on an idea's pages names no action, when an action is on
// no screen, and when Teumi has a tool that a person has no button for.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { ACTIONS } from "./actionList.ts";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const SCREENS = ["AddTo", "Answers", "Ask", "Build", "Comments", "Detours", "Idea", "IdeaFiles", "Ideas", "Moments", "NextStep", "Recorder", "Recordings", "Sketches", "Talk", "Together", "Trash", "Wordings"];
/** Screens from before the list: their commands are in App.tsx, and they move here one at a time.
 * TaskBox is a part of Home and Files one of Session (M7-019). Repos is a Settings page (M1A-017e).
 * CloudSetup only signs in, which is not on the list. Context keeps what was agreed per repo (CTX-005),
 * and its command is in App.tsx. Picks is a part of Session (TASK-002). Underway only places the rows of IdeaFiles and Recorder. */
const LATER = ["AppCard", "Approval", "CloudSetup", "Context", "Customize", "Device", "Files", "Home", "LiveApp", "LiveApps", "Machine", "Members", "Mods", "NewTask", "Picks", "PullCards", "Repos", "Session", "Settings", "Setup", "SignIn", "Starting", "TaskBox", "Terminal", "ThisMac", "Underway", "Workspaces", "signins"];
/** They answer what the page just asked, and mean nothing without the question. */
const ANSWERS = ["idea-dialog-no", "idea-dialog-yes", "purge-${props.what}-no", "purge-${props.what}-yes"];

/** A second button for what another on the same screen offers: once in the palette is enough. */
const TWICE = { "ask-lost-new": "start-over" };

/** Ways to a page, which App.tsx has a command for on every screen: the button, and that command. */
const WAYS = { "ideas-open": "ideas" };

/** Every tag of these names, whole: from `<` to its own `>`. */
function tags(source, names) {
  const found = [];
  for (const start of source.matchAll(new RegExp(`<(${names.join("|")})\\b`, "g"))) {
    let depth = 0;
    let at = start.index;
    for (; at < source.length; at++) {
      if (source[at] === "{") depth++;
      else if (source[at] === "}") depth--;
      else if (source[at] === ">" && depth === 0) break;
    }
    found.push({ name: start[1], text: source.slice(start.index, at + 1) });
  }
  return found;
}
const actionOf = (tag) => /\baction="([^"]+)"/.exec(tag.text)?.[1];
/** What Teumi offers next is a button for each step of ui/next.ts, whose ids are actions. */
const STEP = "action={props.step.id}";
const steps = [...read("./next.ts").matchAll(/: Step = \{ id: "([^"]+)"/g)].map((m) => m[1]);
const idOf = (tag) => /testID=(?:"([^"]+)"|\{`([^`]+)`\})/.exec(tag.text)?.slice(1).find(Boolean) ?? tag.text;
/** What an attribute's braces hold. */
function braces(text, name) {
  const from = text.indexOf(`${name}={`) + name.length + 2;
  if (from < name.length + 2) return undefined;
  let depth = 1;
  let at = from;
  for (; depth > 0 && at < text.length; at++) depth += text[at] === "{" ? 1 : text[at] === "}" ? -1 : 0;
  return text.slice(from, at - 1);
}

const sources = SCREENS.map((name) => [name, read(`./screens/${name}.tsx`)]);

test("every button on an idea's pages names its action", () => {
  for (const [name, source] of sources) {
    const buttons = tags(source, ["Button", "IconButton", "RowButton", "BaseButton", "ListRow"]);
    assert.ok(buttons.length > 0 || tags(source, ["Offer"]).length > 0, name);
    for (const tag of buttons) {
      if (tag.text.includes(STEP)) continue;
      if (ANSWERS.includes(idOf(tag))) continue;
      if (idOf(tag) in TWICE) assert.ok(buttons.some((other) => actionOf(other) === TWICE[idOf(tag)]));
      else if (idOf(tag) in WAYS) assert.ok(read("./App.tsx").includes(`id: "${WAYS[idOf(tag)]}", label:`));
      else assert.ok(actionOf(tag), `${name}.tsx: ${idOf(tag)} has no action. Add one to ui/actionList.ts.`);
    }
    // A menu's entries are not on the screen until it opens: an Offer beside it does the same.
    const offers = tags(source, ["Offer"]).map((tag) => braces(tag.text, "run"));
    for (const tag of tags(source, ["MenuItem"])) assert.ok(offers.includes(braces(tag.text, "onSelect")), `${name}.tsx: the menu's ${idOf(tag)} has no Offer that does the same.`);
  }
});

test("every action is on the list, and every one on the list can be done", () => {
  const used = new Set(steps);
  assert.ok(steps.length > 3 && read("./screens/NextStep.tsx").includes(STEP));
  for (const [, source] of sources) {
    for (const tag of tags(source, ["Button", "IconButton", "RowButton", "ListRow", "Offer"])) if (actionOf(tag)) used.add(actionOf(tag));
    for (const [, id] of source.matchAll(/\boffer\(\{ id: "([^"]+)"/g)) used.add(id);
  }
  for (const id of used) assert.ok(id in ACTIONS, `${id} is not in ui/actionList.ts`);
  for (const id of Object.keys(ACTIONS)) {
    assert.ok(used.has(id), `${id} is on the list, and no button does it`);
    assert.match(id, /^[a-z0-9][a-z0-9-]{0,63}$/, "keys.json takes no such command");
  }
});

test("a button whose words change has a name for each of them", () => {
  for (const [name, source] of sources) {
    for (const tag of tags(source, ["Button"])) {
      const label = ACTIONS[actionOf(tag)]?.label;
      if (typeof label !== "object") continue;
      const says = [...(braces(tag.text, "label") ?? "").matchAll(/[?:] "([^"]+)"/g)].map((m) => m[1]);
      assert.deepEqual(says.sort(), Object.keys(label).sort(), `${name}.tsx: ${idOf(tag)}`);
    }
  }
});

test("Teumi's tools are on the list", () => {
  const tools = new Set([...read("../crates/hub/src/ideas/agent.rs").matchAll(/"name": "(idea_[a-z_]+)"/g)].map((m) => m[1]));
  const listed = new Set(Object.values(ACTIONS).flatMap((action) => action.tools ?? []));
  assert.ok(tools.size > 0);
  assert.deepEqual([...listed].sort(), [...tools].sort());
});

test("no two keys are the same, and none is one the app has", () => {
  const app = Object.values(JSON.parse(read("./schema/defaults/keys.json"))).filter(Boolean);
  const all = [...app, "mod+enter", ...Object.values(ACTIONS).flatMap((action) => action.keys ?? [])];
  assert.equal(new Set(all).size, all.length);
});

test("a new screen is looked at", () => {
  const files = readdirSync(new URL("./screens/", import.meta.url)).filter((f) => f.endsWith(".tsx")).map((f) => f.slice(0, -4));
  assert.deepEqual(files.filter((f) => !SCREENS.includes(f) && !LATER.includes(f)), []);
});
