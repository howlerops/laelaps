# The nsh app

These are our own screens: one TSX app built with [nsh](https://nsh.dev) 0.12.0. It runs as:

- the hub's web page at `/`;
- a terminal app through `laelaps ui`, for example in a Herdr pane;
- a desktop window.

It shows sign-in, the inbox of sessions across machines, a session's transcript and composer,
approvals, machines (including Add a computer), cloud workspaces (New task, Your computer, and the
terminal for Claude Code's sign-in), members and settings. The look follows
[docs/ux/standard.md](../docs/ux/standard.md). A change that adds or changes a screen updates
that document in the same PR.

## Run

```sh
laelaps ui                        # in this terminal (nsh run ui --target tui)
laelaps ui --target web           # in a browser; desktop: --target macos|linux|windows|gpui
laelaps ui --safe                 # built-in theme and layout, no mods
laelaps ui --hub <hub URL>        # pick the hub; default: this machine's `laelaps login`
```

`sm` finds the sources in this order:

1. `SM_UI_DIR`;
2. `share/sm/ui` next to the installed binary;
3. the `ui/` of the repository it was built from.

The hub serves the packaged web build. `scripts/hub-assets.sh` runs
`nsh package --target web` and copies `sw.js` and `schema/*.json`. `deploy-hub` sets
`SM_REQUIRE_UI=1`, so the deploy fails if packaging fails.

## Test

```sh
nsh check                                   # type check (from ui/)
nsh test tests/address.test.ts              # one of the app's own tests (from ui/)
node --test ui/sw.test.mjs                  # the service worker (from the repo root)
node --test ui/web-host.test.mjs            # the page's host module (from the repo root)
node --test ui/worksteps.test.mjs           # the rules for a task's steps and files (from the repo root)
bash ui/e2e/run.sh                          # tests against a local hub, headless (from the repo root)
bash ui/e2e/run.sh --target tui             # the same in nsh's terminal host
bash ui/e2e/run.sh --target web --browser "$(command -v google-chrome)"
```

`e2e/run.sh` starts a local hub with `e2e/hub.sh`. That hub runs `wrangler dev --local` with
`DEV_FIXTURES=1`, random secrets and a made-up `SIGNIN_EMAIL`. `run.sh` then signs in the owner
and runs `nsh test` on each file. It never reaches a real hub. CI runs all of these in the `ui`
job of `.github/workflows/rust.yml`.

## Structure

| Path | What |
| --- | --- |
| `App.tsx` | the entry: routes, the shell, sign-in |
| `screens/` | Home, Session, Approval, Machine, Device (Add a computer), Members, Settings, Customize, Mods, SignIn, TaskBox (the home's box) and NewTask, two views of one form (`draft`, with `signins`), Starting, Files (picked photos and files), Setup (the first visit, Your computer), Workspaces (the task copies, a copy), Context (what is kept per repo, its cards and form), Terminal (signing in, a copy's programs), Ideas, Idea, Sketches (the web pages on an idea), Ask (the conversation beside an idea), Comments (on an idea's page, and suggested changes), IdeaFiles, Trash (Recently deleted), Wordings (the earlier ones, what changed, undo) |
| `components/` | the standard's components: Button, Field, List, Overlay, Shell, Status, Transcript, Type, Work (a task's steps and files) |
| `hub.ts` | the hub client (client-api.md): requests, the session, the shapes the screens read |
| `ideas.ts` | the ideas: their requests, and the words a person has not saved yet, kept on the device |
| `comments.ts`, `places.ts` | comments and suggested changes on an idea's page, and how the words they are on are found again |
| `ideaFiles.ts`, `trash.ts` | the files of an idea; what was deleted and can be brought back |
| `undo.ts`, `wordDiff.ts` | going back to an earlier wording; what changed between two, in sentences |
| `store.ts` | shared state: the route, machines and threads |
| `terminal.ts` | a workspace terminal's output as plain lines (escape sequences applied and dropped, URLs found) and the frames a typed line sends |
| `transcript.ts` | builds a thread's transcript from its event log (turn-event.md) |
| `worksteps.ts`, `filekinds.ts` | a task's work cut into steps, and its files sorted into those to read and those that only got the shared change (docs/ux/steps.md; no screen in them) |
| `workview.ts` | what is open in a task's steps and files: one state for the panel, the page and the conversation's lines |
| `follow.ts` | follows one task's conversation live, for a panel beside something else |
| `outbox.ts` | the outbound prompt queue with idempotency keys |
| `attachments.ts`, `push.ts`, `address.ts`, `status.ts` | files in prompts, Web Push, links into the app, the status vocabulary |
| `web-host.js`, `sw.js` | the browser-only host module and the service worker |
| `config/` | the defaults, the UI profile (`profile.ts`), the local folder (`folder.ts`), mods (`mods.ts`) |
| `schema/` | the JSON Schemas of the UI files and their defaults. The hub serves them at `/v1/ui/schema/`. |
| `ext/sm-mods` | the app's Rust module that runs each mod in a QuickJS sandbox (`crates/mod-sandbox`) |
| `tests/`, `e2e/` | the app's own tests, and the tests against a local hub |
| `nsh.json`, `nsh.lock` | the nsh manifest: capabilities, the theme file, Tailwind sizes, the web host |

## Theme and tokens

The tokens are defined once, in `theme.json`, which is the `theme` of `nsh.json`. The names
follow shadcn/ui (`background`, `foreground`, `muted-foreground`, `destructive`, ...). We add
`attention` (needs you), `attention-bg`, `working`, `diff-add` and `diff-del`. Screens use
tokens by name only, never hex values. The fonts are Geist and Geist Mono (`fonts/`). The values
and rules are in [docs/ux/standard.md](../docs/ux/standard.md) §4.

## Profile and mods

A person can change the look and arrangement with files in `~/.config/laelaps/ui`:

- settings
- keys
- themes
- layouts
- commands

`config/profile.ts` applies them over the defaults one layer at a time. A layer that fails its
checks is skipped with a toast. Where the files come from depends on the host:

- The terminal and desktop hosts read the folder (`LAELAPS_UI_CONFIG_DIR`, or the old `SM_UI_CONFIG_DIR`) and poll it.
- The web page and phones fetch the synced copy from `GET /v1/ui/profile`.

Mods (`mods/<slot>/<name>.js`) run only on the local hosts, each in its own sandbox. The web
page never loads them.

How people use this: [docs/ux/customizing.md](../docs/ux/customizing.md). The design is in
[standard.md §11](../docs/ux/standard.md#11-make-it-yours-the-app-your-agent-can-change).
