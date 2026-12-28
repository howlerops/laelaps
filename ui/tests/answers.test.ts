// A question with its answers at the end of what an agent said (ui/answers.ts).
import { expect, test } from "nsh/test";
import { answersIn, asked } from "../answers";
import type { Item } from "../transcript";

test("a question with a numbered list under it has answers", () => {
  expect(answersIn("It's on the page.\n\nWho is it for?\n\n1. Just **me**\n2. A `team`\n3) [Anyone](https://x.y)\n")).toEqual({ before: "It's on the page.\n\nWho is it for?", answers: ["Just me", "A team", "Anyone"] });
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
  ])
    expect(answersIn(text)).toBe(null);
});

test("only what was said last waits for an answer", () => {
  const say = (id: string, kind: string, text: string, open = false) => ({ id, key: id, kind, seq: 1, text, open }) as Item;
  const question = say("a", "text", "Which?\n1. This\n2. That");
  const run = { id: "r", key: "r", kind: "run", seq: 2 } as Item;
  expect(asked([question, run]).answers).toEqual(["This", "That"]);
  expect(asked([question, run]).items[0]!.text).toBe("Which?");
  expect(asked([question, say("b", "user", "This")])).toEqual({ items: [question, say("b", "user", "This")], answers: [] });
  expect(asked([say("a", "text", "Which?\n1. This\n2. That", true)]).answers).toEqual([]);
});
