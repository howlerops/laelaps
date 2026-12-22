# Laelaps UX/UI standard

Status: **draft for review** (2026-12-18). Every screen in `ui/` (the hub's web page, `laelaps ui` in a
terminal, the desktop window) follows this document. A change that adds or alters a screen
updates this document in the same PR, the way [a11y.md](a11y.md) is kept.

## 1. Where the look comes from

The app sits next to Herdr: per [PLAN-rev7](../PLAN-rev7-omp-herdr-nsh.md), Herdr is the
main app and our nsh screens cover what Herdr does not have (the inbox across machines,
approvals, machines and sandboxes, members, settings). So our screens should feel like they
belong beside it. Two references, checked 2026-12-18:

- **Herdr** (herdr.dev). A dark, dense, quiet workspace:
  - a left sidebar of spaces and agents, grouped by machine;
  - each row has a coloured letter tile, a name, a muted branch or age, a status dot, and a
    small amber "Needs you" pill;
  - agent output is monospace;
  - sentences are short, with one idea each.
- **Rex** (superlogical.com/rex). A calm, bright, Swiss feel:
  - generous whitespace and soft grey panels with 14 px corners;
  - pill-shaped primary buttons (near-black, white text) with a quiet grey pill beside them;
  - large light-weight headings with tight letter spacing;
  - lists grouped by state ("Blocked", "Working") whose rows carry a title, a project, a
    status line ("Waiting for permission: Allow kubectl apply…") and an age;
  - a "Filter or create…" command field.

We take Herdr's **structure and density** and Rex's **calm, typography and buttons**. Dark is the
default (it sits beside Herdr); light is a first-class theme that follows the system.

## 2. Principles

1. **Who needs you comes first.** The first thing on every home view is the set of items
   waiting on a person. Everything else is quieter.
2. **One accent, kept for attention.** Amber means "needs you". It is never used for decoration,
   links or primary buttons. Primary actions are neutral (ink on light, paper on dark).
3. **Lists, not dashboards.** Rows in sidebars and grouped lists, a detail pane beside them. No
   grids of cards, no walls of buttons, no bracketed labels like `[Inbox]`.
4. **Quiet chrome.** Hairline borders, soft surfaces, no shadows except on overlays (menus,
   dialogs, toasts). Text does the work; icons support it.
5. **Agent output is monospace, everything we write is sans.**
6. **Keyboard first on desktop, thumb first on phones.** Every action is reachable from the
   command palette (Cmd/Ctrl+K); every touch target is at least 44 px. The default keys
   (`ui/config/defaults.ts` `defaultKeys`, the defaults of §11's `keys.json`): Cmd/Ctrl+K palette,
   Cmd/Ctrl+J / Cmd/Ctrl+Shift+J next / previous session that needs you, Cmd/Ctrl+B the sidebar, Cmd/Ctrl+Enter
   send, A / D on a focused approval card; Up / Down / Return walk the sidebar's rows. Shortcuts
   are shown as the platform writes them (`keymap.label`: "⌘K" on a Mac, browsers on a Mac too).
7. **Same model everywhere.** Web, desktop, phone and terminal show the same sections, rows and
   statuses. Only the layout changes (§5).
8. **Short words.** Sentence case, a verb on every button, relative times ("4m"), one idea per
   sentence.

## 3. Status vocabulary

One set of states for sessions, tasks and machines. Lists group by state in this order.

| State | Meaning | Dot | Label / pill | Colour token |
| --- | --- | --- | --- | --- |
| Needs you | An approval, a question or a failed step waiting on a person | filled | "Needs you" pill | `attention` |
| Working | An agent is running | pulsing ring (static in reduced motion and TUI: `◐`) | none | `working` |
| Idle | Waiting for input, nothing running | hollow | none | `muted` |
| Done | Finished since you last looked | filled check | none | `muted` |
| Failed | Errored or cancelled | filled | "Failed" (text, no pill) | `danger` |
| Offline | Machine not connected | hollow, dimmed row | "Offline" | `muted` (dot in `subtle`) |

The status line under a row says what is happening in plain words: "Waiting for permission:
Allow pnpm db:migrate", "Editing src/pricing.svelte", "Worked for 85s".

## 4. Tokens

Defined once in the `theme` of `ui/nsh.json` (nsh resolves Tailwind natively; see nsh.dev
`docs/tailwind.md`) and used only by name. No hex literals in screens. nsh's theme sits over
shadcn/ui's token names, so ours use those names where one exists (`bg` is `background`, `fg`
is `foreground`, `panel` is `sidebar`/`card`, `raised` is `input`/`popover`, `muted` is
`muted-foreground`, `danger` is `destructive`) and add `attention`, `attention-bg`,
`working`, `diff-add` and `diff-del`. These defaults are also the built-in theme that §11 lets
people override, so every token here is a key a user's theme file can set.

