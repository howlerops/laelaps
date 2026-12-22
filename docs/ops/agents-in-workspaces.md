# oh-my-pi, Codex and Teumi in a cloud workspace (M4-009a)

Besides Claude Code (docs/ops/harness-login.md), a cloud workspace runs three more agents as
first-class harnesses, each signed in once, in that workspace's own terminal, with the
owner's own ChatGPT account:

| Agent | In the image | Task harness (ACP) | Sign-in (terminal program) | Status | Where the sign-in lives |
| --- | --- | --- | --- | --- | --- |
| Codex | official CLI `@openai/codex` 0.179.0 (npm, lockfile integrity) at `/usr/local/bin/codex`; `codex-acp` (`@zed-industries/codex-acp` 0.16.0) for tasks | `codex` = `codex-acp` with `CODEX_HOME=/home/harness/.codex` | `codex-login` = `codex login --device-auth` | `codex-status` = `codex login status` | `/home/harness/.codex/auth.json` |
| oh-my-pi | `@oh-my-pi/pi-coding-agent` 19.6.1 (already there) | `omp` = `omp acp` | `omp-login` = `omp login openai-codex-device` | (none: omp's `login` prints the account it saved) | `/home/harness/.omp/agent/agent.db` (provider `openai-codex`) |
| Teumi | release v0.1.8, the `teumi` binary only (sha256 of the tarball pinned) at `/usr/local/bin/teumi` | `teumi` = `teumi acp` with `TEUMI_DEFAULT_PROVIDER=chatgpt` | `teumi-login` = `teumi auth login --provider chatgpt` | `teumi-status` = `teumi auth status` | `/home/harness/.teumi/auth/openai.json`, `/home/harness/.config/teumi` |

Every program runs as the `harness` user in a pseudo-terminal in `/workspace`, with
`HOME=/home/harness` and `CODEX_HOME=/home/harness/.codex`, through the same fixed allowlist as
Claude Code's programs: the hub's `AGENT_PROGRAMS` (crates/hub/src/workspaces/terminal.rs) and
the Workspace DO's `AGENT_PROGRAMS` (workers/workspace/src/terminal.ts). Only the workspace's owner
may open the terminal (`403` for anyone else), and the audit log records only the program.

## How a sign-in goes

1. Make the workspace with OpenAI's hosts: `"egress": ["@openai"]` (in the app: New workspace,
   Agent: Codex, oh-my-pi or Teumi). `@openai` stands for `api.openai.com`, `auth.openai.com` and
   `chatgpt.com`. One preset serves all three agents because their hosts are the same:
   - `auth.openai.com`: the device-code sign-in (`/api/accounts/deviceauth/usercode`,
     `/api/accounts/deviceauth/token`, `/codex/device`, `/deviceauth/callback`) and the token
     exchange and refresh (`/oauth/token`). Read in codex-rs at `rust-v0.179.0`
     (login/src/device_code_auth.rs, login/src/auth/manager.rs), omp's pi-ai 19.6.1
     (src/registry/oauth/openai-codex.ts and the `openai-codex-device` rule in pi-catalog) and
     Teumi 0.1.8 (crates/teumi-core/src/auth.rs, module `chatgpt`).
   - `chatgpt.com`: the backend a ChatGPT sign-in works against
     (`https://chatgpt.com/backend-api/codex`, codex-rs model-provider-info; omp pi-catalog
     wire/codex.ts `CODEX_BASE_URL`; Teumi `BACKEND_URL`).
   - `api.openai.com`: the API an OpenAI API key works against (codex-rs, Teumi
     openai_responses.rs/openai_compat.rs). It stays bindable for a model key.
   The browser half of the sign-in (OpenAI's login pages) runs on the phone, not in the sandbox.
   No credential binding may name `auth.openai.com` or `chatgpt.com` (`400`), so the agents' own
   sign-in passes the outbound handler unchanged, like Claude Code's.
2. On the workspace's page (Codex, oh-my-pi and Teumi), press Sign in to Codex, oh-my-pi or
   Teumi. The agent prints a link and a one-time code. Open the link, sign in with the ChatGPT
   account, and enter the code there. The agent polls OpenAI from inside the sandbox and saves
   its own tokens in its own directory; nothing is typed back into the terminal.
   OpenAI notes that a ChatGPT workspace admin may have to allow device-code sign-in first
   (openai/codex issue 9253).
3. Start tasks there: on the same page, New task here, pick the agent, write the prompt
   (`POST /v1/threads` on the workspace's sandbox machine, `/workspace`, `same_dir`). The runner
   starts the agent's ACP mode as `harness` (crates/runner/src/harness/mod.rs): `codex-acp` reads
   `CODEX_HOME`; omp and Teumi read their state under `HOME`; Teumi is pointed at its `chatgpt`
   provider, since its default (`anthropic`) would want a Claude login.

omp's plain `openai-codex` sign-in waits for a browser redirect to `localhost:1455`, which a
phone cannot reach, so the terminal runs omp's headless alias `openai-codex-device`, which
stores the same credential under `openai-codex`.

## What never happens

- **No Claude plan through another agent.** The Claude plan sign-in runs only through the
  unmodified Claude Code (harness-login.md). No terminal program signs in to Anthropic with
  omp's `anthropic` or Teumi's default provider: `teumi-login` always passes
  `--provider chatgpt`, and there is no `omp login anthropic` program. The terminal gives the
  other agents' programs an environment with no `CLAUDE_CONFIG_DIR`, no `CLAUDE_CODE_OAUTH_TOKEN`
  and nothing naming `/home/harness/.claude` (workers/workspace `agentEnv`, tested). The runner
  removes `CLAUDE_CODE_OAUTH_TOKEN` from every harness but `claude-code` and points their
  `CLAUDE_CONFIG_DIR` away from the sign-in (tested in crates/runner/tests/discovery.rs).
- **Teumi's "reuse a sign-in" offer is never used.** Teumi can offer, in its own app's setup
  screen, to import a sign-in it finds in `~/.codex/auth.json` or `~/.claude/.credentials.json`
  (teumi-core auth.rs `discovery`). Laelaps never runs Teumi's app (`teumi-app-tui` is not in
  the image) or its server, and the terminal runs only the fixed programs above. Inside a
  sandbox every process can read every file (harness-login.md, "Who can use a login"), so this
  is a rule about what Laelaps runs, not a wall.
- **No copy between workspaces.** `login_from` still copies only Claude Code's setup token
  (`/home/harness/.claude/laelaps/oauth-token`); the export and import scripts name no other
  path, and an asleep source hands over only its Claude config dir's backup (tested in
  workers/workspace/test/login.test.ts).

