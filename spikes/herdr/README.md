# Herdr spike (ledger M7-005)

Goal: `sm` sessions show up in the Herdr app like any other agent, with their state.

What is here:

- `crates/runner/src/herdr.rs` writes OSC 7501 (Herdr's Program Status Protocol) reports:
  `ESC ] 7501 ; state=…:kind=…:progress=…:app=sm:title=<b64>:msg=<b64> ESC \`. The encoding
  follows herdr-core's `Status::encode`. `state_for_event` maps TurnEvents to states: RunStarted
  is working, RunFinished done, RunError error, Interrupt blocked (permission, question or auth).
- `templates/sm-omp.md`, an `hc` template that starts `sm --rc` in a Herdr terminal. Copy it to
  `~/.config/herdr-core/templates/`, then `hc run --bg --name fix sm-omp "Fix the failing test"`.

`sm`'s terminal session writes the reports itself when it runs in a Herdr terminal (hc sets
`HC_TERMINAL_ID` there; `SM_HERDR_STATUS=1` forces them on elsewhere, `0` turns them off). The
session's title in Herdr is `sm · <folder>`. It reports idle at start, then working, blocked
(permission, question or auth, with what waits as the message), done or error as the thread's
events arrive (`runner::herdr::Tracker`, hooked into the TUI loop with `run_reporting`).
`cargo test -p runner --test herdr` and the `tui` test `the_loop_hands_each_thread_event_to_the_herdr_tracker`
cover it.

Not done yet:

- Checking against a real `hc`. It could not be built in the cloud workspace: Ghostty's Zig build
  downloads dependencies from codeberg.org, which that network blocks. On a Mac or Linux box,
  install `hc` from herdr.dev and run the template above; `hc get fix` should show `app: sm` and
  the state changing as the agent works.
- `sm rc` server mode has no terminal of its own, so it writes no reports; an omp session in a
  Herdr pane is reported by Herdr's own omp integration.