### Colour

| Token | Dark (default) | Light | Use |
| --- | --- | --- | --- |
| `bg` | `#0b0c0e` | `#ffffff` | window background |
| `panel` | `#111215` | `#f4f4f2` | sidebar, grouped panels |
| `raised` | `#18191c` | `#ffffff` | inputs, cards, selected row |
| `border` | `#1f2125` | `#e6e6e3` | hairlines, input borders |
| `border-strong` | `#2c2f34` | `#d4d4d0` | hover/focus borders |
| `fg` | `#f3f3f4` | `#181d16` | primary text |
| `muted` | `#8a8e96` | `#5f635c` | secondary text, meta, section labels |
| `subtle` | `#5c6068` | `#a3a6a0` | disabled and decorative only (below AA: never for text people must read) |
| `primary` | `#f3f3f4` | `#181d16` | primary button background |
| `primary-fg` | `#0b0c0e` | `#ffffff` | primary button text |
| `attention` | `#e8b46a` | `#8f5200` | Needs you dot/pill text |
| `attention-bg` | `#e8b46a1f` | `#fff3df` | Needs you pill background |
| `working` | `#5ec2a0` | `#0d6b54` | working dot |
| `danger` | `#ef5f5f` | `#c0211c` | failed, destructive |
| `diff-add` | `#1f3a2a` | `#e7f6ec` | added lines |
| `diff-del` | `#4a2226` | `#fdecec` | removed lines |
| `ring` | `#8a8e96` | `#181d16` | focus ring (2 px, offset 2 px) |

Letter tiles (spaces, machines) take a stable hue from the name: one of eight muted hues
(teal, orange, blue, violet, green, rose, amber, slate) at 70% saturation, white letter.

### Type

- Sans: **Geist** (shipped as a font asset), falling back to `system-ui`. Mono: **Geist Mono**,
  falling back to `ui-monospace`.
- Scale (px): `11` section labels, `12` meta and pills, `13` mono and dense rows, `14` body
  (desktop), `16` body (phone) and inputs, `20` page titles, `28` sign-in title.
- Weights: 400 body, 500 rows and buttons, 600 titles. Titles at 20 px and above use
  -0.02em tracking (Rex/Herdr both tighten large text).
- Line height: 1.45 body, 1.5 mono, 1.2 titles.

### Shape, space, motion

- Radius: `6` small controls and pills inside rows, `8` inputs and rows, `12` cards and panels,
  `999` buttons (pills, as Rex).
- Spacing: 4 px base; use 4, 8, 12, 16, 24, 32, 48.
- Row height: 32 px desktop, 44 px phone. Sidebar width: 260 px (resizable 220–360).
- Content measure: detail text at most 760 px wide; forms at most 400 px.
- Motion: 150 ms ease-out for hover/press/expand; 200 ms for sheets and dialogs; the working
  pulse is 1.2 s. All of it is off when the system asks for reduced motion.
- Shadows: only overlays (menu, popover, dialog, toast): `0 8px 24px rgb(0 0 0 / 0.35)` dark,
  `0 8px 24px rgb(0 0 0 / 0.08)` light.

## 5. Layout

### Desktop and wide web (≥ 900 px)

```
┌──────────────────────┬──────────────────────────────────────────────┐
│ ◧ Laelaps         ⌘K │  Session title                     ⋯   ✕   │
│                      │  ~/code/website · macbook                    │
│ Needs you        2   │ ─────────────────────────────────────────────│
│  ● pricing page  4m  │  transcript (mono)                           │
│    Allow pnpm …      │                                              │
│                      │  ┌ approval card ──────────────────────────┐ │
│ This computer      + │  │ Allow pnpm db:migrate?    [Deny] (Allow)│ │
│  W website  main  ●  │  └─────────────────────────────────────────┘ │
│  C core   master  ◐  │                                              │
│ macbook            + │ ─────────────────────────────────────────────│
│  E extensions     ○  │  ❯ Message                        ⌘↵  Send   │
│                      │                                              │
│ ⚙ Settings   J jacob │                                              │
└──────────────────────┴──────────────────────────────────────────────┘
```

