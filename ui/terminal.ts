// The workspace terminal's output as lines of plain text (M7-012a): enough of a terminal to show
// Claude Code's sign-in, which prints a URL and may ask for a pasted code, and nothing more. It
// keeps lines, a cursor and the escape sequences Claude Code's screen redraws use (cursor up and
// down, to a column, erase in line and in display); colours and every other sequence are dropped.
// OSC 8 hyperlinks are kept as links. No full terminal emulator (that is M7-012).
//
// Pure: no nsh imports, so the tests run it as it is.

export type Screen = {
  lines: string[];
  row: number;
  col: number;
  /** An escape sequence cut off at the end of the last chunk, finished by the next one. */
  rest: string;
  /** URLs of OSC 8 hyperlinks, oldest first, each once. */
  links: string[];
};

/** Most lines kept; older ones scroll away. */
export const MAX_LINES = 1000;
/** The rows the terminal is opened with (hub.ts `terminalUrl`): where absolute positions count from. */
export const SCREEN_ROWS = 50;
const ESC = "\x1b";

export const blankScreen = (): Screen => ({ lines: [""], row: 0, col: 0, rest: "", links: [] });

/** Where an escape sequence that starts at `at` ends (the index after it), or -1 when the text
 * ends first. */
function sequenceEnd(text: string, at: number): number {
  const kind = text[at + 1];
  if (kind === undefined) return -1;
  if (kind === "[") {
    for (let i = at + 2; i < text.length; i += 1) {
      const code = text.charCodeAt(i);
      if (code >= 0x40 && code <= 0x7e) return i + 1;
    }
    return -1;
  }
  if (kind === "]" || kind === "P" || kind === "_" || kind === "^") {
    for (let i = at + 2; i < text.length; i += 1) {
      if (text[i] === "\x07") return i + 1;
      if (text[i] === ESC && text[i + 1] === "\\") return i + 2;
      if (text[i] === ESC && text[i + 1] === undefined) return -1;
    }
    return -1;
  }
  // Character sets (`ESC ( B`) take one more byte; anything else is two bytes.
  if (kind === "(" || kind === ")" || kind === "*" || kind === "+" || kind === "#" || kind === "%") {
    return text[at + 2] === undefined ? -1 : at + 3;
  }
  return at + 2;
}

/** Adds `text` (decoded output) to `screen` and returns the new screen; `screen` is not changed. */
export function feed(screen: Screen, text: string): Screen {
  const lines = [...screen.lines];
  const links = [...screen.links];
  let row = screen.row;
  let col = screen.col;
  let rest = "";
  const input = screen.rest + text;
  const ensure = () => {
    while (lines.length <= row) lines.push("");
  };
  const top = () => Math.max(0, lines.length - SCREEN_ROWS);
  const put = (ch: string) => {
    ensure();
    const line = lines[row].padEnd(col, " ");
    lines[row] = line.slice(0, col) + ch + line.slice(col + ch.length);
    col += ch.length;
  };
  const csi = (body: string) => {
    const final = body[body.length - 1];
    const params = body.slice(0, -1);
    // Private sequences (`?25l`, `>1u`) set modes: nothing to draw.
    if (/^[?<=>]/.test(params)) return;
    const nums = params.split(";").map((p) => (p === "" ? NaN : Number(p)));
    const n = (i: number, fallback: number) => (Number.isFinite(nums[i]) && nums[i] > 0 ? nums[i] : fallback);
    switch (final) {
      case "A":
        row = Math.max(0, row - n(0, 1));
        break;
      case "B":
      case "E":
        row += n(0, 1);
        if (final === "E") col = 0;
        break;
      case "F":
        row = Math.max(0, row - n(0, 1));
        col = 0;
        break;
      case "C":
        col += n(0, 1);
        break;
      case "D":
        col = Math.max(0, col - n(0, 1));
        break;
      case "G":
        col = n(0, 1) - 1;
        break;
      case "H":
      case "f":
        row = top() + n(0, 1) - 1;
        col = n(1, 1) - 1;
        break;
      case "K": {
        ensure();
        const mode = Number.isFinite(nums[0]) ? nums[0] : 0;
        if (mode === 0) lines[row] = lines[row].slice(0, col);
        else if (mode === 1) lines[row] = " ".repeat(col) + lines[row].slice(col);
        else lines[row] = "";
        break;
      }
      case "J": {
        ensure();
        const mode = Number.isFinite(nums[0]) ? nums[0] : 0;
        if (mode === 0) {
          lines[row] = lines[row].slice(0, col);
          lines.length = row + 1;
        } else if (mode === 2 || mode === 3) {
          // The visible screen is cleared; what scrolled above it stays.
          lines.length = top();
          lines.push("");
          row = lines.length - 1;
          col = 0;
        }
        break;
      }
      default:
        // Colours (`m`), scrolling regions and the rest change nothing here.
        break;
    }
  };
  const osc = (body: string) => {
    // OSC 8: `8;params;URL` opens a hyperlink, `8;;` closes it.
    const match = /^8;[^;]*;(.*)$/s.exec(body);
    const url = match?.[1] ?? "";
    if (/^https?:\/\/\S+$/.test(url) && !links.includes(url)) links.push(url);
  };
  let i = 0;
  while (i < input.length) {
    const ch = input[i];
    if (ch === ESC) {
      const end = sequenceEnd(input, i);
      if (end < 0) {
        rest = input.slice(i);
        break;
      }
      const kind = input[i + 1];
      if (kind === "[") csi(input.slice(i + 2, end));
      else if (kind === "]") osc(input.slice(i + 2, input[end - 1] === "\x07" ? end - 1 : end - 2));
      i = end;
      continue;
    }
    if (ch === "\r") col = 0;
    else if (ch === "\n") {
      row += 1;
      col = 0;
    } else if (ch === "\b") col = Math.max(0, col - 1);
    else if (ch === "\t") put(" ".repeat(8 - (col % 8)));
    else if (ch >= " " && ch !== "\x7f") put(ch);
    i += 1;
  }
  ensure();
  if (lines.length > MAX_LINES) {
    const drop = lines.length - MAX_LINES;
    lines.splice(0, drop);
    row = Math.max(0, row - drop);
  }
  return { lines, row, col, rest, links };
}

