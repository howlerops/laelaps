# @sprite-machine/omp-bridge

An [oh-my-pi](https://github.com/can1357/oh-my-pi) extension that lets `sm` follow an omp session
you run yourself (for example in a Herdr pane), so the hub, push notifications and phone
approvals work while you keep omp's own TUI. Protocol: `docs/specs/omp-bridge.md`.

```sh
sm omp-bridge --listen /tmp/sm-omp.sock &        # today: prints the TurnEvents
SM_OMP_BRIDGE=/tmp/sm-omp.sock omp -e packages/omp-bridge/index.ts
```

Without `SM_OMP_BRIDGE` the extension does nothing, so it can stay in
`~/.omp/agent/extensions/`.

Tests: `bun test` here, and `e2e/run.sh` for real omp end to end with a scripted model (no
provider account needed).
