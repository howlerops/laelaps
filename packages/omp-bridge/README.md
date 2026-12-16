# @sprite-machine/omp-bridge

An [oh-my-pi](https://github.com/can1357/oh-my-pi) extension that lets `sm` follow an omp session
you run yourself (for example in a Herdr pane), so the hub, push notifications and phone
approvals work while you keep omp's own TUI. Protocol: `docs/specs/omp-bridge.md`.

```sh
sm rc &                                            # logs "omp bridge: SM_OMP_BRIDGE=<path>"
SM_OMP_BRIDGE=<state dir>/omp.sock omp -e packages/omp-bridge/index.ts
```

The session shows up on the hub as its own thread. Approvals can be answered from omp or the
phone, whichever is first, and a cancel from the phone stops the running turn. Prompts are typed in
omp. For debugging, `sm omp-bridge --listen <socket>` prints the TurnEvents instead.

Without `SM_OMP_BRIDGE` the extension does nothing, so it can stay in
`~/.omp/agent/extensions/`.

Tests: `bun test` here, and `e2e/run.sh` for real omp end to end with a scripted model (no
provider account needed).
