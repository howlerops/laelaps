# Laelaps UX/UI standard

Status: **in use** (2026-12-24: the look and the flows of Teumi's family). Every screen in `ui/` (the hub's web page, `laelaps ui` in a
terminal, the desktop window) follows this document. A change that adds or alters a screen
updates this document in the same PR, the way [a11y.md](a11y.md) is kept.

## 1. Where the look comes from

Laelaps belongs with **Teumi**, our coding agent: the hound that never fails to catch, beside the fox
that is never caught. Someone who works in Teumi's terminal all day should know at a glance what a
colour or a mark means here. So Laelaps takes Teumi's meanings whole and keeps a typeface that is
easier to read on a phone:

- **One gold, and it is always you**: your words (`❯`), and whatever waits for you. Nothing else is gold.
- **Marks, not badges**: `✓` done, `✗` failed, `■` stopped, `◐` working, `?` waiting for you.
- **The question takes the place where you type**, in the only gold frame.
- **Steps fold** into one line ("Ran 3 commands, changed 1 file") and open on a press.
- **A flat page**: one background, soft bands for what is raised, hairlines, no cards on cards.
- **The hound is alive only where work is**: at the foot of a task and beside Your computer.

The words are Geist and the code is Geist Mono (Teumi is mono throughout; that stays the terminal's).
Dark is the default; light is a first-class theme that follows the system.

**The computer you never set up.** Like Fly's Sprites, a cloud computer is there when you need it and
asleep when you do not, and the browser is enough: you sign in once on **Your computer**, and every
task starts signed in, in a copy of its own. The hub's word is "workspace"; the screens say "Your
computer" and "copy". "Sandbox", "session", "machine" and "hub" are not words a person reads here.

## 2. Principles

1. **Who needs you comes first.** The first thing on every home view is the set of items
   waiting on a person. Everything else is quieter.
2. **One accent, kept for you.** Gold means "you" or "waiting for you". It is never used for
   decoration, links or primary buttons. Primary actions are neutral (ink on light, paper on dark).
3. **Lists, not dashboards.** Rows in sidebars and grouped lists, a detail pane beside them. No
   grids of cards, no walls of buttons, no bracketed labels like `[Inbox]`.
4. **Quiet chrome.** Hairline borders, soft surfaces, no shadows except on overlays (menus,
   dialogs, toasts). Text does the work; icons support it.
5. **Agent output is monospace, everything we write is sans.**
6. **Keyboard first on desktop, thumb first on phones.** Every action is reachable from the
   command palette (Cmd/Ctrl+K); every touch target is at least 44 px. The default keys
   (`ui/config/defaults.ts` `defaultKeys`, the defaults of §11's `keys.json`): Cmd/Ctrl+K palette,
   Cmd/Ctrl+J / Cmd/Ctrl+Shift+J next / previous task that waits for you, Cmd/Ctrl+B the sidebar, Cmd/Ctrl+Enter
   send, A / D on a focused question; Up / Down / Return walk the sidebar's rows. On an idea: E edits
   the page, Cmd/Ctrl+S saves it, H opens its earlier wordings, / goes to Ask Teumi. Shortcuts
   are shown as the platform writes them (`keymap.label`: "⌘K" on a Mac, browsers on a Mac too).
   What a person can do on the pages of an idea is one list, `ui/actionList.ts`: a button there names
   its action, and the palette and its keys do the same press. A new button without one fails
   `ui/actions.test.mjs`. The other screens' commands are still in `App.tsx`.
7. **Same model everywhere.** Web, desktop, phone and terminal show the same sections, rows and
   statuses. Only the layout changes (§5).
8. **Short words.** Sentence case, a verb on every button, relative times ("4m"), one idea per
   sentence.

## 3. Status vocabulary

One set of states for sessions, tasks and machines. Lists group by state in this order.

| State | Meaning | Mark | Label | Colour token |
| --- | --- | --- | --- | --- |
| Waiting for you | An approval or a question waiting on a person | `?`; its row has the gold bar | "Waiting for you" | `attention` |
| Working | An agent is running | `◐`, turning (still in reduced motion and in a terminal) | none | `working` |
| Done | Finished | `✓` | none | `done` |
| Failed | Ended with an error | `✗` | none | `destructive` |
| Stopped | Someone stopped it | `■` | none | `muted-foreground` |
| Idle | Nothing running yet | hollow dot | none | `muted-foreground` |
| Online / Awake | A computer that is there | filled dot | "Online", "Awake" | `muted-foreground` |
| Offline / Asleep | A computer that is not | hollow dot | "Offline", "Asleep" | `subtle` |

Lists show what waits for you, then what is working, then everything else as **Earlier**, newest first.

The status line under a row says what is happening in plain words: "Waiting for permission:
Allow pnpm db:migrate", "Editing src/pricing.svelte", "Worked for 85s".

## 4. Tokens

Defined once in the `theme` of `ui/nsh.json` (nsh resolves Tailwind natively; see nsh.dev
`docs/tailwind.md`) and used only by name. No hex literals in screens. nsh's theme sits over
shadcn/ui's token names, so ours use those names where one exists (`bg` is `background`, `fg`
is `foreground`, `panel` is `card`, `muted` is `muted-foreground`, `danger` is `destructive`) and add
`attention`, `attention-bg`, `working`, `done`, `link`, `diff-add` and `diff-del`. These defaults are also the built-in theme that §11 lets
people override, so every token here is a key a user's theme file can set.

### Colour

| Token | Dark (default) | Light | Use |
| --- | --- | --- | --- |
| `bg` | `#16181d` | `#fbfaf7` | the page, and the sidebar |
| `panel` | `#202227` | `#f0efed` | a soft group, an open step's output |
| `raised` | `#282a2e` | `#e8e7e5` | where you type, your own words, a row that waits for you |
| `accent` | `#34353a` | `#dbdad8` | hover, chips |
| `border` | `#323338` | `#dddcda` | hairlines |
| `border-strong` | `#494b4f` | `#c3c3c2` | hover and focus borders |
| `fg` | `#dcdcde` | `#24262b` | primary text |
| `muted` | `#9d9da0` | `#5a5b5e` | secondary text, meta, section labels |
| `subtle` | `#696a6e` | `#a1a1a1` | disabled and decorative only (below AA: never for text people must read) |
| `primary` | `#dcdcde` | `#24262b` | primary button background |
| `primary-fg` | `#16181d` | `#fbfaf7` | primary button text |
| `attention` | `#e2b340` | `#855900` | you: `❯`, what waits for you, the question's frame |
| `attention-bg` | `#2e2b21` | `#ede7d9` | a gold wash (toasts) |
| `working` | `#dcdcde` | `#24262b` | the turning half circle |
| `done` | `#7bcb7f` | `#256e2e` | `✓` |
| `link` | `#7fb2ff` | `#1f5fbf` | links in an agent's words |
| `danger` | `#f27d7d` | `#b32926` | `✗`, destructive |
| `diff-add` | `#2a3c31` | `#d9e4d7` | added lines |
| `diff-del` | `#422c30` | `#efd9d6` | removed lines |
| `ring` | `#e2b340` | `#855900` | focus ring (2 px) |

Letter tiles (people) are neutral: a colour here would look like a state.

### Type

- Sans: **Geist** (shipped as a font asset), falling back to `system-ui`. Mono: **Geist Mono**,
  falling back to `ui-monospace`.
- Scale (px): `11` section labels, `12` meta and pills, `13` mono and dense rows, `14` body
  (desktop), `16` body (phone) and inputs, `20` page titles, `28` sign-in title.
- Weights: 400 body, 500 rows and buttons, 600 titles. Titles at 20 px and above use
  -0.02em tracking (large text reads tighter).
- Line height: 1.45 body, 1.5 mono, 1.2 titles.

### Shape, space, motion

- Radius: `6` small controls and chips, `8` everything else (buttons, inputs, bands, frames), `12`
  overlays.
- Spacing: 4 px base; use 4, 8, 12, 16, 24, 32, 48.
- Row height: 32 px desktop, 44 px phone. Sidebar width: 260 px (resizable 220–360).
- Content measure: detail text at most 760 px wide; forms at most 400 px.
- Motion: 150 ms ease-out for hover/press/expand; 200 ms for sheets and dialogs; the working
  pulse is 1.2 s. All of it is off when the system asks for reduced motion.
- **The trail** (`Trail`): what is connecting, waking or starting has the hound's trail after its
  words, four of its pixels that dim one after another (1.2 s). It adds to the words and never stands
  for them; there is one on a page at a time (a task that reconnects has it at the foot, not beside
  its step). A page with nothing to show yet has the hound over it, trotting on the spot by one pixel
  of its drawing (`OnTheTrail`, from 0.4 s, so a quick page shows none). All of it is gone the moment
  the thing is there, and a step past its time limit stands still in gold with what is wrong. Under
  reduced motion the pixels and the hound stand still; a terminal has the words alone.
- Shadows: only overlays (menu, popover, dialog, toast): `0 8px 24px rgb(0 0 0 / 0.35)` dark,
  `0 8px 24px rgb(0 0 0 / 0.08)` light.

## 5. Layout

### Desktop and wide web (≥ 900 px)

```
┌──────────────────────┬──────────────────────────────────┬───────────────┐
│ ◧ Laelaps         ⌘K │  Fix the rate limit reset test   │ This task     │
│ ❯ New task           │  orders-api on sm/rate-limit     │ ✓ Read …      │
│                      │ ─────────────────────────────────│ ◐ Run tests   │
│ Waiting for you      │  ❯ your words, on a band         │               │
│ ┃? Use Redis …    4m │  the agent's words               │ Changed files │
│                      │  › ✓ Ran 3 commands, changed 1 …  │ limiter.js +3 │
│ Working              │                                  │               │
│  ◐ Fix the rate … 1m │ ┌ gold frame ──────────────────┐ │ Pull request  │
│                      │ │ Run npm install ioredis?     │ │               │
│ Earlier              │ │ 1 Yes, this once             │ │               │
│  ✓ Rewrite the … 2h  │ │ 2 No                         │ │               │
│                      │ └──────────────────────────────┘ │               │
│ Your own computers + │ ▚▞ Waiting for you               │               │
│ ▚▞ Your computer     │                                  │               │
│ J Jacob           ⚙  │                                  │               │
└──────────────────────┴──────────────────────────────────┴───────────────┘
```

- **Sidebar**: the mark, the name and the palette shortcut; **New task**; then your tasks, not your
  machines: Waiting for you (its rows on a soft band with a gold bar), Working, Earlier (the newest 12,
  then "Show N more"); then Your own computers, for people who use one. The foot has **Your computer**
  (awake or asleep, what is signed in), the account (its menu has Members, Notifications and Sign out)
  and Settings.
- **Main pane**: the selected task or page. Its header is the title, then a muted line saying where it
  works. The body scrolls; where you type is pinned to the bottom.
- **Nothing selected**: "What should we work on?" with the task box, then each question that waits, in
  its frame, answerable there.
- **Side panel** (from 1200 px, beside a task): its steps, the files it changed, its pull requests. A
  person can turn it off (Settings, the palette, the task's header).

### Phone and narrow web (< 900 px)

A stack:

1. **Home**: the mark, the name and the account; the task box; then one list (Waiting for you, Working,
   Earlier); then Your own computers when there are some. Pinned to the bottom, one line: Your computer.
2. **Task**: a back chevron, the title and where it works; the conversation; and at the bottom where you
   type, or the question that waits, in the same place.
3. A question is never a sheet over the page: it stands where the person's thumb already is.

### Focused or Full (IDEA-028)

Each person picks how much shows; the powers are the same. Full is everything above. Focused is the same
screens with ideas first, where the hub has ideas:

- **Home**: the box starts an idea, then what waits for the person, their five newest ideas and their
  tasks, whose rows name no computer, branch or folder. The task box is behind "Have code written" and
  opens by itself while it holds words. The person's own computers, Context and Your computer are behind
  **More**, with "Always show everything".
- **New task** asks for the words and the repo. The agent, what pays, the key check and the name are one
  line, "More choices", which says what they come to.
- **Ask Teumi** says "Ready" or "Not connected"; which computer is in its menu.
- **A question** about a step in the task's own copy says what a yes does, and shows the command or the
  change on "Show exactly what it does". One that can delete things, one about AGENTS.md or CLAUDE.md, and
  every one on a computer of the person's own shows it at once.
- **A thought** has "Ask about it" and "Explore it"; its notes and Delete are behind More.

Nothing is out of reach in either: the palette (Cmd/Ctrl+K) lists the same in both, and has "Show less:
ideas first" and "Show everything". It is chosen in Settings, and somebody with no idea and no task yet is
asked once on the home. The choice is `settings.view` in the person's UI profile (§11), so it is the same
on every device. It is never tied to a role or a person.

### Terminal (`laelaps ui`)

The same two panes, drawn by nsh's terminal host. Colours map to the 16 ANSI colours (attention
= yellow, done = green, danger = red, muted = bright black). Marks are the same characters, dots `●` `○`. Borders are single-line box characters.

## 6. Components

Built once in `ui/components/` on top of `nsh/base` (unstyled behaviour) and used by every
screen. Screens never set raw colours, sizes or radii.

| Component | Built on | Notes |
| --- | --- | --- |
| `AppShell` | ResizablePanels | sidebar + main on wide; navigation stack on narrow |
| `Sidebar`, `SidebarSection`, `SidebarRow` | Tree | mark, title, meta, trailing age; the selected row is `accent`; `you` is the gold bar on a band |
| `ListGroup`, `ListRow` | View, Button | 44 px rows; `flat` lists sit on the page, `task` rows have no line and no chevron, `you` as above |
| `StatusDot`, `Pill` | View, Text | §3 vocabulary only |
| `Trail`, `OnTheTrail` | View | after the words of what is connecting, waking or starting (§4 Motion); rendered only while that lasts |
| `AppMark`, `MarkStrip` | View | the hound: 16, 32 and 64 px; the strip is its head in one line, at the foot of a task and beside Your computer |
| `Button` | Button | radius 8; variants `primary` (ink), `secondary` (`raised`), `ghost`, `destructive`; sizes `sm` 28 px, `md` 36 px, `lg` 44 px; full-width inside a gold frame, on New task and on the sign-in card |
| `IconButton` | Button + Tooltip | 28 px square, ghost; tooltip on desktop |
| `Field` | Input | label above (12 px, `muted`), input on `raised`, 36 px (44 px phone); help/error text below |
| `CommandPalette` | Combobox / command palette in nsh/base | every action and every task |
| `Approval` | View | the question in a gold frame: a title that says what it wants to do, the command or change in mono, where it runs, then whole-sentence answers numbered in a column ("Yes, this once", "Yes, and don't ask again", "No") and "Or tell it what to do instead"; keyboard: A / D |
| `Transcript` | View | your words on a `raised` band behind a gold `❯`; the agent's words in sans; steps folded to one line with `✓`/`✗`; the current step after `◐`; "Changed N files" with counts and diffs; the agent's plan as a checklist (`✓` done, a gold `•` now, `○` to do) above the current step while a run goes on, and after it one line, "Plan: 2 of 5 done", that opens; a failed run in plain words with the agent's own line under it |
| `Sheet`, `Dialog` | Sheet, Dialog | confirmations |
| `Toast` | ToastStack | at the foot of a phone, over the header in a wide window so that it never covers what sends; short results ("Copied"); never for errors that need action |
| `Switch`, `Select` | Switch, Select | settings |

## 7. Screens

| Screen | Spec |
| --- | --- |
| **Sign in** | Centred card (max 380 px): the mark, "Sign in to Laelaps" (28 px). On the hub's own web page, when the hub has GitHub sign-in on (`GET /v1/auth/options`): what Laelaps does in one sentence, primary "Continue with GitHub" with "Your repos come with it.", a muted "or", then the Email field with a secondary "Email me a link"; without GitHub, the email form alone with a primary button. GitHub's return lands on the same card ("Finishing with GitHub…", or the reason and "Back"). Sent state: "Check your email", the address, "The link works once and expires in 15 minutes.", ghost "Use a different email". On native a muted "Hub: host · Change" link under the card. |
| **First visit** (`setup`) | The home of an admin with nothing signed in for cloud work and no computer of their own, until they finish or press "Skip for now" (kept on the device). The mark at 64 px, "Set up your computer", one sentence, then three steps: Sign in to Claude, Connect GitHub, Sign in to ChatGPT (only for Codex). Only the step that waits is in the gold frame with its button; done ones have `✓`. "Write your first task" as soon as one sign-in is there. |
| **Signing in to Claude or ChatGPT** | Two steps in the gold frame, opened by any "Sign in" (`Terminal` with `back`): "Open Claude and approve" (button, once the link is there), then "Paste the code it shows" with "Finish signing in"; for ChatGPT, "Type this code there" with the code large. It goes back by itself when it is done. What the program prints is behind "Show what Claude Code prints", and opens by itself, saying why, when no link comes in 20 s, a code is refused, or the program ends with an error. |
| **Home** | The task box first (admins): `❯`, "What should we work on?", chips for the repo and the agent (each a menu, set as the last task was; the branch shows when it is not the default one, and "API key" when Claude is billed per use), a photo, a file, the full form (the arrows in its corner) and Start. Start starts the task and opens its own page at once, with the words, the files and its first steps, while the files go up and its copy is made (M7-019): no other screen first (IDEA-040). On a device with no task yet the repo is the newest copy's. What is missing is asked on that page, in the gold frame, and the task then goes on by itself: "Which repo is this about?" with the repos to press, or the agent's sign-in; "Change what I wrote" goes back. A start that is refused comes back to the box with the words and why. On a computer Return starts and Shift+Return is a new line. "New task" anywhere opens this box, ready to type in. The box and the full form are two views of one form, so what is in one is in the other. While a task is starting, the box is one line, "Starting Fix the footer", which opens its page. A slash command after other words gets one line under the box: commands only run when the task starts with them. Then the tasks (§5). Nothing yet: the hound, "Nothing running yet", one sentence. The hub out of reach: "Can't reach Laelaps right now. Trying again", that tasks keep running, and how old the list is. |
| **New task** | The full view of the home box's form, only for whoever opens it (the arrows in the box's corner). The words first, in the big box, with its photos and files (at most 10, 20 MB each); then one line each, filled in and opened by a press, one at a time: Repo (picked from the connected GitHub accounts, M6-001c, or typed), Start from (branch, issue), Agent (Teumi first; the last one used after that), Pays with (the plan's sign-ins, or for Teumi and oh-my-pi a Claude API key, M4-009d), Name (made from the words). "Add another repo". A missing sign-in stands above Start in the gold frame. "Runs in a cloud copy of its own and ends in a draft pull request." As a full copy of another task's copy or of Your computer (M4-013a), the first line is Copy of, with "Start clean instead" in it, and the copy's repos are shown, not chosen. Start opens the task; a full account (429) opens the copy with its place in line; a refusal shows in the hub's own words. Repos send `github: "github_app"`; egress is `@claude-code` and `@openai`. |
<<<<<<< HEAD
| **Task** | Header: title; "orders-api on sm/rate-limit" for cloud work, "path · computer · agent" for a computer's own (layout `session.meta`); an overflow menu (Where it runs, New task from here, the side panel). The conversation (§6 `Transcript`). Cloud work that has not begun shows three steps getting ready. A pull request is a band with "Review on GitHub". A run that ended because the sign-in did offers "Sign in again" and "Start this task again" in the gold frame. At the bottom: the question, or where you type (attach, photo, Send), then the hound with one word for how it stands ("Working", "Waiting for you", "Done", "Reconnecting…") and Stop or the agent's name. Queued and unsent messages show as muted rows above it. While an agent that takes one works, a message goes to it at once: its row says "Teumi gets it at its next step", and then it stands in the conversation where it was read; one that waits has "Send now". Beside the hound, where the computer lets a person change it, one quiet button says how the task works ("Asks first · claude-opus-5 · High") and opens "How this task works": when it asks, the model and the effort, as rows to pick. A change is shown as made only when the agent has taken it. Each **pull request** is a card (APP-005): its repo, how many files changed, and in a line what stands in the way, or that every check passed; "Merge it" asks first and does it under the person's own name on GitHub, so nobody has to go there. The **app** a task built (APP-003) is a card before its pull requests: its title and version, "Open the app" (in the browser, privately), Earlier versions. Where the hub can put apps live (APP-004), "Put it live" stands under it; it asks first and says that anyone with the address can open it. Then the card has the address, "Open the live app", "Copy address", "Undo" and "Take it off"; each change asks first, and Undo says what it can't bring back. "Live" is said only once the public page answered. With two people or more here, the first time waits for a second one's yes (APP-007): the card says who asked, with "Put it live" and "Say no" for the others and "Take it back" for whoever asked. |
| **Context** | From the home's row "Context", above Your computer, with the number that waits in gold; only on a hub that keeps shared context (client-api.md §5.20). First what waits, in the gold frame: an agent's suggestion, whole, with Keep, Edit and Dismiss, or "Which one is right?" with both copies. Then the repo when there is more than one, and its Decisions, Plans and "Ideas, not agreed yet": one row each, opened by a press for its details, Edit, Replace and Retire. A plan nobody touched for 30 days asks "Still true?". Older ones are behind "Show 3 older". Last, on a hub set up for it, one line on knowledge-ops, with Connect when it needs a token (from 14 days before it runs out). |
| **Context on a task** | "What this task was told first" above the conversation opens the exact note its agent got. Suggestions stand under the last message as the same cards. Keep, under your own messages and the last answer of each turn, opens the entry's form with the words in it. |
| **Ideas** | Only where the hub has ideas on: "Ideas" under New task in the sidebar, under the task box on a phone (and on the first visit there: ideas need no sign-in), and in the palette. The box that starts one first (`❯`, "What's the idea? Say it any way you like.", Start; Return starts on a computer), then one row per idea, the newest change first, with who changed it and when. At the foot, only while there is something in it, "Recently deleted (2)": it opens to a row each, with who deleted it, how long it is kept (30 days), "Bring back", and "Delete now", which asks first. |
| **An idea** | Header: its title, "Changed by Bo, 2m ago", an overflow menu (Earlier wordings, Delete this idea). Its page, read as a page (headings, lists, links) with "Edit the page", and "Show me a sketch" beside it while there is none, whatever the conversation is at; writing is a title and one plain box, Save (Cmd/Ctrl+Return) and Cancel. A new idea opens on the conversation (IDEA-040): the words typed are the first message to Teumi and are sent at once, and are kept as the page's first wording. In a wide window the conversation stands alone until Teumi has written the page, then beside it ("The page" shows it sooner); on a phone "The page" goes there. Teumi writes a short title and the page, or asks one question first when two readings would give different pages. The page holds what the idea has, and nothing it doesn't (IDEA-042): no section shows while it is empty, on an old idea as on a new one. What comes next is said once, by the conversation where it is beside the page and else, until there is a conversation, in a card under the words: a sentence and at most three buttons, the first in ink. With nothing written that is "Draft it for me"; with a line or two "Interview me", then "Show me a sketch" and "Write the rest for me"; with more, "Show me a sketch" first; with notes nobody went through, "Pick out what matters". With more on the page and a sketch, **"Build it"** leads (APP-002); with only one of the two it stands behind, and once it was built it reads "Build it again". They come from what is on the page, with no agent asked. Everything a person brings starts from one **Add** in the header: Record, Upload a recording, Paste notes or a transcript, Add a file or photo, Start a side thought; a file can also be dropped on the page. **Talk** (IDEA-019) stands beside the question's box, and at the foot of the page on a phone, where the browser records and the hub turns recordings into text: press, talk, press Done. A strip under the header says "Writing down what you said…", with "Don't send it", and then the words go to Teumi as if they had been typed; the recording and its text stay with the idea like any other. A page that was closed meanwhile goes on with it for an hour. Record, under Add, only keeps the recording. What is on its way stands in a strip under the header, in every view of the idea, with why one did not go. Each button of Teumi's is one message in the conversation, sent when it is pressed and never before; Undo, or leaving the side thought, takes it back. Nothing is sent, and no cloud computer starts, because a page is opened. What is not saved is kept on the device and comes back. When someone else saved first, the gold frame says so over both wordings: Show mine, Show theirs, Keep writing. Under the page its Notes and recordings (talks, in the specs), each read word for word. Under them its Files (IDEA-010), with "Pull out what matters" while Teumi can read one: a sound with Play and a line to drag in, a photo small, Open for any; Delete puts one under "Recently deleted" there. Deleting the idea asks first and says it can be brought back for 30 days; deleting a wording, notes or a thought asks first and says it can't be undone. A wording Teumi wrote reads "Changed by Teumi, for you", and while it is the newest a line over the page says so, with "See what changed" and "Undo"; after that "Undone…" with "Undo that". Going back never goes over words somebody saved since: it says who did, and offers the older wording. **Earlier wordings** (IDEA-012): each one reads as a page, or by what changed in it: whole sentences, what went struck through on `diff-del`, what came on `diff-add`, the paragraphs between only counted. "Go back to this" saves its words as the newest version. Between page and notes, What stood out (thoughts, in the specs), each in the words it was said in, with "Ask about it", "Explore it", "Open the notes" and Delete. Between page and those, the Sketches: "Show me another" asks Teumi for one; each says its version and who built it, with Open and Earlier versions for whoever is signed in, and "Share with a link" for anybody else, off until somebody turns it on; then Copy link and "Turn off the link" (IDEA-043). A sketch opens in the browser, never in the app. **Build it** saves this version of the page and of the newest sketch as a numbered brief and starts a cloud task from it, on the page every task starts on. The first time that page asks "Which repo should the app's code go in?", with "A new private one" first where Laelaps can make it (APP-006); after that the app's code goes where it went before. "Back to the idea" takes it back, and what was typed for another task is in the box still. Under the sketches the Builds: each with "Open the app" once its task showed one (APP-003), "Open the task" and its pull requests; one that did not start says why there. Then the **Side thoughts** (detours, in the specs; IDEA-037): starting one asks what about and opens a page of its own, on the conversation, with those words sent. Open ones are rows, finished ones fold away under "Finished (2)". Its page begins with a card: "A side thought of Inbox" (a press goes there, and so does back), what it went off on, then "Bring back…", "This is the real idea", "It's its own thing" and "Leave it". **Bring back** shows the page part by part, each with a box, all picked at first; "Bring back 2 parts" puts them at the end of the other page with a link, and opens it. |
=======
| **Task** | Header: title; "orders-api on sm/rate-limit" for cloud work, "path · computer · agent" for a computer's own (layout `session.meta`); an overflow menu (Where it runs, New task from here, the side panel). The conversation (§6 `Transcript`). Cloud work that has not begun shows three steps getting ready. A pull request is a band with "Review on GitHub". A run that ended because the sign-in did offers "Sign in again" and "Start this task again" in the gold frame. At the bottom: the question, or where you type (attach, photo, Send), then the hound with one word for how it stands ("Working", "Waiting for you", "Done", "Reconnecting…") and Stop or the agent's name. Queued and unsent messages show as muted rows above it. While an agent that takes one works, a message goes to it at once: its row says "Teumi gets it at its next step", and then it stands in the conversation where it was read; one that waits has "Send now". Beside the hound, where the computer lets a person change it, one quiet button says how the task works ("Asks first · claude-opus-5 · High") and opens "How this task works": when it asks, the model and the effort, as rows to pick. A change is shown as made only when the agent has taken it. An agent that lost the conversation says so in one muted line where it happened: what it goes on from, that its files are the newest backup's when they are, and what to do. |
| **Context** | From the home's row "Context", above Your computer, with the number that waits in gold; only on a hub that keeps shared context (client-api.md §5.20). First what waits, in the gold frame: an agent's suggestion, whole, with Keep, Edit and Dismiss, or "Which one is right?" with both copies. Then the repo when there is more than one, and its Decisions, Plans and "Ideas, not agreed yet": one row each, opened by a press for its details, Edit, Replace and Retire. A plan nobody touched for 30 days asks "Still true?". Older ones are behind "Show 3 older". Last, on a hub set up for it, one line on knowledge-ops, with Connect when it needs a token (from 14 days before it runs out). |
| **Context on a task** | "What this task was told first" above the conversation opens the exact note its agent got. Suggestions stand under the last message as the same cards. Keep, under your own messages and the last answer of each turn, opens the entry's form with the words in it. |
| **Ideas** | Only where the hub has ideas on: "Ideas" under New task in the sidebar, under the task box on a phone (and on the first visit there: ideas need no sign-in), and in the palette. The box that starts one first (`❯`, "What's the idea? Say it any way you like.", Start; Return starts on a computer), then one row per idea, the newest change first, with who changed it and when. At the foot, only while there is something in it, "Recently deleted (2)": it opens to a row each, with who deleted it, how long it is kept (30 days), "Bring back", and "Delete now", which asks first. |
| **An idea** | Header: its title, "Changed by Bo, 2m ago", an overflow menu (Earlier wordings, Delete this idea). Its page, read as a page (headings, lists, links) with "Edit the page", and "Show me a sketch" beside it while there is none, whatever the conversation is at; writing is a title and one plain box, Save (Cmd/Ctrl+Return) and Cancel. A new idea opens on the conversation (IDEA-040): the words typed are the first message to Teumi and are sent at once, and are kept as the page's first wording. In a wide window the conversation stands alone until Teumi has written the page, then beside it ("The page" shows it sooner); on a phone "The page" goes there. Teumi writes a short title and the page, or asks one question first when two readings would give different pages. The page holds what the idea has, and nothing it doesn't (IDEA-042): no section shows while it is empty, on an old idea as on a new one. What comes next is said once, by the conversation where it is beside the page and else, until there is a conversation, in a card under the words: a sentence and at most three buttons, the first in ink. With nothing written that is "Draft it for me"; with a line or two "Interview me", then "Show me a sketch" and "Write the rest for me"; with more, "Show me a sketch" first; with notes nobody went through, "Pick out what matters". With more on the page and a sketch, **"Build it"** leads (APP-002); with only one of the two it stands behind, and once it was built it reads "Build it again". They come from what is on the page, with no agent asked. Everything a person brings starts from one **Add** in the header: Record, Upload a recording, Paste notes or a transcript, Add a file or photo, Start a side thought; a file can also be dropped on the page. **Talk** (IDEA-019) stands beside the question's box, and at the foot of the page on a phone, where the browser records and the hub turns recordings into text: press, talk, press Done. While the browser asks for the microphone, the page says so and offers Not now; where it was refused before, the page says where to allow it. A strip under the header says "Writing down what you said…", with "Don't send it", and then the words go to Teumi as if they had been typed; the recording and its text stay with the idea like any other. A page that was closed meanwhile goes on with it for an hour. Record, under Add, only keeps the recording. What is on its way stands in a strip under the header, in every view of the idea, with why one did not go. Each button of Teumi's is one message in the conversation, sent when it is pressed and never before; Undo, or leaving the side thought, takes it back. Nothing is sent, and no cloud computer starts, because a page is opened. What is not saved is kept on the device and comes back. When someone else saved first, the gold frame says so over both wordings: Show mine, Show theirs, Keep writing. Under the page its Notes and recordings (talks, in the specs), each read word for word. Under them its Files (IDEA-010), with "Pull out what matters" while Teumi can read one: a sound with Play and a line to drag in, a photo small, Open for any; Delete puts one under "Recently deleted" there. Deleting the idea asks first and says it can be brought back for 30 days; deleting a wording, notes or a thought asks first and says it can't be undone. A wording Teumi wrote reads "Changed by Teumi, for you", and while it is the newest a line over the page says so, with "See what changed" and "Undo"; after that "Undone…" with "Undo that". Going back never goes over words somebody saved since: it says who did, and offers the older wording. **Earlier wordings** (IDEA-012): each one reads as a page, or by what changed in it: whole sentences, what went struck through on `diff-del`, what came on `diff-add`, the paragraphs between only counted. "Go back to this" saves its words as the newest version. Between page and notes, What stood out (thoughts, in the specs), each in the words it was said in, with "Ask about it", "Explore it", "Open the notes" and Delete. Between page and those, the Sketches: "Show me another" asks Teumi for one; each says its version and who built it, with Open and Earlier versions for whoever is signed in, and "Share with a link" for anybody else, off until somebody turns it on; then Copy link and "Turn off the link" (IDEA-043). A sketch opens in the browser, never in the app. **Build it** saves this version of the page and of the newest sketch as a numbered brief and starts a cloud task from it, on the page every task starts on. The first time that page asks "Which repo should the app's code go in?"; after that the app's code goes where it went before. "Back to the idea" takes it back, and what was typed for another task is in the box still. Under the sketches the Builds: each with "Open the app" once its task showed one (APP-003), "Open the task" and its pull requests; one that did not start says why there. Then the **Side thoughts** (detours, in the specs; IDEA-037): starting one asks what about and opens a page of its own, on the conversation, with those words sent. Open ones are rows, finished ones fold away under "Finished (2)". Its page begins with a card: "A side thought of Inbox" (a press goes there, and so does back), what it went off on, then "Bring back…", "This is the real idea", "It's its own thing" and "Leave it". **Bring back** shows the page part by part, each with a box, all picked at first; "Bring back 2 parts" puts them at the end of the other page with a link, and opens it. |
>>>>>>> claude/open-the-app
| **Ask Teumi** | The conversation about an idea: it leads, with the page beside it at the same width, where there is room (from 1200 px), else a line at the foot of the page that opens it on its own screen. The computer it is on, with its dot; the conversation as in a task; the question in its gold frame where it stands in the conversation ("Let Teumi update the page?", with what changes); then the box. Where Teumi answers is never asked first: the person's connected computer, or the one picked last on this device, else the cloud. The header's own words ("in the cloud", "on macbook") are the menu that changes it, with "Add a computer…". In the cloud nothing asks first, and the page says so. The only thing that can stand in the way is a missing sign-in, in the gold frame; the message waits above it and goes by itself once it is made. While it is on its way a line says what is happening. When Teumi ends on a question with a numbered list, its answers are buttons, one press each, with "Just decide" under them (IDEA-041), here and in a task; the box takes any other answer, and once there is one the list reads as it was. While nothing is asked and nothing runs, what could come next stands over the box as small buttons (IDEA-042). On a computer Return sends. A member who may not start cloud work sees what to run (`laelaps rc`). Until somewhere can answer, Ask is off. |
| **Your computer** | From the home's bottom line: awake or asleep, "What you sign in to here, every new task starts signed in to.", the three sign-ins with their state and action, the task copies, "New task with everything on it" (a full copy: files and installed tools too), Details (the copy's own page), and Your own computers with "Use your own computer too". |
| **Task copies** | One row per copy (the hub's workspaces, M7-012a): "Awake", "Asleep" or "Waiting for room", its name and repos; "New task" in the header (admins). |
| **A copy** | Its name and state, "Wake" when it is asleep (admins). A note from the start (its place in line, or that the task did not launch); Task (open it, each draft pull request); New task here (beside what is there); New task from this copy (its files, changes and tools, in a copy of its own); Repos; About; then what is rarely needed: each agent's own sign-in for this copy alone, and "Archive this copy" behind a destructive dialog. |
| **A copy's terminal** | A page per program (`login`, `setup-token`, `status`, …), line by line, not a terminal emulator: a muted line on what to do, the output in Geist Mono with each URL a link, then a bar with the latest links, a `❯` input with Send, and keys ↑ ↓ Return. "Connecting…", "Connected", "Finished", "Closed"; Close, "Open again". |
| **A computer of your own** | Title with its dot, its tasks in state order (layout `machine.row`), an About group; "Add a computer" opens the flow below. |
| **Add a computer** | Dialog (sheet on phones) over the page it was opened from, which is there again after it: the whole command to run on the computer, this hub's address in it, and behind "Laelaps is not on it yet" how to install it; code field (OtpInput, 8 characters, `ABCD-EFGH`), "Check code" primary; then the request's origin (code, time, country, IP) in a muted panel and Deny / Approve. A code named by the opened link is only shown for comparison, never filled in. |
| **Members** | Settings sub-page: rows with avatar letter, name, email in `muted` (when the hub sends one), role Select, an overflow menu with Remove (confirm dialog, destructive). No invites: nothing accepts them (GitHub sign-in, back since M2-003i, signs in only linked members and the owner). |
| **Settings** | Sections: Notifications (Switch), Appearance (How much to show: Focused / Full; System / Dark / Light), the side panel (Switch), Your UI (§11), Organization (Members), Account (Sign out; "Link GitHub" where GitHub sign-in is on). |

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
  - **Icons:** the 16 × 16 on the dark `background` (#16181d), centred: apple-touch-icon 180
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
- A task is a task, wherever it runs. Name a thing by what the person called it (the repo, the task's
  words), never by an id.
- Buttons say what happens: "Start", "Finish signing in", "Email me a link". An answer is a whole
  sentence: "Yes, this once".
- Errors say what happened, that nothing is lost, and what to do next: "Can't reach Laelaps right now.
  Your tasks keep running."
- Times: "now", "4m", "2h", "3d"; absolute dates only in tooltips.
- No exclamation marks, no "Oops", no brackets around labels.

## 9. Accessibility

[a11y.md](a11y.md) is the checklist. In short: AA contrast in both themes (body text ≥ 4.5:1,
including `muted`, `attention`, `working` and `danger` on `bg`, `panel` and `raised`; checked: the lowest is 4.9:1), a visible 2 px focus ring, labels on every control,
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
├── settings.json     appearance (system | dark | light), view (full | focused), theme name, density, font size, sounds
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
  Machines", "make what waits for you red", "put the age before the title").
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
  `appearance` until a new version of the profile arrives that names one. **Focused or Full** chosen in
  the app holds at once and goes into the hub's copy too (`settings.view`, nothing else in it changes),
  so the person's other devices follow; with a local folder it stays on that device.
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
| Settings | appearance, focused or full, font size, density, sounds, relative or absolute times | everywhere |
| Layout | sidebar sections and order, hiding a group, which fields a row shows, the phone home groups, a second pane | everywhere |
| Keys and commands | rebinding (an idea's actions too: `"command:edit-page": "w"`, ids in `ui/actionList.ts`), palette entries that run `sm` commands or send a fixed prompt | everywhere (commands that run `sm` only where `sm` runs) |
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
  layout that hides what waits for you entirely. The error names the token and the ratio.
- **Safe mode.** `laelaps ui --safe` (which sets `LAELAPS_UI_SAFE=1` for the app), or `?safe` on the
  web address, starts with the built-in theme, layout and keys, no profile (neither the
  hub's, its cached copy, nor the folder) and no mods, and shows a banner "Safe mode · Your UI
  profile is off" with "Reset my UI profile" and "Leave safe mode".
- **A bad file never blanks the app.** A file that fails its schema is skipped with a toast
  naming it; nsh's `setTheme()` already refuses an unreadable theme and keeps the current one.
- **Status meaning is fixed.** A theme can recolour `attention`, but cannot remove the "Waiting for you"
  state, its label or its announcement to screen readers.
- **No secrets in the profile.** The hub rejects a profile with values shaped like tokens or
  keys, and the schemas have no field for them.