- **Sidebar** (`panel`):
  - the top shows the app mark and name and the palette shortcut;
  - then **Needs you**, with a count, listed only when it has items;
  - then one section per machine (letter tile, name, online dot, `+` to start a session) with
    its sessions under it;
  - then **Workspaces** (letter tile; opens the cloud workspaces, M7-012a);
  - the bottom holds Settings and the account (avatar letter, name; its menu has Members,
    Notifications and Sign out).
- **Main pane**: the selected item. Its header is the title, then a muted line with path ·
  machine, with actions on the right as icon buttons. The body scrolls; the composer is
  pinned to the bottom.
- Nothing selected: one muted line, centred ("Pick a session, or press ⌘K"), not a page of help.

### Phone and narrow web (< 900 px)

A stack, as Rex's and Herdr's phone apps:

1. **Home**:
   - a large title ("Laelaps"), with the account avatar on the right;
   - grouped lists in status order: Needs you, Working, Idle; then Machines; then Cloud
     (one row, Workspaces);
   - row: title, a muted status line, age right-aligned, and a status dot.
2. **Detail**:
   - the header has a back chevron and the title, with the machine and path under it;
   - then the transcript;
   - the composer sits above the keyboard (safe area aware).
3. **Approvals** open as a bottom sheet over the detail (title, command in mono, Deny / Allow
   as full-width pills).

### Terminal (`laelaps ui`)

The same two panes, drawn by nsh's terminal host. Colours map to the 16 ANSI colours (attention
= yellow, working = green, danger = red, muted = bright black). Dots become `●` `◐` `○` `✓`.
Pills become `[Needs you]` only here. Borders are single-line box characters.

## 6. Components

Built once in `ui/components/` on top of `nsh/base` (unstyled behaviour) and used by every
screen. Screens never set raw colours, sizes or radii.

| Component | Built on | Notes |
| --- | --- | --- |
| `AppShell` | ResizablePanels | sidebar + main on wide; navigation stack on narrow |
| `Sidebar`, `SidebarSection`, `SidebarRow` | Tree | letter tile, name, meta, trailing dot/age/pill; selected row = `raised` |
| `ListGroup`, `ListRow` | View, Button | phone lists; 44 px rows, hairline separators inset 16 px |
| `StatusDot`, `Pill` | View, Text | §3 vocabulary only |
| `LetterTile` | View | 20 px desktop, 28 px phone, radius 6 |
| `Button` | Button | variants `primary` (pill, `primary` bg), `secondary` (pill, `raised` bg + border), `ghost`, `destructive`; sizes `sm` 28 px, `md` 36 px, `lg` 44 px; never full-width except inside phone sheets and the sign-in card |
| `IconButton` | Button + Tooltip | 28 px square, ghost; tooltip on desktop |
| `Field` | Input | label above (12 px, `muted`), input `raised` + `border`, radius 8, 36 px (44 px phone); help/error text below |
| `CommandPalette` | Combobox / command palette in nsh/base | "Filter or create…"; every action and every session |
| `ApprovalCard` | View | what the agent wants, command/file in a mono block, risk line, Deny (secondary) + Allow (primary); keyboard: A / D |
| `Transcript` | TextView | mono 13 px; tool calls with `⏺` bullets; diffs with `diff-add`/`diff-del` backgrounds; "Worked for 85s" footers in `muted` |
| `Composer` | Input (multiline) | mono, placeholder "Message", attach icon button, Send primary `sm`; Cmd/Ctrl+Enter |
| `Sheet`, `Dialog` | Sheet, Dialog | confirmations and approvals on phones |
| `Toast` | ToastStack | short results ("Approved", "Copied"); never for errors that need action |
| `EmptyState` | Text | one muted sentence, optional single ghost action |
| `Switch`, `Select` | Switch, Select | settings |

## 7. Screens

