// A message with a long label on it, an answer with lines of its own, and an idea's page, alone on a
// page: answer-lines.test.tsx measures them.
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { Transcript } from "../components";
import { Reading } from "../screens/Idea";
import type { Item } from "../transcript";

export const LABEL = 'The page of "A page where our soccer group says who can play this Saturday and who brings the ball", version 12';
const NAME = `${"a-photo-with-a-name-that-never-ends-".repeat(8)}.jpg`;
const text = (key: string, words: string): Item => ({ id: `text:${key}`, key, kind: "text", seq: 1, text: words });
const items: Item[] = [
  { id: "user:m1", key: "m1", kind: "user", seq: 1, text: "Show me", files: [LABEL] },
  { id: "user:m2", key: "m2", kind: "user", seq: 1, text: "And this", files: [NAME, "a.txt"] },
  text("one", "1"),
  text("lines", "1\n2\n3\n4\n5"),
  text("paragraphs", "1\n\n2"),
  text("item", "- a"),
  text("list", "- a\n- b\n- c"),
  text("item-lines", "- a\n  more"),
  text("row", "| a | b |\n| --- | --- |\n| 1 | 2 |"),
  text("code", "```\n1\n2\n3\n```"),
  text("long", "word ".repeat(60).trim()),
];

function Alone() {
  return (
    <View class="flex-1 gap-4 bg-background p-4">
      <Transcript items={items} running={false} agent="Teumi" />
      <Reading testID="page-one" text="1" />
      <Reading testID="page-lines" text={"1\n2\n3"} />
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
