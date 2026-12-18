# Make Sprite Machine yours

Sprite Machine keeps its look and arrangement in plain files. You, or your coding agent, edit
them. `sm ui` and the desktop window read them directly; the web page and your phones get them
when you push. The design is in [standard.md §11](standard.md#11-make-it-yours-the-app-your-agent-can-change).

## Start

```sh
sm ui init        # writes ~/.config/sprite-machine/ui and its AGENTS.md
sm ui path        # prints the folder
```

The folder is `$XDG_CONFIG_HOME/sprite-machine/ui` (usually `~/.config/sprite-machine/ui`, on
macOS too), or `%APPDATA%\sprite-machine\ui` on Windows. `sm ui init` never replaces a file you
have; `sm ui init --force` does, and copies the old one to `.sm-ui-backup/` first. When `git` is
installed the folder becomes a git repository with a first commit.

## Change something

Open a coding agent in the folder and say what you want: "hide Machines", "make Needs you red",
"a warmer dark theme", "put the age before the title". `AGENTS.md` tells it what each file is,
every key and colour token with its default, the rules, and those four examples.

Or edit by hand:

| File | What it holds |
| --- | --- |
| `settings.json` | appearance (system, dark, light), theme, layout, density, font size, sounds, times |
| `keys.json` | shortcuts: command id → keys (`"mod+k"`, `"g n"`, `null` to unbind) |
| `themes/<name>.json` | a theme: only the tokens you change, per appearance |
| `layouts/<name>.json` | sidebar sections and order, home groups, row fields, panes |
| `commands/<name>.json` | palette entries that run an `sm` command or send a fixed prompt |

`schema/` holds the JSON Schemas and `defaults/` the built-in values (`defaults/theme.json` is
the built-in theme, called `default`). `sm` rewrites both; do not edit them.

## Check and apply

```sh
sm ui check            # every problem as  file: /json/pointer: what to do
sm ui login            # once: sign in by email (see below)
sm ui push             # check, commit, upload; the web page and phones pick it up on next focus
```

`sm ui check` runs the hub's own check (the same Rust code), so what passes here passes there:
the schemas, readable contrast (4.5:1 text, 3:1 focus ring, in both appearances), Needs you
always visible, names that exist, and no secrets. `sm ui check --remote` also asks the hub.

If you pushed from another computer since this folder last synced, `sm ui push` stops and says
so. Run `sm ui pull` (it commits your files first, then writes the hub's copy, so
`git diff HEAD~1` shows what changed), or `sm ui push --force` to replace the hub's copy.

## Undo

- The last change: `git revert HEAD`, then `sm ui push`.
- One file back to its default: `sm ui reset keys.json` (a theme or command file is removed).
- Everything: `sm ui reset`. The old files go to `.sm-ui-backup/`.
- The synced copy: `sm ui reset --remote`. The web page and phones go back to the defaults.
- A broken look: `sm ui --safe` starts the app with the built-in theme and layout and no mods;
  on the web page add `?safe` to the address.

## Signing in for push and pull

The UI profile belongs to you, not to a machine. `sm login` pairs a machine and stores a machine
credential, which the hub does not accept for your profile. So `sm ui login` signs you in the way
the app does: it asks the hub to mail you a sign-in link, and you paste the link (not shown on screen) (or the token
after `token=`). The session lasts 7 days and is kept in the macOS Keychain or in
`~/.config/sm/session.json` (mode 0600), never in the UI folder. `sm ui logout` ends it. The hub
is `--hub <url>`, else the one you signed in to, else the one `sm login` paired with.

For scripts and CI, `SM_SESSION_TOKEN` (with `--hub`) is used instead of the stored session.
`SM_SESSION_FILE` moves the session file.

## Mods

`mods/` is for code mods that only the local app runs (coming). `sm ui push` never uploads them.

## For the app (UI side)

`sm ui` (no subcommand) starts the nsh app with `SM_UI_CONFIG_DIR` set to the folder, and with
`SM_UI_SAFE=1` when started as `sm ui --safe`. The app reads the declarative files from that
folder over its built-in defaults, and in safe mode ignores them and loads no mods.