| Screen | Spec |
| --- | --- |
| **Sign in** | Centred card (max 380 px, `panel`, radius 12, padding 32): app mark, "Sign in to Laelaps" (28 px), muted "We'll email you a link.", Email field, primary pill "Email me a link" full width. On the hub's own web page, when the hub has GitHub sign-in on (`GET /v1/auth/options`), a muted "or" between two `border` hairlines and a secondary pill "Continue with GitHub" full width under it; GitHub's return lands on the same card ("Finishing with GitHub…", or the reason in muted text and a primary "Back"). Sent state: "Check your email", the address in `fg`, muted "The link works once and expires in 15 minutes.", ghost "Use a different email". No hub address on web; on native a muted "Hub: host · Change" link under the card. |
| **Home / Needs you** | Desktop: sidebar + empty main or the first item that needs you. Phone: grouped list. Empty: "Nothing needs you." in the main pane, muted. |
| **Session** | Header: title, the "Needs you" pill while an approval is open, a mono "path · machine · agent" line (layout `session.meta`) with "Live", then Stop (while a run is on) and an overflow menu. Transcript (§6) with inline approval cards on wide screens; on phones an open approval comes up once as a bottom sheet and the transcript keeps a "Review" row (layout `session.approvalSheet`). Composer pinned to the bottom: `❯` mono input, attach and photo icon buttons, the "⌘↵ to send" hint on desktops, Send. Queued tasks and outbox items show as muted rows above it with "Queued", "Sending…" or "Failed · Retry"; attachments as chips. |
| **Machines** | Sidebar sections on desktop (the machine's header row opens its page); a list on phones. The machine page: title with its presence dot, "Online · 3m ago", its sessions in state order (layout `machine.row`), an About group; header action "Add a computer" (secondary pill) opens the Approve a computer flow. |
| **Approve a computer** | Dialog (sheet on phones): code field (OtpInput, 8 characters, `ABCD-EFGH`), "Check code" primary; then the request's origin (code, time, country, IP) in a muted panel and Deny / Approve. A code named by the opened link is only shown for comparison, never filled in. |
| **Members** | Settings sub-page: rows with avatar letter, name, email in `muted` (when the hub sends one), role Select, an overflow menu with Remove (confirm dialog, destructive). No invites: nothing accepts them (GitHub sign-in, back since M2-003i, signs in only linked members and the owner). |
| **Workspaces** | Cloud workspaces (M7-012a; client-api.md §5.18). A page from the sidebar's Workspaces row (the phone home's Cloud row, the palette): one row per workspace with its run-state dot ("Running", "Queued", "Stopped"), name and repos; header action "New workspace" (secondary pill, admins only; others read "Only admins can make, start or archive workspaces."). |
| **New workspace** | A form (400 px measure): Name; Repos, one card per repo (Repo `owner/name` in mono, Branch and Issue optional) with "Add a repo" and "Remove this repo"; Task (optional, multiline); "Use my Claude sign-in from", a row of pills (None and each workspace; the one this device used last, or else the one others copy, is chosen first) with a muted line saying what it means; "Create workspace" (primary) and Cancel. Repos send `github: "github_app"`, egress is `@claude-code`. A refusal shows under the form in the hub's own words; a 429 opens the workspace with its place in the queue. |
| **Workspace** | Header: name with its run-state dot, "Running · standard-2", "Start" (secondary pill, admins, when not running). Body: a note from the create or start (started, the task did not launch, or the queue place); Claude Code (rows Sign in to Claude, Save sign-in for tasks, Sign-in status, while it runs; else "Start the workspace to sign in to Claude Code here."; a muted line that only its maker can open them); Task (Open the task, and each draft pull request, which opens on GitHub); Repos (mono repo, branch or issue, work branch); About (State, Size, Sign-in from, Allowed hosts, Image, Made); "Archive workspace" (ghost) behind a destructive dialog. |
| **Workspace terminal** | A page per program (`login`, `setup-token`, `status`), line by line, not a terminal emulator: a muted line on what to do, the output in Geist Mono with colours dropped and each URL a link, then a bar pinned to the bottom: "Open claude.ai/…" primary pills for the latest links, a `❯` mono input ("Paste the code here") with Send, and ghost keys ↑ ↓ Return. Header status "Connecting…", "Connected", "Finished", "Closed"; Close while open, "Open again" after (each opening starts the program anew). |
| **Settings** | Sections: Notifications (Switch), Appearance (System / Dark / Light), Organization (Members), Account (Sign out; a "GitHub" row with "Link GitHub" where GitHub sign-in is on, and what the link came to in muted text under it). |

### The app's name and mark

The app is **Laelaps**: in the myth, the hound that never fails to catch what it hunts, and the
destined counterpart of the Teumessian fox (Teumi, the mascot of modron, the coding-agent harness
it sits beside). Laelaps is the watcher that catches everything that needs you, on every machine.

