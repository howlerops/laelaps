# Laelaps UI: notes for a coding agent

This folder is the person's Laelaps UI. It is plain JSON. You may change it when they ask.
`laelaps ui init` wrote it. The app reads it: `laelaps ui` and the desktop window on save, the web page and
the phones after `laelaps ui push`.

Rules, in short:

- Edit only the files in the table below. Keep each file valid against its schema.
- Run `laelaps ui check` after every change. Fix every line it prints. It exits non-zero on problems.
- Run `laelaps ui push` to apply the change to the web page and the phones.
- Never put a token, password, key or other secret in any file. The hub refuses them.
- Never hide Needs you. Keep text readable (contrast rules below).

## The files

| File | What it is | Schema |
| --- | --- | --- |
| `settings.json` | appearance, theme, layout, density, font size, sounds, times | `schema/settings.json` |
| `keys.json` | shortcuts: command id → keys | `schema/keys.json` |
| `themes/<name>.json` | one theme: colours, radii, text sizes, fonts | `schema/theme.json` |
| `layouts/<name>.json` | sidebar sections, home groups, row fields, panes | `schema/layout.json` |
| `commands/<name>.json` | palette entries: `{"commands": [...]}` | `schema/commands.json` |
| `mods/<slot>/<name>.js` | code mods, local only (see Mods below) | none |

Written by `sm`, do not edit (`laelaps ui init` rewrites them):

- `schema/*.json`: local copies of the schemas. The hub serves the same files at
  `{{SCHEMA_BASE}}<file>.json` (for example `{{SCHEMA_BASE}}theme.json`).
  `schema/profile.json` is the whole synced document.
- `defaults/*.json`: the built-in values. `defaults/theme.json` is the built-in theme, named
  `default`. You cannot make a file `themes/default.json`; that name is reserved.
- `.sm-ui-state.json` (the last push or pull) and `.sm-ui-backup/` (copies of replaced files).
  Both are ignored by git.

A key you leave out keeps its default. So a theme only needs the tokens it changes, and a layout
only the keys it changes. Each file starts with a `"$schema"` line pointing at its local schema;
keep it, it helps editors.

How the files become one profile: `settings.json` → `settings`, `keys.json` → `keys`,
`themes/<name>.json` → `themes.<name>`, `layouts/<name>.json` → `layouts.<name>`, every
`commands/*.json` list → `commands`. File names (without `.json`) must be lower case letters,
digits and `-`, starting with a letter or digit, at most 40 characters.

## settings.json

{{SETTINGS}}

`"theme"` names a file in `themes/` (without `.json`) or `"default"`. `"layout"` names a file in
`layouts/`; `"main"` is `layouts/main.json`, or the built-in layout when that file is missing.

## keys.json

Keys are one chord, or two chords with one space (`"g n"`). A chord is modifiers joined by `+`,
then a key, all lower case: `"mod+shift+p"`. `mod` is Cmd on macOS and Ctrl elsewhere. Modifiers:
`mod`, `ctrl`, `alt`, `shift`, `meta`. Keys: `a`–`z`, `0`–`9`, `f1`–`f12`, `enter`, `escape`,
`tab`, `space`, `backspace`, `delete`, `up`, `down`, `left`, `right`, `home`, `end`, `pageup`,
`pagedown`, and `` [ ] \ ; ' , . / ` = - ``. `null` unbinds a command. Two commands may not share
keys. `"command:<id>"` binds a palette entry from `commands/`.

{{KEYS}}

## Themes

