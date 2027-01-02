// The app mark (docs/ux/standard.md §7): the sprite at 1x in the sidebar's 20 px slot and at 2x on
// the sign-in card, hidden from screen readers (the name is written beside it); in a terminal
// (`--target tui`) the 6 × 2 badge as one row of six `▀` Cells in the grid's own colours.
import { expect, open, test } from "nsh/test";
import MARK from "../icons/laelaps-mark.json";
import { askHub } from "./askhub";

type App = Awaited<ReturnType<typeof open>>;
type Cell = { symbol: string; fg: string; bg: string };

const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const HUB = "https://hub.test";
const network = {
  [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
  [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
};
const signedIn = () => open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": SESSION }, network, width: 1440, height: 900 });

/** The terminal's Cells by row (`nsh-tui-cells` JSON) under `--target tui`; null elsewhere (a PNG
 * on graphical targets, nothing headless). */
async function cells(app: App): Promise<Cell[][] | null> {
  let bytes: Uint8Array;
  try {
    bytes = await app.screenshot();
  } catch {
    return null;
  }
  if (!bytes || bytes.length === 0 || bytes[0] !== 0x7b) return null;
  const shot = JSON.parse(new TextDecoder().decode(bytes));
  return shot.format === "nsh-tui-cells" ? shot.rows : null;
}

test("the sign-in card shows the mark at 2x, hidden from screen readers, and no letter tile", async () => {
  const app = await open("../App.tsx", { storage: {} });
  await askHub(app);
  if (await cells(app)) return; // the terminal: the badge test below
  expect(app.layout("id:app-mark")).toMatchObject({ width: 32, height: 32 });
  expect(app.accessibility("id:app-mark")).toBe(null);
  expect(app.count("text:L")).toBe(0);
});

test("the sidebar's header shows the mark at 1x in its 20 px slot, beside the name", async () => {
  const app = await signedIn();
  await app.waitFor("id:sidebar");
  expect(app.count("text:Laelaps")).toBe(1);
  if (await cells(app)) return;
  // The header's is the first; the home has its own, larger.
  expect(app.layout("id:app-mark >> nth=0")).toMatchObject({ width: 20, height: 20 });
  expect(app.accessibility("id:app-mark >> nth=0")).toBe(null);
});

test("in a terminal the mark is the badge: six ▀ Cells, the top row over the bottom one", async () => {
  const app = await signedIn();
  await app.waitFor("id:sidebar");
  const rows = await cells(app);
  if (!rows) return; // not a terminal
  const box = app.layout("id:app-mark >> nth=0");
  expect(box).toMatchObject({ width: 48, height: 16 });
  const [x0, y0] = [Math.round((box?.x ?? 0) / 8), Math.round((box?.y ?? 0) / 16)];
  const badge = rows[y0].slice(x0, x0 + 6);
  const palette: Record<string, string> = MARK.palette;
  const [top, bottom] = MARK.badge;
  expect(badge.map((c) => c.symbol).join("")).toBe("▀▀▀▀▀▀");
  // Colours as nsh writes them: "#rrggbb" in true colour, "indexed:n" on a 256-colour terminal.
  const truecolor = badge[0].fg.startsWith("#");
  badge.forEach((cell, i) => {
    if (truecolor) {
      expect(cell.fg).toBe(palette[top[i]].toLowerCase());
      expect(cell.bg).toBe(palette[bottom[i]].toLowerCase());
    } else {
      expect(cell.fg).toMatch(/^indexed:\d+$/);
      expect(cell.bg).toMatch(/^indexed:\d+$/);
    }
  });
  // The name follows the badge.
  expect(rows[y0].map((c) => c.symbol).join("")).toContain("▀▀▀▀▀▀ Laelaps");
});