/** `text` with its escape sequences applied and dropped, as one string of lines. */
export function plainText(text: string): string {
  return feed(blankScreen(), text)
    .lines.map((line) => line.trimEnd())
    .join("\n")
    .replace(/\n+$/, "");
}

/** A piece of a line: plain text, or a URL with a short label to show for it. */
export type Segment = { text: string; url?: string };

const URL_IN_TEXT = /https?:\/\/[^\s<>"'`]+/g;

/** A URL found in text, without the punctuation that ends a sentence after it. */
const trimUrl = (raw: string) => raw.replace(/[).,;:!?\]}'"]+$/, "");

/** "claude.ai/oauth/authorize…": the host and the start of the path, at most `max` characters. */
export function shortUrl(url: string, max = 40): string {
  const bare = url.replace(/^https?:\/\//, "");
  return bare.length <= max ? bare : `${bare.slice(0, max - 1)}…`;
}

/** Splits a line into text and URLs (http and https only). */
export function segments(line: string): Segment[] {
  const out: Segment[] = [];
  let last = 0;
  for (const match of line.matchAll(URL_IN_TEXT)) {
    const url = trimUrl(match[0]);
    const at = match.index ?? 0;
    if (!url.replace(/^https?:\/\//, "")) continue;
    if (at > last) out.push({ text: line.slice(last, at) });
    out.push({ text: shortUrl(url), url });
    last = at + url.length;
  }
  if (last < line.length) out.push({ text: line.slice(last) });
  return out;
}

/** Every URL on the screen, the OSC 8 links included, each once, newest first. */
export function screenLinks(screen: Screen): string[] {
  const found: string[] = [];
  for (const line of screen.lines) for (const s of segments(line)) if (s.url) found.push(s.url);
  found.push(...screen.links);
  const seen = new Set<string>();
  const out: string[] = [];
  for (const url of found.reverse()) {
    if (seen.has(url)) continue;
    seen.add(url);
    out.push(url);
  }
  return out;
}

/** Keystrokes (text, `"\r"`, an arrow's escape sequence) as the terminal's text frame. */
export const keyFrame = (keys: string) => JSON.stringify({ t: "in", data: keys });

/** What one line typed in the app sends: the text, then Return in a frame of its own (sent a moment
 * later), so Claude Code's input takes the Return as the key that submits, not as pasted text. */
export function inputFrames(line: string): string[] {
  return line ? [keyFrame(line), keyFrame("\r")] : [keyFrame("\r")];
}

/** The server's control frame: the program's exit code, or null for anything else. */
export function exitCode(text: string): number | null {
  try {
    const value = JSON.parse(text) as { t?: unknown; code?: unknown } | null;
    return value?.t === "exit" && typeof value.code === "number" ? value.code : null;
  } catch {
    return null;
  }
}

/** The one-time code a device sign-in prints ("ABCD-1234"), or "" until it has. */
export function deviceCode(screen: Screen): string {
  for (const line of screen.lines) {
    const found = /(?:^|\s)([A-Z0-9]{4}-[A-Z0-9]{4,6})(?:\s|$)/.exec(line);
    if (found) return found[1]!;
  }
  return "";
}
