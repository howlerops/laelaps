# nsh.dev spike (ledger M7-004)

Question: can nsh.dev (Native Shell) hold a live hub subscription and redraw from it, in the
terminal and headless, so it can carry the screens sprite-machine keeps (plan rev 7, D3)?

Answer: yes, as of nsh 0.9.0 (built from github.com/longbridge/nsh at 1c8a093).

- `thread/` is a small nsh app. It opens the thread subscription
  (`/threads/<id>/subscribe?after=0`, turn-event.md §6) with the global `WebSocket`, applies
  `hello`, `snapshot`, `event` and `live` with a small reducer (`thread.ts`), and shows the run
  state and the messages. `nsh.json` grants `127.0.0.1` and the two environment names it reads.
- `mock-hub.ts` (Bun) replays three stored events, sends `live`, then streams two more.
- `run.sh` starts the mock hub and runs `thread/App.test.tsx` headless with `nsh test`. The test
  passes: it catches up, goes live, and shows the reply that streams in after `live`.
- `nsh run --target tui App.tsx` against the mock hub drew the same screen in a terminal:
  "Connection: live", "Run: finished", "You: Add a health route", "Agent: Adding the route now. Done."

Notes for the real app (M7-009):

- `nsh test` refuses connections unless a test opens the app with `{ network: "live" }`.
- `process.env` shows only names listed in `nsh.json` `capabilities.process.env`.
- `Each` is a global, not an export of `nsh`.
- The web target was not tried: it needs nsh's web runtime, which a release install provides.

Run it: install nsh (nsh.dev) and Bun, then `spikes/nsh/run.sh`.