A theme is `{"cssVars": {"theme": {...}, "dark": {...}, "light": {...}}}`. `dark` and `light`
hold colours for each appearance. `theme` holds values both share: radii, text sizes, fonts, or a
colour for both. Colours: `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, `hsl()`, `hsla()`,
`oklch()`. Lengths: a number of px (`8`) or a string (`"8px"`), at most 64.

Colour tokens (in `dark` and `light`, or in `theme` for both):

{{COLOURS}}

Shared tokens (in `theme` only):

{{SHARED}}

Fonts are a CSS font list of names only (letters, digits, spaces, commas, quotes, `-`). The web
page offers a fixed list of fonts and falls back for the rest.

## Layouts

{{LAYOUT}}

A section or group you leave out of the list is hidden. The list order is the screen order.
`needs-you` (sidebar) and `needs_you` (home) must be in their lists and visible, if you give the
list at all.

## Commands

`commands/<name>.json` holds `{"commands": [...]}`. Each command is
`{"id": "run-tests", "title": "Run the tests", "run": ...}`. `id`: lower case letters, digits
and `-`, at most 64. `title`: 1–80 characters. `run` is one of:

- `{"sm": ["ui", "reset"]}`: runs `sm` with those arguments. Only where `sm` runs (the terminal
  and the desktop window).
- `{"prompt": "Run the tests and fix what fails.", "session": "current"}`: sends that text to
  the session on screen (`"current"`, the default) or to one session (`"th_…"`).

At most 100 commands in all.

## Guard rails (`laelaps ui check` and the hub refuse these)

- **Contrast.** In each appearance, with your theme laid over the defaults: `foreground`,
  `muted-foreground`, `attention`, `working` and `destructive` need at least 4.5:1 against
  `background`, `sidebar` and `raised`. Each `*-foreground` needs 4.5:1 on its surface (card,
  popover, sidebar, sidebar-accent, secondary, accent, primary). `attention` needs 4.5:1 on
  `attention-bg`. `foreground` needs 4.5:1 on `diff-add` and `diff-del`. `ring` needs 3:1 on the
  surfaces. Translucent colours count as drawn over the page. The error names the token and the
  ratio: make the text lighter or the surface darker (dark), or the other way round (light).
- **Needs you stays.** A layout cannot hide it. A theme can recolour `attention` but not remove it.
- **References.** `settings.theme` and `settings.layout` must name files that exist. A key in
  `keys.json` cannot be bound twice, and `command:<id>` must name a command.
- **No secrets.** Anything shaped like a token or key is refused: hub tokens (`smt_…`, `smm_…`),
  `Bearer …`, private keys, vendor API keys (`sk-…`, `ghp_…`, `xox…`, `AKIA…`), JWTs, long hex
  or base64 strings. The schemas have no field for secrets. Never add one.
- **Size.** The whole profile is at most 256 KB, 16 themes, 8 layouts, 100 commands.

## Check, apply, undo

- `laelaps ui check`: checks every file the way the hub will. Each problem is one line:
  `file: /json/pointer: what to do`. `(whole file)` means the file itself. Exit code 0 means clean.
  `laelaps ui check --remote` asks the hub too (needs `laelaps ui login`).
- `laelaps ui push`: checks, commits the folder to git, and uploads it. The web page and the phones
  pick it up the next time they come into focus. If someone pushed from another computer, it
  stops and says to run `laelaps ui pull` first.
- `laelaps ui pull`: commits what is here, then writes the hub's copy into the files.
- Undo: this folder is a git repository. `git log` shows each change. `git revert HEAD` undoes
  the last one; then `laelaps ui push`.
- `laelaps ui reset <file>`: that file back to its default (a theme, extra layout or command file is
  removed). `laelaps ui reset`: every file back to the defaults. A copy goes to `.sm-ui-backup/`.
- `laelaps ui reset --remote`: deletes the synced profile; the web page and phones use the defaults.
- `laelaps ui path`: prints this folder.

## Safe mode

If the app looks broken, `laelaps ui --safe` starts it with the built-in theme and layout and no mods.
On the web page, add `?safe` to the address. A file that fails its schema is skipped with a
message naming it; the app never goes blank.

## Mods

A mod is a small JavaScript module, `mods/<slot>/<name>.js`, that adds to one place (a slot) in
the app. Write one only when the person asks for something the JSON files cannot do (a timer, a
count, a button). Rules:

- **Local only.** Mods run in `laelaps ui` (terminal) and the desktop window. They never run on the web
  page or the phones, and `laelaps ui push` never uploads them (the hub refuses a profile with mods).
- **Data in, data out.** The module's `export default` is a function. The app calls it with a
  snapshot (plain data) and draws what it returns with its own components. A mod cannot draw
  markup, read the screen or change the app's data.
- **A sandbox.** Each mod runs in its own JavaScript runtime with the language's built-ins only
  (`Math`, `JSON`, `Date`, `Array`, …). There is no `fetch`, `require`, `import`, `process`,
  `console`, timers, files or network. 16 MB of memory; each call must return within 50 ms.
- **Failure turns it off.** A mod that does not load, throws, runs too long, or returns the wrong
  shape is turned off with a message naming it ("Mod sidebar.row.trailing/timer is off: …").
  Saving the file loads it again. Settings › Your UI lists every mod with an on/off switch.
- **Called often.** About once a second and whenever the data changes. Keep it fast and pure.
- **Safe mode** (`laelaps ui --safe`) loads no mods.
- Names: lower case letters, digits and `-`, at most 40, like the other files. 64 KB at most.
- `mods/<slot>/<name>.json` (optional) is the mod's manifest: `{"permissions": []}`. No
  permission can be granted yet; a mod whose manifest asks for one (`"network"`, `"files"`,
  `"process"`) is not loaded. Leave the list empty or leave the file out.

What each slot gets and returns (`session`, `machine` and `now` as below):

| Slot | Called with | Returns |
| --- | --- | --- |
| `sidebar.row.trailing` | `{session, machine, now}`, once per session row | a short text (16 characters at most), `{text, tone}`, or `null` |
| `session.header.actions` | `{session, machine, now}` for the open session | up to 3 buttons: `[{label, action}]` |
| `session.footer` | `{session, machine, now}` for the open session | a line of text (120 at most), `{text, tone}`, or `null` |
| `home.section` | `{sessions, machines, now}` | `{title, rows}`: a title (40 at most) and up to 10 rows, each a text (80 at most) or `{text, tone}`; or `null` |
| `palette.commands` | `{sessions, machines, now, session}` (`session`: the open one, or `null`) | up to 10 entries: `[{label, action}]` |

- `session`: `{id, title, status, machine, startedAt, lastEventAt}`. `status` is one of
  `needs_you`, `working`, `idle`, `done`, `failed`. `machine` is the machine's id. `startedAt` is
  when the session entered its current status; `lastEventAt` its last event. Times are
  milliseconds since 1970 (or `null`).
- `machine`: `{id, name, presence}`; `presence` is `online`, `asleep` or `offline`.
- `now`: milliseconds since 1970.
- `tone`: `muted` (the default), `attention`, `working` or `danger`. Colours come from the theme.
- `action`: `{prompt: "…"}` sends that message to the session (the open one), or
  `{command: "<id>"}` runs a palette command: `settings`, `home`, `members`, `device`,
  `sidebar.toggle`, `needs-you.next`, `command:<your command id>`, `thread:<session id>`,
  `machine:<machine id>`. Not `signout`.

`laelaps ui init` writes an example, turned off: `mods/sidebar.row.trailing/timer.js.example`. To turn it
on, rename it to `timer.js`. It shows how long each working session has been working:

<!-- mod: sidebar.row.trailing/timer.js -->
```js
// A timer on each working session's row: how long it has been working, as m:ss (or h:mm:ss).
// Slot: sidebar.row.trailing. To use it, rename this file to timer.js.
//
// The app calls it with { session, machine, now } about once a second and whenever the data
// changes, and shows what it returns at the end of the row. It returns null for rows it leaves alone.
export default function timer({ session, now }) {
  if (session.status !== "working" || !session.startedAt) return null;
  const seconds = Math.max(0, Math.floor((now - session.startedAt) / 1000));
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = String(seconds % 60).padStart(2, "0");
  const text = h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
  return { text, tone: "working" };
}
```

## Worked examples

Each example shows whole files. Write them, run `laelaps ui check`, then `laelaps ui push`.

<!-- example: hide Machines -->
### Hide Machines

Drop Machines from the sidebar and from the phone home. Keep Needs you.

<!-- file: layouts/main.json -->
```json
{
  "$schema": "../schema/layout.json",
  "sidebar": {
    "width": 260,
    "minWidth": 220,
    "maxWidth": 360,
    "sections": [
      { "id": "needs-you", "visible": true },
      { "id": "machines", "visible": false }
    ],
    "row": ["status", "title", "pill", "age"]
  },
  "home": {
    "groups": [
      { "id": "needs_you", "visible": true },
      { "id": "working", "visible": true },
      { "id": "idle", "visible": true },
      { "id": "done", "visible": true },
      { "id": "failed", "visible": true },
      { "id": "machines", "visible": false }
    ],
    "row": ["status", "title", "subtitle", "machine", "age"]
  },
  "wideFrom": 900
}
```

<!-- example: make Needs you red -->
### Make Needs you red

Make a theme that only changes `attention` (the Needs you colour) and its pill background, then
select it. Both appearances keep 4.5:1.

<!-- file: themes/red.json -->
```json
{
  "$schema": "../schema/theme.json",
  "cssVars": {
    "dark": { "attention": "#ff7b72", "attention-bg": "#ff7b721f" },
    "light": { "attention": "#b42318", "attention-bg": "#fde8e7" }
  }
}
```

<!-- file: settings.json -->
```json
{
  "$schema": "./schema/settings.json",
  "appearance": "dark",
  "theme": "red",
  "layout": "main",
  "density": "compact",
  "fontScale": 1,
  "sounds": false,
  "times": "relative"
}
```

<!-- example: warmer dark theme -->
### A warmer dark theme

Warm the dark surfaces and text. Light stays the default.

<!-- file: themes/warm.json -->
```json
{
  "$schema": "../schema/theme.json",
  "cssVars": {
    "dark": {
      "background": "#14110f",
      "foreground": "#f5ede4",
      "card": "#1c1815",
      "card-foreground": "#f5ede4",
      "popover": "#241f1b",
      "popover-foreground": "#f5ede4",
      "sidebar": "#1c1815",
      "sidebar-foreground": "#f5ede4",
      "sidebar-accent": "#241f1b",
      "sidebar-accent-foreground": "#f5ede4",
      "sidebar-border": "#2e2823",
      "raised": "#241f1b",
      "muted": "#1c1815",
      "muted-foreground": "#a8998a",
      "secondary": "#241f1b",
      "secondary-foreground": "#f5ede4",
      "accent": "#241f1b",
      "accent-foreground": "#f5ede4",
      "primary": "#f5ede4",
      "primary-foreground": "#14110f",
      "border": "#2e2823",
      "input": "#2e2823",
      "border-strong": "#3d352e",
      "ring": "#a8998a",
      "diff-add": "#1f3326",
      "diff-del": "#45231f"
    }
  }
}
```

<!-- file: settings.json -->
```json
{
  "$schema": "./schema/settings.json",
  "appearance": "dark",
  "theme": "warm",
  "layout": "main",
  "density": "compact",
  "fontScale": 1,
  "sounds": false,
  "times": "relative"
}
```

<!-- example: put the age before the title -->
### Put the age before the title

Row fields show in list order. Move `age` before `title` in the sidebar and on the phone home.

<!-- file: layouts/main.json -->
```json
{
  "$schema": "../schema/layout.json",
  "sidebar": {
    "width": 260,
    "minWidth": 220,
    "maxWidth": 360,
    "sections": [
      { "id": "needs-you", "visible": true },
      { "id": "machines", "visible": true }
    ],
    "row": ["status", "age", "title", "pill"]
  },
  "home": {
    "groups": [
      { "id": "needs_you", "visible": true },
      { "id": "working", "visible": true },
      { "id": "idle", "visible": true },
      { "id": "done", "visible": true },
      { "id": "failed", "visible": true },
      { "id": "machines", "visible": true }
    ],
    "row": ["status", "age", "title", "subtitle", "machine"]
  },
  "wideFrom": 900
}
```
