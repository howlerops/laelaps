# A task's work as steps

The rules both apps follow for the side panel and its full page: Laelaps (`ui/`, web, phone and its own
terminal) and Teumi's terminal (`app/src/term/`). Each app has its own code; both pass
[steps-examples.json](steps-examples.json). A change here changes both.

The point: after a change of 300 files a person can still say what happened, why, and with which tools.
**The panel grows with the steps, never with the files.**

## 1. Four levels

1. **Steps**: one row per piece of the work.
2. **A step, open**: why, then Looked, Changed, Ran, Used, Helpers. One row each, and only those it has.
3. **Files**: those to read, by folder; then one row each for Same change, Moved and Generated.
4. **One file**: its change with the repeated part hidden, why, and the steps that touched it.

Two tabs over levels 1 to 3: **Steps** and **Files 285**.

## 2. Cutting steps

Input: the log in order. A new message from the person starts a new turn (one the agent takes while it
works does not). The Steps tab shows the newest turn that has steps; earlier turns are one row each above it,
with the person's words, and open on a press. The Files tab is the whole task.

- **With a plan** a step is a point of the plan. A tool call belongs to the point that was in progress when
  the call began, else to the last finished one. Points match by their text.
- **Going back** to an earlier point adds to its step. The list does not grow.
- **Before the plan, or without one**, a step begins at the first tool call after the agent spoke.
- **A point the agent can't go on with** is told as pending and named "Build (blocked)". It is the step "Build" still, and
  stopped.
- **A point that left the plan** keeps its step if it had work, and goes if it had none.
- Order: what stood before the plan, then the plan's own order.

**Name.** The point's text. Without a plan, the first sentence of what the agent said, 60 characters at
most. Without words, what it did: "Changed 118 files", "Ran cargo test", "Looked around", and "Changing a file" while its
first change runs or waits for a yes; such a row has no count of its own.

**Why.** What the agent said between the call before and the step's first call; if nothing, its first words
in the step. Without a plan, what is left after the name's sentence, or all of it when the name was cut; then no words means the name said it all. Markdown's marks go, and 200 characters
stay. Never made up: a step with no words says "No reason given" when it is open, and nothing when closed.

**State.** `◐` working (one at a time), `✓` done, `✗` the run ended in an error at this step, `■` stopped
here, or blocked, no mark and muted: not begun. A step the agent ticked off is done even if a command in it failed; its
closed row then also says "1 failed" in red, when no later run of that command passed.

## 3. Inside a step

| Row | From | Says |
| --- | --- | --- |
| Looked | read, search, fetch | "4 searches, 17 files read" |
| Changed | every file its calls changed, a command's too | "37 to read, 57 folded" and +/− |
| Ran | commands | "cargo test 3 times: 2 failed, last passed" |
| Used | tools of any other kind | their names |

**A file counts once its call has ended well.** An agent tells the lines of a change before it writes them, also while it
waits for a yes. Until the call has ended, and after a no, the file is in no list, no count and no +/−.
| Helpers | helpers it started | "2 helpers, 1 working" |
| Thought | the agent's own thoughts, where it tells them | "3 times" |
| Now | the call that is going on | the command, and for how long |