- **Mark today:** Laelaps as a sitting wolfhound in black sable, drawn to Teumi's standard: a
  16 × 16 pixel sprite, flat colours, a dark outline, one gold accent (Teumi wears a gold
  diadem; Laelaps wears a gold collar with a red tag). Palette: `k` #1B1626 outline, `D` #2B2632
  and `d` #453E4E sable, `T` #B98454 and `t` #8C5F38 tan, `w` #FFF8E7 cream, `y` #D9A520 and
  `Y` #F6D774 gold, `r` #E5484D tag. Three drawings: the 16 × 16; an 8 × 8 for 12 px and under;
  a 6 × 2 badge for the terminal.
  - **Where:** `AppMark` (`ui/components/Button.tsx`) draws it untinted on no tile (its own
    outline carries it, on dark and light): 1x (16 px of art in the 20 px slot) in the sidebar
    header, 2x (32 px) on the sign-in card, the 8 × 8 at 1x wherever the mark is 12 px or less.
    It is decorative: "Laelaps" is written beside or under it, so screen readers skip it.
  - **Icons:** the 16 × 16 on the dark `background` (#0b0c0e), centred: apple-touch-icon 180
    (10x), the manifest's 192 (10x) and 512 (28x) `purpose: any`, maskable 192 and 512 (scaled
    so every pixel is inside the 40% safe circle), and a 32 px favicon (the 16 × 16 at 2x on
    transparency: the tab draws it at 16 px, so every pixel stays one; the 8 × 8 loses the face).
  - **Terminal:** the badge, one row of six `▀` Cells (foreground the top pixel, background the
    bottom one), drawn as a canvas so nsh keeps its colours: true colour when `COLORTERM` is
    `truecolor`/`24bit`, else the nearest xterm-256 entry (16 colours when `TERM` names
    neither). Under `NO_COLOR` the plain "L".
  - **The rule:** nearest neighbour only. Every art pixel is a whole number of screen pixels
    (`shape-rendering="crispEdges"` in the SVGs, integer scales in the PNGs); never smooth it,
    never a fractional size.
  - **Source:** `ui/icons/laelaps-mark.json` (the grids and palette). `python3
    ui/icons/gen-mark.py` writes `laelaps-16.svg`, `laelaps-8.svg` and `ui/icons/web/*.png`, and
    `--check` (CI) fails when they drift; `scripts/hub-assets.sh` puts the PNGs over the ones
    nsh resamples from nsh.json `icon` (which would blur them). The badge reads the JSON itself.
- **Names that moved** (UX-006c, each with the old name still working):
  - the repository: `howlerops/laelaps` (GitHub redirects `howlerops/sprite-machine`);
  - the command: `laelaps` in usage, help and docs; `sm` is the same binary and stays as its
    short name for good (sandboxes, scripts, the workspace image, nsh's `"execute": ["sm"]`);
    a palette command may say `{"laelaps": [...]}` or `{"sm": [...]}`, and both run `sm`;
  - the UI folder: `~/.config/laelaps/ui` (`$XDG_CONFIG_HOME`, `%APPDATA%\laelaps\ui`). While
    only `~/.config/sprite-machine/ui` exists it is used, with a one-line hint, until
    `laelaps ui migrate` moves it; the app may read both;
  - `LAELAPS_UI_CONFIG_DIR` and `LAELAPS_UI_SAFE`, with `SM_UI_CONFIG_DIR` and `SM_UI_SAFE`
    still read;
  - the Keychain service `laelaps` and `~/.config/laelaps/{credential,session}.json`. The old
    service `sm` and `~/.config/sm/` are read when the new place is empty and copied over
    (logged, the old copy kept until a logout or a revoke);
  - a second URL scheme, `dev.howlerops.laelaps`, beside `dev.howlerops.spritemachine`.
- **Names that stay** (no rename is worth what it breaks):
  - the nsh app id `dev.howlerops.spritemachine.ui`: nsh keeps the app's storage (the sign-in,
    the hub, choices, the cached profile) under it on the local hosts
    (`~/Library/Application Support/<id>/storage.json` on macOS), and the web manifest's `id`,
    which identifies an installed web app, is the same string. A new id signs everyone out of
    `laelaps ui` and orphans installed web apps; nothing a person sees shows it;
  - the Cloudflare names: the Workers `sm-hub-production`, `sm-hub-a2a-production`,
    `sm-hub-flows-production` and `sm-workspace`, their Durable Object classes and namespaces,
    the D1 database, the R2 buckets, the queues, the analytics datasets and the rate-limit
    namespaces. A Durable Object's state (threads, machines, workspaces) is bound to the Worker
    script and class that own it: a renamed Worker starts empty. Secrets cannot be read back to
    copy, so a new Worker would need new ones: a new `MASTER_KEY` cannot decrypt the orgs'
    stored credentials, a new `ATTACHMENT_SIGNING_KEY` breaks every attachment link, a new VAPID
    key breaks every push subscription;
  - the token prefixes (`smt_`, `smm_`, `sml_`), the `SM_*` variables inside sandboxes and CI,
    and the secret names: tokens already issued carry them and the hub checks them;
  - the A2A extension URI `https://github.com/howlerops/sprite-machine/a2a/ext/turn-event/v1`
    and the schema ids under `https://sprite-machine.dev/`: identifiers clients match byte for
    byte, not links;
  - the crate and package names (`runner`, `hub`, `cli`, `@sprite-machine/omp-bridge`, …):
    internal, and no one types them.
  None of these is shown to a person.

