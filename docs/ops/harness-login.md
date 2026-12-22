# Sign in to Claude Code inside a cloud workspace (M4-008b)

A cloud workspace can use your own Claude subscription the way a Fly.io Sprite does: the
unmodified Claude Code binary is in the workspace image, you sign in to it with your own Claude
account in the workspace's terminal, and you run it there. No model API key is needed for that.
The optional model key (M4-004: a Secrets Store secret or org credential, injected at the edge)
stays for the tasks Laelaps drives itself.

## What the terms allow (checked 2026-12-22)

From Anthropic's [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance)
page for Claude Code:

- "Unless we've mutually agreed otherwise, preinstalling or running Claude Code in your products
  or services (e.g. in hosted sandboxes or other agent infrastructure) requires agreeing to our
  Commercial Terms of Service and complying with the conditions below:"
- "**The Claude Code binary must not be modified.** Claude Code must be installed and run as
  published by Anthropic, and customers may not remove, disable, or restrict any authentication
  method built into it (including methods that permit signing in with a Claude account or the
  user's own API key)."
- "**Customers may not pay for, resell, or intermediate Claude usage on their end users'
  behalf.** Each end user must authenticate with their own Anthropic API key, Claude
  subscription plan credentials, or 3P inference provider credential [...]"
- "**Developers** building products or services that interact with Claude's capabilities,
  including those using the Agent SDK, should use API key authentication through Claude Console
  or a supported cloud provider. Anthropic does not permit third-party developers to offer
  Claude.ai login into their own applications, or to route requests through Free, Pro, Max, or
  Ultra plan credentials on behalf of their users. Moreover, developers may not collect, store,
  or intermediate Claude.ai credentials or session tokens — sign-in to a Claude account must
  complete through Anthropic's own flow."
- "Nor does it prevent an end user from signing in to the unmodified Claude Code binary with
  their own Claude subscription, including where a platform hosts Claude Code as described under
  *Can customers offer Claude Code in their products?* above."
- "Advertised usage limits for Pro, Max, and Ultra plans assume ordinary, individual usage of
  Claude Code and the Agent SDK."

So Laelaps:

1. ships the binary as Anthropic publishes it (pinned, signature-checked, never patched);
2. lets you sign in through Claude Code's own flow, in a terminal, on Anthropic's own pages;
3. never collects, stores, logs, forwards or injects the token: Claude Code keeps it in its own
   config directory inside your workspace;
4. never drives a harness with your subscription. omp and the ACP adapter (built on the Agent
   SDK) are what Laelaps runs for you, so they use the workspace's model key, as the Agent SDK
   line above asks. A task launched with a workspace (M4-007b) therefore needs a model key, and
   the runner points every harness it starts at its own Claude config directory, away from your
   sign-in (`DRIVEN_CLAUDE_CONFIG_DIR`, crates/runner/src/harness/mod.rs).

Running Laelaps-driven tasks on a subscription login would be "routing requests through plan
credentials". If you want that, ask Anthropic first; the page says "For questions about
permitted authentication methods for your use case, please contact sales".

The Claude Code name: Laelaps may say "Claude Code is preinstalled", in plain text, and may not
use the name or logo as part of its own (same page).

## How the sign-in works

1. Make the workspace with Claude Code's hosts allowed: `"egress": ["@claude-code"]` (adds
   `api.anthropic.com`, `claude.ai`, `platform.claude.com`, the hosts the
   [network requirements](https://code.claude.com/docs/en/network-config) list for the API, the
   claude.ai sign-in and the OAuth token exchange and refresh). The browser half of the sign-in
   (claude.com, hCaptcha, Cloudflare's checks) runs on your phone or computer, not in the sandbox.
   Do not bind a credential to those hosts; the hub refuses bindings on `claude.ai`, `claude.com`,
   `platform.claude.com`, `console.anthropic.com` and `sso.claude.com`.
2. Open the workspace terminal (owner only): a browser mints a ticket with
   `POST /v1/workspaces/{id}/terminal-ticket`, then opens
   `wss://<hub>/v1/workspaces/{id}/terminal?program=login&ticket=<ticket>`; a client that can set
   headers sends `Authorization: Bearer <session token>` instead (client-api.md §5.18).
3. The Workspace DO runs `claude auth login` as the `harness` user, in a pseudo-terminal, with
   `CLAUDE_CONFIG_DIR=/home/harness/.claude`. Claude Code prints its sign-in URL; open it, sign in
   on Anthropic's pages, and if the browser shows a code, paste it into the terminal ("Paste code
   here if prompted", [Authentication](https://code.claude.com/docs/en/authentication)).
4. Claude Code exchanges the code for its token with Anthropic from inside the sandbox and writes
   `~/.claude/.credentials.json` (mode 0600; "On Linux, credentials are stored in
   `~/.claude/.credentials.json` with file mode `0600`", and with `CLAUDE_CONFIG_DIR` set "Claude
   Code keeps the `.credentials.json` file under that directory instead").
5. Run it: `program=claude` (a session in `/workspace`), `program=continue` (the last session),
   `program=status` (`claude auth status --text`: whether and until when you are signed in),
   `program=logout`.

What passes through Laelaps on the way:

- **The terminal's bytes.** The hub and the A2A Worker hand the WebSocket to the Workspace DO,
  which pumps bytes between it and the process (`workers/workspace/src/terminal.ts`). They carry
  the sign-in URL out and the code you paste in. The code is one-time and only works with the
  verifier Claude Code holds, so it is not the token. Nothing parses, logs or keeps the bytes; the
  audit log records only that the owner opened the terminal and which program.
- **Claude Code's HTTPS.** The sandbox has no direct internet: every HTTPS request goes through
  the Workspace Worker's outbound handler, which terminates TLS with the runtime's per-sandbox CA
  to enforce the allowlist (M4-004). On hosts with no credential rule the handler forwards the
  request with Claude Code's own headers, unchanged and unlogged (outbound.ts; tests in
  `workers/workspace/test/outbound.test.ts`, "Claude Code's own sign-in"). So Claude Code's
  bearer token is in that handler's memory for the length of each request, as it would be in any
  TLS-inspecting egress proxy (Anthropic's docs: "Enterprise TLS-inspection proxies work without
  additional configuration when their root certificate is installed in the OS trust store").
  It is never stored, logged or sent anywhere but Anthropic. If that is not acceptable to you,
  the only way around it is a workspace with open internet, which the current design does not
  offer.

## Where the token lives, and what survives what

| Event | The sign-in |
| --- | --- |
| Sleep and wake (idle sleep, M0-011) | Kept. `/home/harness/.claude` is in the sleep backup (`SLEEP_DIRS`, workers/workspace/src/types.ts), restored into this same workspace on wake, like a Sprite's disk. The backup is the workspace's own archive in the R2 bucket of your Cloudflare account; the hub never reads it. |
| Turn checkpoints and their restore (M1A-012) | Not in them. Checkpoints back up `/workspace` only. |
| Stop, then start | Gone. A stop after a wake deletes the sleep backups; the next start is a fresh disk. Sign in again. |
| A new workspace, a fork | Never carried. Each new workspace needs its own sign-in, once. Copying a sign-in from one workspace to another would mean Laelaps storing it, which the terms forbid. If forks (a sandbox snapshot restored into a new sandbox, plan §4.3) are built, they must delete `/home/harness/.claude` in the copy. |
| Its own expiry | Claude Code refreshes it while it can; `program=status` shows the end date. When it ends, run `program=login` again. |

Inside the sandbox every process can read every file: in a deployed container "every process has
the same Linux capabilities as `root`, regardless of user"
([Containers, exec()](https://developers.cloudflare.com/containers/api/durable-object-container/)).
So an agent running in the same workspace (omp, a build script) could read the credentials
file, as on any machine you share with your own tools. The runner never reads it. Do not run
untrusted code in a workspace you are signed in to, and never share a signed-in workspace: a
sign-in is one person's account (and the terminal is the owner's only).

## Starting work from the phone: options

A new workspace needs its own sign-in, once. Three ways to live with that:

| | How | Trade-offs |
| --- | --- | --- |
| **(a) One long-lived personal workspace** | One workspace with your repos and `@claude-code`, signed in once, reused for task after task, like a Sprite. Its sign-in survives sleep and wake; a stop or a new image needs a new one. | One sign-in a few times a year. Work for different repos shares one disk (clone more repos into it). It must not be stopped (stop loses the sleep backup) or archived. |
| (b) Sign in per new workspace | Every new workspace: open its terminal, `login`, paste the code. | About a minute per workspace from the phone. Clean disks per task. |
| (c) The optional model key | Bind a model key (M4-004, docs/ops/workspace-credentials.md) and launch tasks with the workspace (M4-007b). | Fully unattended: omp runs, one PR per changed repo. Billed per token to the key, not to your subscription. |

**Recommendation: (a)** for your own day-to-day work, with (c) kept for unattended, many-at-once
tasks. A Laelaps-launched task (M4-007b's PR flow) does not run on the sign-in, by design: in a
signed-in workspace you start Claude Code in the terminal (`program=claude`), give it the task,
and ask it to commit and push; git's push reaches GitHub through the outbound handler with the
workspace's GitHub App token, as for any process.

## OpenAI Codex CLI (not built)

From the openai/codex repository: `codex login` has a `--device-auth` flag (codex-rs/cli
`LoginCommand`, `use_device_code`), the device-code sign-in for a machine without a browser; an
OpenAI maintainer thread (openai/codex issue 9253) shows ChatGPT workspace admins may have to
turn device-code sign-in on first. OpenAI's own Codex sign-in page now redirects off the domains
this check could read, so its terms for a hosted machine were not confirmed. Codex sign-in in a
workspace is not offered until they are.

## Live checks still to do

- The image build in CI: Claude Code's release path (`downloads.claude.ai/claude-code-releases/
  <version>/linux-x64/claude`), the manifest signature and sha256, and `claude --version`.
- A real sign-in on a deployed workspace: the WebSocket through the hub's forward and the A2A
  Worker to the Workspace DO, `claude auth login` in the PTY as `harness`, the code pasted from a
  phone, `program=status` after a sleep and wake.
- The app screen (a terminal view that mints a ticket and opens the socket) is not built yet
  (M7-012).
