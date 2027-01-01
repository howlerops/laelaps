// What an answer and an idea's page look like line by line, and the labels under a message (docs/ux/standard.md §6).
import { expect, open, test } from "nsh/test";

const sizes = { wide: { width: 1440, height: 2400 }, phone: { width: 390, height: 2400 } };
type App = Awaited<ReturnType<typeof open>>;
const high = (app: App, id: string) => app.layout(`id:${id}`)?.height ?? 0;

for (const size of ["wide", "phone"] as const) {
  test(`${size}: a line that an answer ended stays a line, and the rest is as it was`, async () => {
    const app = await open("./AnswerAlone.tsx", sizes[size]);
    await app.waitFor("id:msg-lines");
    const line = high(app, "msg-one");
    expect(line > 0).toBe(true);
    // Each of the five on its own, and a paragraph's gap is at most one line (exactly one in a terminal).
    expect(Math.round(high(app, "msg-lines") / line)).toBe(5);
    expect(high(app, "msg-paragraphs") > 2 * line).toBe(true);
    expect(high(app, "msg-paragraphs") <= 3 * line).toBe(true);
    expect(high(app, "msg-list") > 2.9 * high(app, "msg-item")).toBe(true);
    expect(Math.round(high(app, "msg-item-lines") / high(app, "msg-item"))).toBe(2);
    expect(app.shows("id:msg-row")).toBe(true);
    expect(app.shows("id:msg-code")).toBe(true);
    // A paragraph with no line of its own still runs as wide as there is room.
    expect(high(app, "msg-long") > line).toBe(true);
    expect(Math.round(high(app, "page-lines") / high(app, "page-one"))).toBe(3);
  });

  test(`${size}: a label under a message is never wider than the message`, async () => {
    const app = await open("./AnswerAlone.tsx", sizes[size]);
    await app.waitFor("id:msg-m2");
    for (const [message, labels] of [["m1", 1], ["m2", 2]] as const) {
      const band = app.layout(`id:msg-${message}`)!;
      expect(app.count(`id:file-of-${message}`)).toBe(labels);
      for (let n = 0; n < labels; n += 1) {
        const label = app.layout(`id:file-of-${message} >> nth=${n}`)!;
        expect(label.x >= band.x && label.x + label.width <= band.x + band.width).toBe(true);
        expect(label.y + label.height <= band.y + band.height).toBe(true);
      }
    }
    // A short one is as wide as its name.
    expect(app.layout("id:file-of-m2 >> nth=1")!.width < 80).toBe(true);
  });
}