## 8. Copy

- Sentence case everywhere ("Sign out", not "Sign Out").
- Buttons say what happens: "Allow", "Deny", "Email me a link", "Add a computer".
- Errors say what to do next: "That link has expired. Send a new one."
- Times: "now", "4m", "2h", "3d"; absolute dates only in tooltips.
- No exclamation marks, no "Oops", no brackets around labels.

## 9. Accessibility

[a11y.md](a11y.md) is the checklist. In short: AA contrast in both themes (body text ≥ 4.5:1,
including `muted`, `attention`, `working` and `danger` on `bg`, `panel` and `raised`; checked: the lowest is 5.35:1), a visible 2 px focus ring, labels on every control,
status changes announced, 44 px touch targets, Dynamic Type / font scale honoured, reduced
motion honoured.

## 10. How a screen is checked

1. It uses only §4 tokens and §6 components.
2. Screenshots at 1440×900 and 390×844, dark and light, plus the terminal host, attached to
   the PR.
3. The a11y.md row for the screen is updated.
4. Every string fits §8.
5. Whatever it shows that a person might want to rearrange, hide or restyle is reachable from
   §11's files (a layout key, a theme token or a mod slot), and `AGENTS.md` says how.

## 11. Make it yours: the app your agent can change

Like Herdr, Laelaps keeps its look and arrangement in plain files, with an `AGENTS.md`
that explains them to the person's own coding agent. The person says what they want; their
agent edits the files; the app picks the change up while it runs. Our standard (§2–§9) is
the default the files start from, not a ceiling. How to use it: [customizing.md](customizing.md).

### 11.1 The files

```
~/.config/laelaps/ui/
├── AGENTS.md         what an agent can change, the schemas, examples, how to check and undo
├── settings.json     appearance (system | dark | light), theme name, density, font size, sounds
├── keys.json         shortcuts: command id → keys
├── themes/
│   └── <name>.json   nsh theme format: any §4 token, per appearance
├── layouts/
│   └── main.json     sidebar sections and order, which groups show, row fields, panes
├── commands/
│   └── <name>.json   palette entries that run a `laelaps` command or send a prompt to a session
└── mods/             code, on local hosts only (§11.4)
    └── <slot>/<name>.js
```

- **The defaults live in the app.** The built-in theme is `ui/theme.json` (nsh.json `"theme"`),
  the built-in layout and settings are `ui/config/defaults.ts` (plain data), and
  `ui/config/ui.ts` applies them: `setTheme` over the built-in theme, a layout signal the shell
  reads, the appearance setting. The files below are read over these defaults.