## What survives what

| Event | Codex, omp and Teumi sign-ins |
| --- | --- |
| Sleep and wake | Kept: `/home/harness/.codex`, `/home/harness/.omp`, `/home/harness/.teumi` and `/home/harness/.config/teumi` are in the sleep backup (`SLEEP_DIRS`), restored into this same workspace. Before each sleep, a dir an older image lacks is made as `harness`, 0700 (`SLEEP_PREPARE_SCRIPT`). Four more backups per sleep and restores per wake. |
| Turn checkpoints and their restore | Not in them: checkpoints back up `/workspace` only. |
| Exports, previews, `login_from` copies | Never. |
| Stop, then start | Gone (a stop after a wake deletes the sleep backups). Sign in again. |
| A new workspace | Never carried. Sign in again in it. |

## Not built: copying an OpenAI sign-in to new workspaces

Claude Code's copies work because `claude setup-token` makes a long-lived token that is never
refreshed. A ChatGPT sign-in has no such token: OpenAI's guidance for Codex is one session per
machine, and its refresh tokens rotate on use, so two workspaces holding copies of one sign-in
would sign each other out at the first refresh. So
each workspace signs in once by itself. A design for copies (an API key per workspace, or one
signed-in workspace that runs all ChatGPT tasks) is pending Jacob's decision.

## Owner only, and what is still open

- The terminal (and so every sign-in) is the workspace owner's only, as for Claude Code.
- **Open decision:** the hub cannot tell whether a workspace holds a ChatGPT sign-in. A thread on
  a cloud workspace's machine with `agent` `codex`, `omp` or `teumi` is not owner-only today
  (`login::guard_thread` restricts only `claude-code`, and any thread on a copy): another admin
  of the org could start one there and it would run on the owner's ChatGPT sign-in. With one
  person using Laelaps that cannot happen; before a second member, either make those threads
  owner-only on cloud workspace machines (it changes the existing rule that keyed omp threads
  are open to admins) or record which workspaces hold a sign-in.
- A launched task (`POST /v1/workspaces` with `task`) still needs a model key unless it runs
  Claude Code on `login_from`: a new workspace has no ChatGPT sign-in yet. Sign in first, then use
  New task here.
- OpenAI's terms for running Codex on a ChatGPT plan in a hosted sandbox were not confirmed
  (harness-login.md, "OpenAI Codex CLI"); this is one person's own use of their own account.

## Live checks still to do

- The image build in CI: `npm ci` installs `@openai/codex-linux-x64`, `codex --version`,
  `teumi --version`, `omp --version` as `harness`, the state dirs' owner and mode.
- A real sign-in per agent from the phone, `codex-status`/`teumi-status` after a sleep and wake.
- A task per agent on its sign-in: whether `codex-acp` 0.16.0 reads an `auth.json` written by
  Codex 0.179.0, which model omp picks with only `openai-codex` signed in, and `teumi acp`
  against a real ACP client (its ACP mode is from its source, not yet run).
- Whether Codex keeps its sign-in in the file (`cli_auth_credentials_store`) when no keyring is
  there, as expected in a container.
