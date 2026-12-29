# Make Laelaps yours

Laelaps keeps its look and arrangement in plain files. You, or your coding agent, edit
them. `laelaps ui` and the desktop window read them directly; the web page and your phones get them
when you push. The design is in [standard.md §11](standard.md#11-make-it-yours-the-app-your-agent-can-change).

## Start

```sh
laelaps ui init        # writes ~/.config/laelaps/ui and its AGENTS.md
laelaps ui path        # prints the folder
```

The folder is `$XDG_CONFIG_HOME/laelaps/ui` (usually `~/.config/laelaps/ui`, on
macOS too), or `%APPDATA%\laelaps\ui` on Windows. `laelaps ui init` never replaces a file you
have; `laelaps ui init --force` does, and copies the old one to `.sm-ui-backup/` first. When `git` is
installed the folder becomes a git repository with a first commit. `sm ui …` is the same as
`laelaps ui …` (`sm` is the short name).

### A folder from before the rename

Before the app was Laelaps the folder was `~/.config/sprite-machine/ui`. While that folder exists
and `~/.config/laelaps/ui` does not, `laelaps ui` and the app keep using the old one and say so
in one line. `laelaps ui migrate` moves it (git history included: it is a plain folder move) and
leaves a `README.md` in `~/.config/sprite-machine/` saying where it went. Nothing moves on its
own: an editor or a coding agent may have the folder open. When both folders exist the new one is
used and `migrate` refuses to merge them. `LAELAPS_UI_CONFIG_DIR` (or its old name,
`SM_UI_CONFIG_DIR`) points the app at any other folder.

## Change something

Open a coding agent in the folder and say what you want: "hide Machines", "make Needs you red",
"a warmer dark theme", "put the age before the title". `AGENTS.md` tells it what each file is,
every key and colour token with its default, the rules, and those four examples.

Or edit by hand:

| File | What it holds |
| --- | --- |
| `settings.json` | appearance (system, dark, light), view (full, focused), theme, layout, density, font size, sounds, times |
| `keys.json` | shortcuts: command id → keys (`"mod+k"`, `"g n"`, `null` to unbind) |
| `themes/<name>.json` | a theme: only the tokens you change, per appearance |
| `layouts/<name>.json` | sidebar sections and order, home groups, row fields, panes |
| `commands/<name>.json` | palette entries that run a `laelaps` command (`{"laelaps": [...]}`, or `{"sm": [...]}`) or send a fixed prompt |

`schema/` holds the JSON Schemas and `defaults/` the built-in values (`defaults/theme.json` is
the built-in theme, called `default`). `laelaps` rewrites both; do not edit them.

## Check and apply

```sh
laelaps ui check            # every problem as  file: /json/pointer: what to do
laelaps ui login            # once: sign in by email (see below)
laelaps ui push             # check, commit, upload; the web page and phones pick it up on next focus
```

`laelaps ui check` runs the hub's own check (the same Rust code), so what passes here passes there:
the schemas, readable contrast (4.5:1 text, 3:1 focus ring, in both appearances), Needs you
always visible, names that exist, and no secrets. `laelaps ui check --remote` also asks the hub.

If you pushed from another computer since this folder last synced, `laelaps ui push` stops and says
so. Run `laelaps ui pull` (it commits your files first, then writes the hub's copy, so
`git diff HEAD~1` shows what changed), or `laelaps ui push --force` to replace the hub's copy.

## Undo

- The last change: `git revert HEAD`, then `laelaps ui push`.
- One file back to its default: `laelaps ui reset keys.json` (a theme or command file is removed).
- Everything: `laelaps ui reset`. The old files go to `.sm-ui-backup/`.
- The synced copy: `laelaps ui reset --remote`. The web page and phones go back to the defaults.
- A broken look: `laelaps ui --safe` starts the app with the built-in theme and layout and no mods;
  on the web page add `?safe` to the address.

## Signing in for push and pull

The UI profile belongs to you, not to a machine. `laelaps login` pairs a machine and stores a machine
credential, which the hub does not accept for your profile. So `laelaps ui login` signs you in the way
the app does: it asks the hub to mail you a sign-in link, and you paste the link (not shown on screen) (or the token
after `token=`). The session lasts 7 days and is kept in the macOS Keychain (service `laelaps`)
or in `~/.config/laelaps/session.json` (mode 0600), never in the UI folder. A session an older
`sm` kept (Keychain service `sm`, `~/.config/sm/session.json`) is still found, and copied to the
new place the first time; the old copy stays until `laelaps ui logout`, which ends both. The hub
is `--hub <url>`, else the one you signed in to, else the one `laelaps login` paired with. For the
Howlerops hub that is `https://laelaps.howlerops.com`; a session or pairing made with
`https://hub.howlerops.com` keeps working (it is the same hub), and the mailed link opens on the
new address either way: paste it as it is.

For scripts and CI, `SM_SESSION_TOKEN` (with `--hub`) is used instead of the stored session.
`SM_SESSION_FILE` moves the session file.

## Mods

A mod is a small JavaScript file that adds to one place in the app: a badge at the end of each
session row, buttons in a session's header, a line above the composer, a section on the home, or
palette entries. Mods run only in the local app (`laelaps ui` in a terminal, the desktop window). They
never run on the web page or your phones, and `laelaps ui push` never uploads them.

```
mods/
├── sidebar.row.trailing/   a short text at the end of each session's row
├── session.header.actions/ up to 3 buttons in the open session's header
├── session.footer/         a line of text above the open session's composer
├── home.section/           a titled list of rows on the home
└── palette.commands/       entries in the palette (Cmd/Ctrl+K)
```

Each `mods/<slot>/<name>.js` exports one function. The app calls it with plain data (the session,
its machine, the time) about once a second and whenever something changes, and draws what it
returns (a text and a tone, or buttons that send a prompt or run a palette command) with its own
components. `laelaps ui init` writes this one, turned off, as
`mods/sidebar.row.trailing/timer.js.example`; rename it to `timer.js` and every working session
shows how long it has been working:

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

Each mod runs in a sandbox of its own: the language's built-ins only, no network, files, processes,
timers or access to the app, 16 MB of memory and 50 ms per call. A mod that does not load, throws,
runs too long or returns the wrong shape is turned off with a message naming it; saving the file
loads it again. Settings › Your UI lists your mods, each with an on/off switch (kept on this
computer). `laelaps ui --safe` starts the app with no mods. `AGENTS.md` has every slot's data and
what it may return.

A mod may have a manifest, `mods/<slot>/<name>.json`: `{"permissions": []}`. For now no
permission can be granted, so a mod whose manifest asks for one (network, files, processes) is
not loaded. Later, a mod that asks would be shown to you once in the app, with what it asks for,
and run only after you allow it; allowing would be kept on this computer, per mod and per version
of its file.

## For the app (UI side)

`laelaps ui` (no subcommand) starts the nsh app with `LAELAPS_UI_CONFIG_DIR` set to the folder, and
with `LAELAPS_UI_SAFE=1` when started as `laelaps ui --safe` (the app still reads the old names,
`SM_UI_CONFIG_DIR` and `SM_UI_SAFE`). The app reads the declarative files from that
folder over its built-in defaults, and in safe mode ignores them and loads no mods.