- **Schemas are the contract.** Each JSON file has a JSON Schema in `ui/schema/` (shipped with
  `laelaps` and served by the hub at `/v1/ui/schema/<file>.json`). `AGENTS.md` names each one, lists
  every layout key and token with its default, and gives three or four worked examples ("hide
  Machines", "make Needs you red", "put the age before the title").
- **`laelaps ui init`** writes the defaults and `AGENTS.md` (never overwriting a file that exists).
  `laelaps ui check` validates every file against its schema and the accessibility floor (§11.5) and
  prints what is wrong in words an agent can act on. `laelaps ui reset [file]` goes back to defaults.
- **History.** `laelaps ui init` makes the folder a git repository and every `laelaps ui push`
  commits first, so "undo the last change" is `git revert`, and an agent can see what it changed.
- **Who pushes.** The profile is the person's, so `laelaps ui push` and `pull` use a user session:
  `laelaps ui login` (email link, client-api.md §5.7), kept in the keychain or a `0600` file outside
  the folder. The machine credential from `laelaps login` is not accepted on user routes.
- **The app's side.** `laelaps ui` starts the app with `LAELAPS_UI_CONFIG_DIR` (the folder) and,
  for `laelaps ui --safe`, `LAELAPS_UI_SAFE=1`. The app also reads the old names
  (`SM_UI_CONFIG_DIR`, `SM_UI_SAFE`), and uses `~/.config/sprite-machine/ui` while that folder
  exists and `~/.config/laelaps/ui` does not (`laelaps ui migrate` moves it).

### 11.2 How a change reaches each host

| Host | Reads the files from | When it applies |
| --- | --- | --- |
| `laelaps ui` (terminal), desktop window | the folder itself (`LAELAPS_UI_CONFIG_DIR` or `SM_UI_CONFIG_DIR`, else `~/.config/laelaps/ui`, else the old `~/.config/sprite-machine/ui`); the hub's copy when there is no folder | on save: nsh has no file watcher, so the app polls the files' sizes and times every 1.5 s and applies the folder again when they change |
| Web page (`hub.howlerops.com`) and phones | the hub: the person's synced copy | after sign-in, when the app comes back to the front, and every 5 minutes while it is in front (`GET /v1/ui/profile` with `If-None-Match`: a `304` while nothing changed); the hub has no per-user channel to push it |

`laelaps ui push` (an agent can run it) runs `laelaps ui check`, then uploads the declarative files
(settings, keys, themes, layouts, commands) to the hub as the signed-in user's UI profile:
one JSON document per user, at most 256 KB, validated again by the hub against the same
schemas. The web and phone apps load it after sign-in and apply it with the same code as
the local hosts (`ui/config/profile.ts`); the local hosts build the same document from the
folder by the CLI's rules (`ui/config/folder.ts`). A person can also pull it on another
computer with `laelaps ui pull`.

- **The last good profile is cached** (with its ETag) in the app's storage and applied at the
  next launch before the network answers; signing out forgets it.
- **Layer by layer.** Settings, the theme (the one `settings.theme` names, over the built-in
  one, its `text-*` steps times `settings.fontScale`), the layout (`settings.layout`), keys and
  commands apply one at a time; a layer that fails its shape check (or a theme nsh cannot read,
  or one whose focus ring or text would not show) is skipped with a toast naming it, and the
  others still apply. `density: comfortable` gives rows more room; `times: absolute` shows
  clock times in rows; `sounds` is kept, but nothing plays yet.
- **Appearance chosen in the app** (Settings, the palette) wins over the profile's
  `appearance` until a new version of the profile arrives that names one.
- **What a local host can read.** nsh grants file access by fixed roots in `nsh.json`; the app
  asks for read access to `~/.config/laelaps/ui` and the old `~/.config/sprite-machine/ui` only.
  A folder elsewhere (a `LAELAPS_UI_CONFIG_DIR` or `XDG_CONFIG_HOME` outside those paths) cannot be read, and the app uses the
  hub's copy instead.
- **Settings** shows where the UI comes from ("Customized by your UI profile · version 3 ·
  updated 2m ago", or the folder's path), with Reset to defaults (`DELETE /v1/ui/profile`, after
  a confirm) and How to customize ([customizing.md](customizing.md)).

### 11.3 What can change, by layer

| Layer | Examples | Where it works |
| --- | --- | --- |
| Theme | any colour, the radius, fonts (from a fixed list on web), density | everywhere |
| Settings | appearance, font size, density, sounds, relative or absolute times | everywhere |
| Layout | sidebar sections and order, hiding a group, which fields a row shows, the phone home groups, a second pane | everywhere |
| Keys and commands | rebinding, palette entries that run `sm` commands or send a fixed prompt | everywhere (commands that run `sm` only where `sm` runs) |
| Mods | new row badges, a header action, a custom panel, a timer on each session | local hosts only |

### 11.4 Mods: code, local only

A mod is a small JavaScript module, loaded by the local hosts (terminal, desktop) from
`mods/<slot>/<name>.js`. Its default export is a function: the app calls it with a read-only
snapshot (plain data) and draws what it returns (plain data) in a named slot, with its own
components. A mod never produces markup or touches the app's objects.

| Slot | Called with | Returns | Drawn as |
| --- | --- | --- | --- |
| `sidebar.row.trailing` | `{session, machine, now}` per session row | a text (≤ 16) or `{text, tone}`, or `null` | a short mono text at the end of the row |
| `session.header.actions` | `{session, machine, now}` | up to 3 `{label, action}` | ghost buttons in the session's header |
| `session.footer` | `{session, machine, now}` | a text (≤ 120) or `{text, tone}` | a line above the composer |
| `home.section` | `{sessions, machines, now}` | `{title, rows}` (≤ 10 rows of ≤ 80) | a titled card on the home |
| `palette.commands` | `{sessions, machines, now, session}` | up to 10 `{label, action}` | palette entries under "Mods" |

`session` is `{id, title, status, machine, startedAt, lastEventAt}` (status in the §3 words,
times in ms; `startedAt` is when it entered its status as far as the app has seen), `machine` is
`{id, name, presence}`, `tone` one of `muted`, `attention`, `working`, `danger` (theme tokens), and
`action` either `{prompt}` (sent to the session through the outbox) or `{command: <palette id>}`
(not sign out, not another mod's). The app calls a mod when its data changes and once a second
while any mod is on (for timers).

**The sandbox.** Each mod runs in a QuickJS runtime of its own, not the app's: an nshm crate in
the app (`ui/ext/sm-mods`, over `crates/mod-sandbox`) built on the same QuickJS library as nsh's
engine (`quickjs-jit`, pinned to nsh-js's version). The runtime has the language's built-ins only:
no `fetch`, `require`, `process`, `console`, timers, module loader (an `import` fails), files,
network or nsh, and no reference to the app's globals; the two runtimes share nothing but the JSON
strings passed between them, and the input is parsed afresh for every call. Limits: 16 MiB of
memory per mod, a 256 KiB stack, 50 ms per call (and for loading), enforced by QuickJS's interrupt
handler (an error the mod cannot catch), and 16 KiB of returned JSON. A mod that does not load,
throws, runs too long, runs out of memory or returns the wrong shape for its slot is turned off,
with a toast naming it ("Mod sidebar.row.trailing/timer is off: took too long"), until its file
changes or the person turns it on again.

**Where they run.** nsh.json links `sm-mods` for macOS, Linux and Windows only (the desktop windows
and the terminal host); on the web and phones `sm-mods` resolves to `ui/config/mods-off.ts`, so
those bundles carry no mod runtime and every slot stays empty. Safe mode loads no mods. The hub
serves one origin to every session in an org, so stored code there would let anyone who can write
a profile run script in the owner's browser: `laelaps ui push` never uploads `mods/`, and the hub
refuses a profile with a `mods` key. (If mods on the web are wanted later, they need their own
review: signed mods, a sandboxed iframe origin, and an allow-list.)

**Loading.** The app reads `mods/` from the UI folder with the rest and polls it on its own every
1.5 s, loading again only the mods whose file changed. Settings › Your UI lists each mod with its
state and an on/off switch (kept in the app's storage on that computer).

**Permissions.** `mods/<slot>/<name>.json` is the manifest, `{"permissions": []}`. No permission
can be granted yet (network, files and process stay denied), and a mod whose manifest asks for one
is not loaded ("it asks for network; mods cannot be given permissions yet"). The flow planned for
later: the app shows such a mod once, with what it asks for in words (a host for network, a folder
for files), and loads it only after the person allows it; the grant is kept on that computer for
that mod and that version of its file (a changed file asks again), Settings lists and revokes it,
and the Rust side hands the mod only the calls the grant names (a `fetch` limited to the host,
reads under the folder), never the app's own capabilities.

### 11.5 Guard rails

- **Accessibility floor.** `laelaps ui check` and the hub refuse a theme whose text tokens fall
  below 4.5:1 against the surfaces they sit on (3:1 for large text and the focus ring), and a
  layout that hides Needs you entirely. The error names the token and the ratio.
- **Safe mode.** `laelaps ui --safe` (which sets `LAELAPS_UI_SAFE=1` for the app), or `?safe` on the
  web address, starts with the built-in theme, layout and keys, no profile (neither the
  hub's, its cached copy, nor the folder) and no mods, and shows a banner "Safe mode · Your UI
  profile is off" with "Reset my UI profile" and "Leave safe mode".
- **A bad file never blanks the app.** A file that fails its schema is skipped with a toast
  naming it; nsh's `setTheme()` already refuses an unreadable theme and keeps the current one.
- **Status meaning is fixed.** A theme can recolour `attention`, but cannot remove the Needs you
  state, its label or its announcement to screen readers.
- **No secrets in the profile.** The hub rejects a profile with values shaped like tokens or
  keys, and the schemas have no field for them.
