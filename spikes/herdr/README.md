# Herdr spike (ledger M7-005)

Goal: `sm` sessions show up in the Herdr app like any other agent, with their state.

What is here:

- `crates/runner/src/herdr.rs` writes OSC 7501 (Herdr's Program Status Protocol) reports:
  `ESC ] 7501 ; state=…:kind=…:progress=…:app=sm:title=<b64>:msg=<b64> ESC \`. The encoding
  follows herdr-core's `Status::encode`. `state_for_event` maps TurnEvents to states: RunStarted
  is working, RunFinished done, RunError error, Interrupt blocked (permission, question or auth).
- `templates/sm-omp.md`, an `hc` template that starts `sm --rc` in a Herdr terminal. Copy it to
  `~/.config/herdr-core/templates/`, then `hc run --bg --name fix sm-omp "Fix the failing test"`.

Not done yet:

- Writing the reports from `sm`'s TUI (the next step wires `state_for_event` into the session
  loop and prints the report to the terminal).
- Checking against a real `hc`. It could not be built in the cloud workspace: Ghostty's Zig build
  downloads dependencies from codeberg.org, which that network blocks. On a Mac or Linux box,
  install `hc` from herdr.dev and run the template above; `hc get fix` should show `app: sm` and
  the state.
