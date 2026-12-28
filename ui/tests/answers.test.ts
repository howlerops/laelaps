// A question with its answers at the end of what an agent said (ui/answers.ts).
import { expect, test } from "nsh/test";
import { answersIn, asked } from "../answers";
import type { Item } from "../transcript";

test("a question with a numbered list under it has answers", () => {
  expect(answersIn("It's on the page.\n\nWho is it for?\n\n1. Just **me**\n2. A `team`\n3) Anyone\n")).toEqual({ before: "It's on the page.\n\nWho is it for?", answers: ["Just me", "A team", "Anyone"] });
  expect(answersIn("**Which one first?**\n1. This\n\n2. That")?.answers).toEqual(["This", "That"]);
});

test("anything else reads as it is", () => {
  for (const text of [
    "",
    "Who is it for?",
    "I did three things.\n1. This\n2. That",
    "Who is it for?\n1. Only me",
    "Who is it for?\n1. Me\n2. You\n\nTell me.",
    "Who is it for?\n2. Me\n3. You",
    "Who is it for?\n1. Me\n1. You",
    `Which?\n1. ${"long ".repeat(40)}\n2. Short`,
    `Which?\n${[1, 2, 3, 4, 5, 6, 7].map((n) => `${n}. It`).join("\n")}`,
    "Who is it for?\n- Me\n- You",
    "Can you answer these?\n1. Which database do you use?\n2. Who signs in?",
    "Two things:\n1. Which database?\n   1. Postgres\n   2. MySQL\n2. Which cloud?\n   1. AWS\n   2. Fly",
    "Which?\n1. This\n   1. That",
  ])
    expect(answersIn(text)).toBe(null);
});

test("names and links are not lost with the Markdown", () => {
  expect(answersIn("Which file?\n1. __init__.py\n2. my__var__x\n3. *SQLite* and *files*\n4. __Both__")?.answers).toEqual(["__init__.py", "my__var__x", "SQLite and files", "Both"]);
  const text = "Which one first?\n1. [PR 12](https://x.y/12)\n2. [PR 13](https://x.y/13)";
  expect(answersIn(text)).toEqual({ before: text, answers: ["PR 12", "PR 13"] });
});

test("only what was said last waits for an answer", () => {
  const say = (id: string, kind: string, text: string, open = false) => ({ id, key: id, kind, seq: 1, text, open }) as Item;
  const question = say("a", "text", "Which?\n1. This\n2. That");
  const run = { id: "r", key: "r", kind: "run", seq: 2 } as Item;
  expect(asked([question, run]).answers).toEqual(["This", "That"]);
  expect(asked([question, run]).items[0]!.text).toBe("Which?");
  expect(asked([question, say("b", "user", "This")])).toEqual({ items: [question, say("b", "user", "This")], answers: [], key: "" });
  expect(asked([question, { ...run, status: "error" } as Item]).answers).toEqual([]);
  expect(asked([say("a", "text", "Which?\n1. This\n2. That", true)]).answers).toEqual([]);
  // In a task the text stays whole, and what an agent did or wants done is no choice.
  expect(asked([question], true)).toEqual({ items: [question], answers: ["This", "That"], key: "a" });
  for (const q of ["What changed?", "Can you check it on your side?"]) expect(asked([say("a", "text", `${q}\n1. Open the app\n2. Press Save`)], true).answers).toEqual([]);
});