The same command in a step is one row, however often it ran (spaces don't count). One or two commands are named;
more read "14 commands, 1 failed" and open to one row each, the failed ones first. An opened run shows the last 8 lines of
each try. "Now" is there only while something runs, last.

A helper's row opens to its own steps, by these same rules, one level in.

## 4. Counting

A file counts once in the total however many steps touched it; each step shows its own part. If a list was cut
anywhere on the way (Teumi's 20 files a step and 100 a turn), the row says "and more, not listed". **A
short count is never shown as the whole.** Files that git shows as changed and no step accounts for are a last
row, "12 files changed outside the steps".

## 5. Kinds of file

**Deleted** is a file that a command, or a call that deletes or moves, left with nothing. An edit that takes a passage out also
leaves nothing in its place, and is not one.

**Moved files first.** Agents tell of a move as a file that went and a new one that came, so those are paired before
anything is counted or sorted. A pair shares at least half of the longer one's text: lines without the
spaces around them, empty ones left out, each as long as its characters. The likest pair goes first; of equals the one
with the same file name, then the one with more folders in common counted from the file up. Each file is in one
pair at most. One with fewer than 5 such lines is paired only with a file of the same name and exactly the same text. A pair is
one file, at its new place, with "moved from …" and the change between the two texts, so what a real rewrite took out still
shows as removed lines, and a file that went with nothing like it left stays deleted.

Then the first kind that fits. Compared as text: no model, no tokens.

1. **To read** if it was deleted.
2. **Generated** by its name: lock files, `.snap`, `.min.js`, `dist/`, `vendor/`, `generated/`.
3. **Moved**: a new path and not a line changed.
4. **Same change**: all it got is what many files got.
5. **To read**: the rest.

**Same change.** For each hunk with as many new lines as old ones, compare line by line and word by word (a word is a run of
letters, a run of digits, a run of spaces, or one other sign). Each run of words that became other words is a
swap; both sides need a letter or a digit. A swap in at least 8 files and at least 15% of them is shared. A
file is "same change" when, with the shared swaps made in its old lines (the longest first), old and new hold the same
lines, whatever their order. Spaces, commas and line-ending backslashes don't count, so a formatter's
line breaks don't matter. Sorted over the files of the step in a step, over all of them in Files.

**Long files.** Lines are compared with each other, however long the file: past 250,000 pairs of lines, first cut both texts at the
lines that stand exactly once in each (in the longest order that both share), then compare between the cuts. One block from the first change to the
last would count the unchanged lines between as part of the change.

**Look here first.** Files to read that were deleted, or are CI, a package manifest, a container file, a
migration or an install script, stand in a group of their own above the folders. One that only got the
shared change stays folded, and the Same change row says so: "15 are CI or package files".

**Folders**: the first two parts of the path, in order of their names. In a folder the biggest change is first.

## 6. While it works

- The step going on is open; it closes by itself when it is done, unless the person opened or closed it.
- What the person opened stays open. Rows never change places, and a new one comes only below.
- Counts change in place, at most four times a second.
- Only the rows on screen are drawn.
- Afterwards every step is closed, except one that failed.

## 7. Everything opens, by hand and by key

- **Every row that shows `›` opens on one click or tap, anywhere on the row.** So do the tabs, the line above the
  message box, the steps named on a file, and Back. Nothing needs a double click, a right click or hover.
- **The same places are reached by keys alone**, for terminals that send no mouse events (the mouse switched
  off, some multiplexers, a screen reader): ↑ ↓ move, Enter or → opens, ← closes, Tab changes between Steps and
  Files, / finds a file, Esc goes back one level. The keys stand in the foot of the page.
- A row under the keys' cursor and one under the pointer are the same row to every action. After a click the cursor is
  there too.
- A drag that began on a row selects text and presses nothing.
- **Changed** opens the Files tab on that step's files, with a row on top that names the step and shows all again.
- Files are named from the folder the task works in, never from the top of the disk.
- A step's name is never cut: it takes a second line. Paths are cut at their start, so the file's name stays.
- On a phone rows are 44 px. A step is a heading to a screen reader, with its state in words.

**Laelaps' terminal** gets presses, the wheel and keys from nsh for every pressable view, so a row must be one
(`BaseButton`), not a text with a handler. **Teumi's terminal** has the mouse on by default (`mouse = false` in
`app.toml` turns it off) and takes a click where a row has a `hit`: each row here needs one. New there: the wheel over the
panel scrolls the panel, and Ctrl+T opens the page with the cursor on the step that is open, also in a wide
window, since the panel itself never takes the keys from the message box.

## 8. Where it shows

| | Panel beside the conversation | Else |
| --- | --- | --- |
| Laelaps web | from 1200 px, 340 px wide | the line, which opens the page |
| Laelaps terminal | from 150 columns | from 113: the page takes the conversation's place; below: a page of its own |
| Phone | never | the line, which opens the page |
| Teumi | from 110 columns, 36 to 50 wide | the line; Ctrl+T or a click opens the full screen |

**The line** stands right above the message box while there are steps: "◐ Move paths and env vars · Step 3 of 5, 273 files".
After the run: "✓ 5 steps, 285 files, 64 to read". It replaces the list of changed files after the answer in both apps.

A file opens in place of the conversation, with the panel beside it when there is one. The message box stays.

## 9. Words

Steps · Files 285 · To read, 64 · Look here first · Same change, 183 · Moved, 35 · Generated, 3 · Only what
differs / Everything · 47 lines with only the rename are hidden (else "with only the shared change") · Changed in steps 1, 2 and 3 · Why, in step
3 · No reason given · Find a file · 9 earlier steps (once there are more than 12, the oldest fold) · Outside the steps.

Gold stays for the person and what waits for them. Teumi keeps its gold turning mark.

## 10. The case it was measured on

Teumi's own rename, `6af905f..74c2afd`: 285 files, +6,049 −4,520. Whole: 64 to read (6 of them to look at first), 183 same change, 35 moved, 3
generated. The five commits, files then to read: 250/16, 118/9, 94/37, 12/10, 26/8.
`crates/teumi-core/src/auth.rs`: 31 of 78 added lines are more than the rename. Sorting took under 50 ms in TypeScript.
