# Claude Code in a cloud workspace on your own Claude plan (M4-008b, M4-008c, M4-008d)

A cloud workspace uses your own Claude subscription the way a Fly.io Sprite does. The unmodified
Claude Code binary is in the workspace image. You sign in to it with your own Claude account in
the workspace's terminal (M4-008b). Then (M4-008c, Jacob's decision of 2026-12-22, "Build it that
way"):

- **New workspaces start signed in.** `POST /v1/workspaces` with `login_from: "<your signed-in
  workspace>"` copies your Claude token into the new workspace, as a Sprite spawned from a
  signed-in Sprite keeps its login. The hub, the A2A Worker, D1 and the logs never read, store,
  forward or inject it: the Workspace Worker moves one file between the two sandboxes through its
  own R2 bucket.
- **Tasks run on it.** A task Laelaps launches in such a workspace (M4-007b, then the PR flow
  M6-001) runs Teumi by default since M4-009f (on the copied token through `sm claude-plan`,
  docs/ops/agents-in-workspaces.md), or the unmodified `claude` binary headless when it names
  `claude-code`, on your plan. No model key is needed. A model key binding (M4-004) stays as the
  fallback, for omp and the other harnesses.
- **Your setup comes along** (M4-008d, "Copy my setup" below): the copy also gets the source's
  settings files (Claude Code's settings, CLAUDE.md, agents, commands, skills and output styles;
  git's config; Codex's, oh-my-pi's and Teumi's settings), never a credential.

This holds only while Laelaps is one person's: Jacob's, with his own Claude account, never
shared. See "The one-person limit" below.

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

Read again on 2026-12-22 for M4-008c, the same page also says:

- "This does not restrict how customers provision and manage their own API keys [...] Nor does it
  prevent an end user from signing in to the unmodified Claude Code binary with their own Claude
  subscription, including where a platform hosts Claude Code as described under *Can customers
  offer Claude Code in their products?* above."
- "**OAuth authentication** is intended exclusively for purchasers of Claude Free, Pro, Max,
  Ultra, Team, and Enterprise subscription plans and is designed to support ordinary use of
  Claude Code and other native Anthropic applications."

And Anthropic's own documentation for scripted use of a subscription:

- [Authentication](https://code.claude.com/docs/en/authentication), "Generate a long-lived
  token": "For CI pipelines, scripts, or other environments where interactive browser login isn't
  available, generate a one-year OAuth token with `claude setup-token`". "The command opens the
  same browser authorization flow as `/login`, and the token prints to the terminal after you
  approve access in the browser. It does not save the token anywhere; copy it and set it as the
  `CLAUDE_CODE_OAUTH_TOKEN` environment variable wherever you want to authenticate". "This token
  authenticates with your Claude subscription and requires a Pro, Max, Ultra, Team, or Enterprise
  plan."
- Same page, "Authentication precedence": "5. `CLAUDE_CODE_OAUTH_TOKEN` environment variable. A
  long-lived OAuth token generated by `claude setup-token`. Use this for CI pipelines and scripts
  where browser login isn't available." It ranks above "7. Subscription OAuth credentials from
  `/login`" and below `ANTHROPIC_API_KEY` (3).
- [GitHub Actions](https://code.claude.com/docs/en/github-actions): "`CLAUDE_CODE_OAUTH_TOKEN`:
  an OAuth token that authenticates with your Claude subscription, available on Pro, Max, Ultra,
  Team, and Enterprise plans. Generate one by running `claude setup-token` locally." "If you
  authenticate with an OAuth token, runs use your Claude subscription instead of API billing."
  And: "For a secret shared across repositories, authenticate with an API key from the Claude
  Console rather than an OAuth token, since an OAuth token is tied to the subscription of the
  person who ran `claude setup-token`."
- Anthropic's own action, [anthropics/claude-code-action](https://github.com/anthropics/claude-code-action/blob/main/action.yml),
  takes it as an input: `claude_code_oauth_token: description: "Claude Code OAuth token
  (alternative to anthropic_api_key)"`, mapped to `CLAUDE_CODE_OAUTH_TOKEN` in the step's env;
  its [setup guide](https://github.com/anthropics/claude-code-action/blob/main/docs/setup.md):
  "OAuth Token: Name: `CLAUDE_CODE_OAUTH_TOKEN`, Value: Your Claude Code OAuth token (Pro and Max
  users can generate this by running `claude setup-token` locally)". So Anthropic's own
  automation runs the unmodified Claude Code, unattended, on one person's subscription token.

**Our reading** (2026-12-22, a judgment, not Anthropic's statement): Laelaps, used only by Jacob
with his own Claude account, is that person's own automation of the unmodified Claude Code, as
his own GitHub workflow with `claude_code_oauth_token` would be. It is not a developer offering
Claude.ai login to *their users*, and it does not route *users'* requests through plan
credentials: the only user is the account's owner. So Laelaps:

1. ships the binary as Anthropic publishes it (pinned, signature-checked, never patched) and
   starts it with its documented flags only;
2. leaves every sign-in to Claude Code's own flow (`claude auth login`, `claude setup-token`), in
   a terminal, on Anthropic's own pages;
3. never collects, stores, logs, forwards or injects the token: Claude Code keeps its sign-in in
   its own config dir, and the setup token is a file on the workspace's own disk, which the
   runner reads only to start `claude` with it;
4. runs Claude Code (never the Agent SDK) for the tasks it launches, and only on the login of
   the workspace's owner, who is the only person who may start those tasks (the hub enforces it);
5. keeps the ACP adapter (built on the Agent SDK) on a model key, pointed away from the sign-in
   (`DRIVEN_CLAUDE_CONFIG_DIR`). oh-my-pi and Teumi may run on the same setup token, through
   `sm claude-plan`, which reads the token file and does not print it.

"Advertised usage limits for Pro, Max, and Ultra plans assume ordinary, individual usage of
Claude Code and the Agent SDK" (same page): many tasks at once count against Jacob's own plan
limits like any other use of his.

### The one-person limit

The reading above stops holding the moment a second person uses Laelaps. With other members,
each must sign in with their own Claude account in their own workspace and never use or share
another's: the hub already refuses another member a copy, a start, a thread or the terminal of
a workspace that holds someone's login (below), but sharing a login outside those checks (one
member's workspace driven for another) would be routing one person's plan for others, which the
terms forbid. If Laelaps is ever offered to anyone else, tasks must go back to API keys, or the
question goes to Anthropic first ("For questions about permitted authentication methods for your
use case, please contact sales").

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
   `program=logout`. For tasks and copies, also `program=setup-token` (M4-008c, below) and, to
   delete that token's file, `program=forget-token`.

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

## The token copies carry: `claude setup-token` (risk A)

Two workspaces holding copies of one interactive sign-in (`.credentials.json`) would both
refresh it. Whether Claude Code's OAuth refresh rotates the refresh token, so that one copy's
refresh signs the other out, is not documented: the Authentication page says only that Claude
Code refreshes a login while it can ("your earlier sign-in expired and Claude Code can't refresh
it"; "Using Claude Code doesn't extend the login"), and lists `Failed to authenticate: OAuth
session expired and could not be refreshed` among the errors. Unknown, so the design goes around
it:

- **Copies carry only the long-lived token** that `claude setup-token` makes ("a one-year OAuth
  token", above), never `.credentials.json`. Claude Code takes it from `CLAUDE_CODE_OAUTH_TOKEN`
  and does not refresh it, so any number of workspaces can use one without touching one another.
  Anthropic documents exactly this use: one token, set as an environment variable "wherever you
  want to authenticate".
- **The interactive sign-in never leaves its workspace.** It stays the source workspace's own, for
  you in its terminal.
- **Where the token lives**: `/home/harness/.claude/laelaps/oauth-token`, mode 0600 in a 0700
  directory, owned by `harness`, inside the workspace's own Claude config dir (so in its sleep
  backup, never in a checkpoint). Nothing else holds it.
- **Who reads it**: only the runner's `claude-code` harness (`sm claude-acp`), as the `harness`
  user, when it starts `claude`, into that process's environment as `CLAUDE_CODE_OAUTH_TOKEN`; and
  the terminal's `claude`, `continue` and `status` programs (`sm claude-exec`) the same way. Every
  other credential variable (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_PROFILE`) is
  removed first, so nothing ranks above it.

`claude setup-token` "Prints the token to the terminal without saving it" (CLI reference). The
workspace terminal's bytes go out through the A2A Worker and the hub to your phone, and the token
must not. So the terminal's `setup-token` program is `sm claude-setup-token`
(crates/runner/src/claude_code/token.rs): it runs `claude setup-token` in a pseudo-terminal of its
own inside the sandbox (500 columns wide, so the token is printed on one line), passes the
sign-in URL out and your keystrokes in, and keeps the token out of what it passes back: any
`sk-ant-...` run is replaced by `[hidden by Laelaps]`, and once you have pasted the code, so is
any run of 32 or more token characters, whatever its form. It saves the token to the file and
prints only that it did. The binary is not changed; only its output is filtered on the way to
your screen.

## How a copy moves (risk C)

`POST /v1/workspaces {..., "login_from": "<source id>"}`:

1. The A2A Worker checks you own the source (same org, not archived) and asks the source's
   Workspace DO `loginStatus`: a yes or no, whether the token file is there (read in the running
   container, or as it was when the workspace went to sleep). `409` with what to do if not.
2. The hub stores the new workspace with `login_from` (the source's id, nothing else) and starts
   it with `loginFrom: "<org>:<source id>"`, the source DO's name, in the start request.
3. The new workspace's Workspace DO asks the source's DO, in the same Worker, for `exportLogin`.
   A running source copies only the token file into a root-only 0700 staging directory, backs that
   directory up to the Worker's R2 bucket (DirectoryBackup, the same mechanism as the sleep
   backups) and deletes the staging directory. An asleep source answers with its own sleep backup
   of `/home/harness/.claude`. Either way only a backup handle (id, size, sha256) crosses
   between the two DOs, never the token.
4. The new DO starts its container, restores that backup into a scratch directory inside it,
   moves only the token file into place (harness, 0600) and deletes the scratch directory, then
   deletes a staged backup (never the source's sleep backup). Then it answers, and only then the
   hub launches the task, so the token is in place before `claude` first starts.
5. Audit: `workspace.login_copied` `{from}` on the new workspace, ids only.

So the token goes from one container to R2 to the other container, inside your Cloudflare account
and the Workspace Worker. It never enters a hub or A2A Worker request or answer body, D1, a log
line or the audit log. The copy code logs nothing (vitest checks `console` is never called).

What survives what, for a copy: the token is in the new workspace's own config dir, so it
survives sleep and wake there like the sign-in (not copied again at a wake). Every **start** of a
workspace with `login_from` copies it again from the source, which must then still be yours and
running or asleep (`409` if the source is gone).

## Copy my setup (M4-008d)

A Sprite spawned from another keeps its dotfiles; a copy made with `login_from` now does too.
`POST /v1/workspaces` takes `copy_setup` (default `true` with `login_from`; `true` without
`login_from` is `400`; `false` copies the login alone). It is stored (`workspaces.copies_setup`,
returned as `copies_setup`) and applied at **every start**, like `login_from`, so it is the
source owner's alone in the same way (only they may make or start such a copy). The start's
answer says what came: `runner.setup = {copied, files, skipped}` (counts only), and the audit
log gets `workspace.setup_copied {from, files, skipped}` when it did.

**The allowlist** (crates/runner/src/setup_copy.rs `ENTRIES`; paths under `/home/harness`):

| Tool | Copied | Filter |
| --- | --- | --- |
| Claude Code | `.claude/settings.json`, `.claude/keybindings.json`, `.claude/CLAUDE.md`, `.claude/agents/`, `.claude/commands/`, `.claude/skills/`, `.claude/output-styles/` | `settings.json` loses `env`, `apiKeyHelper`, `awsAuthRefresh`, `awsCredentialExport`, `gcpAuthRefresh`, `otelHeadersHelper`, `forceLoginMethod`, `forceLoginOrgUUID`; then it and `keybindings.json` are skipped if any key left looks like a credential |
| git | `.gitconfig`, `.config/git/config`, `.config/git/ignore` | `[credential]` sections and credential-like keys (`extraHeader`, `*token`, `password`, ...) removed |
| Codex | `.codex/config.toml`, `.codex/AGENTS.md`, `.codex/prompts/` | `config.toml` skipped whole if it names `env`, `*headers`, `*token`, `*api_key`, `*secret`, ... (MCP servers' `env`, `experimental_bearer_token`, `http_headers`) |
| oh-my-pi | `.omp/agent/config.yml` (or `.yaml`), `AGENTS.md`, `SYSTEM.md`, `RULES.md`, `PERSONALITY.md`, `skills/`, `agents/`, `rules/` under `.omp/agent` | `config.yml` skipped whole on a credential-like key |
| Teumi | `.config/teumi/config.toml`, `.config/teumi/agents/` | `config.toml` skipped whole on a credential-like key (`mcp.servers.*.env`, `headers`) |

**Never copied**: `.claude/.credentials.json` and `.claude/laelaps/` (the sign-ins: `login_from`
moves the setup token by itself), `~/.claude.json` (account identity, per-project state, and MCP
servers whose `env` and `headers` hold tokens: MCP servers configured there do not come along;
put them in a repo's `.mcp.json` instead), `.claude/plugins/` (marketplace clones, large),
`.claude/projects/` and other session state, Codex's `auth.json`, oh-my-pi's `agent/agent.db`
(its tokens) and `agent/models.yml` (provider keys), Teumi's `env` file (keys) and
`mcp-trust.json` (MCP trust is decided per workspace), and all of `~/.teumi` (sessions, memory,
pairing and auth; it holds no settings).

**Every file**, on both sides: only regular files and directories (symlinks, sockets and the like
are skipped, and nothing is written through a symlink); at most 1 MiB a file, 16 MiB and 2,000
files a copy, 10 directories deep; and a file holding anything shaped like a secret (`sk-ant-...`,
`sk-proj-...`, `ghp_...`, `github_pat_...`, `glpat-...`, `xox?-...`, `AKIA...`, a private key
block) is skipped. A skipped file only counts in `skipped`; no path or content is printed.

**How it moves**: the same way as the token. A running source stages the filtered files inside
its root-only login export (`/run/laelaps-login-export/setup`, `sm setup-copy export`), which is
backed up to the Worker's R2 bucket with the token and deleted. The copy restores that backup into
its root-only scratch dir, installs the files for `harness` (`sm setup-copy import`, filtering
again; 0600, 0700 if executable, in 0700 dirs), and the login's import script then deletes the
scratch dir. An asleep source cannot run anything, so the copy takes **Claude Code's settings
only**, from the source's own sleep backup of `~/.claude` that the token copy already restores
(`sm setup-copy import-claude`); the other tools' dirs are never unpacked in a copy, since they
hold the source's ChatGPT sign-ins. A source that lends its ChatGPT sign-in is woken for that
anyway, so its copies get the whole setup. Only handles cross between the DOs, nothing is logged.

**Best effort**: a source or a copy on an image without `sm setup-copy` (before this release),
or any failure there, starts the workspace with the login alone and says `setup: {copied:
false}`.

**What survives what**: the files under `.claude`, `.codex`, `.omp` and `.config/teumi` are in
the copy's sleep dirs, so they survive its sleep and wake. `.gitconfig` and `.config/git` are not
in any sleep backup (in the source either): they come only from a running source and last until
the copy's next sleep. Every start copies again.

## Fork a workspace (M4-013a)

A fork is a new workspace that starts with another workspace's files, as `fork_sprite` does for
a Sprite: `fork_from` on `POST /v1/workspaces` (docs/specs/client-api.md). What comes:

- `/workspace` (the project files and repos, branches and uncommitted changes included) and the
  kept tools folder `/home/harness/.local` (agents-in-workspaces.md, "Tools you install are kept").
  From a running source, the Workspace DO backs both up for the fork and deletes the backups once
  the fork has restored them; from an asleep source, it uses its own sleep backups and leaves
  them. A stopped source has no files left: the start fails.
- Not the runner's state (`~/.sm`: the source's threads stay the source's), and not a sign-in or
  an agent's directory. Those move only with `login_from` and `copy_setup`, so a full copy of the
  computer is `fork_from` and `login_from` naming the same workspace.
- The fork's runner starts with the wake marker, so nothing runs until the files are in place,
  and its repo clones find the restored repos and skip them. A clone that has no branch of the
  fork's name is put on one (`git checkout -b sm/<fork>`, crates/sidecar/src/repo/mod.rs
  `own_branch`), from where the source stood and with its uncommitted changes, so the fork's work
  gets its own draft pull request and never lands on the source's. Commits the source had already
  pushed are not the fork's: alone they open none.
- The app sends the source's repos without their issues, and takes the sign-ins from where the
  source got its own (`login_from` is the source's `login_from`), not from the source: a borrowed
  ChatGPT session can't be lent on. A full copy of a workspace that keeps its own sign-ins names it
  in both.
- Every start copies again, like a copied login: a stop loses a workspace's disk, a fork's too.
- Only the source's owner may fork it, and only they may start the fork.

## Who can use a login (risk B)

A login is its owner's alone (`owner_user_id`, the person who made the workspace):

| | Who |
| --- | --- |
| Copy a workspace's login (`login_from`) | The source's owner, into a workspace they make in the same org: anyone else `403`, another org's or an archived source `404`. |
| Start a workspace that holds a copy | Its owner only (`403`). |
| Start a thread on a copy's sandbox machine, with any harness | Its owner only (`403`). |
| Run `claude-code` on any cloud workspace's sandbox machine | That workspace's owner only (`403`). |
| Open the terminal (sign in, setup-token, Claude Code) | The owner only (`403`, M4-008b). |
| Restore a checkpoint | Unchanged (admins): checkpoints hold `/workspace` only, never the login. |
| Fork | Not built. If forks (a sandbox snapshot restored into a new sandbox, plan §4.3) are built, they must delete `/home/harness/.claude` in the copy or be owner-only like `login_from`. |

Inside a sandbox every process can read every file: in a deployed container "every process has
the same Linux capabilities as `root`, regardless of user"
([Containers, exec()](https://developers.cloudflare.com/containers/api/durable-object-container/)).
So anything running in a workspace that holds a login (a task's own commands, a build script)
could read the token file, as on any machine you share with your own tools. That is why a
workspace with a login is its owner's alone. Do not run untrusted code in it.

## Tasks: the `claude-code` harness

A task launched in a workspace made with `login_from` runs Teumi when it names no agent (M4-009f,
docs/ops/agents-in-workspaces.md), and `claude-code` when it names it. For `claude-code` the
runner starts `sm claude-acp`
(crates/runner/src/claude_code/adapter.rs) as the `harness` user, which runs, for the thread:

```
claude -p --input-format stream-json --output-format stream-json --verbose \
  --permission-mode <mode> --permission-prompt-tool mcp__laelaps__approve \
  --strict-mcp-config --mcp-config <0600 file> --session-id <uuid> | --resume <uuid>
```

with `CLAUDE_CONFIG_DIR=/home/harness/.claude` and the token as `CLAUDE_CODE_OAUTH_TOKEN` (or,
without a token file, the workspace's own interactive sign-in from the same dir; without either,
a placeholder `ANTHROPIC_API_KEY` that the outbound handler replaces with a bound model key, the
fallback). Not `--bare`, which "does not read `CLAUDE_CODE_OAUTH_TOKEN`". Each prompt is one
stream-json user line; the `assistant`, `user` (tool results) and `result` lines become the hub's
turn events, the same as any harness's, so the PR flow (M6-001) and checkpoints (M1A-012), which
hang on `RunFinished`, work unchanged. The session id is Claude Code's own, so a runner restart
resumes it (`--resume`).

Approvals: Claude Code's documented `--permission-prompt-tool` calls a one-tool MCP server,
`sm claude-approve`, which hands the call to the adapter over a unix socket in a 0700 directory;
the adapter asks the hub (`Interrupt{approval}`: allow once, allow for this session, deny), and the
answer goes back as `{"behavior": "allow", "updatedInput": ...}` or `{"behavior": "deny",
"message": ...}` ([Errors](https://code.claude.com/docs/en/errors), "Permission prompt tool
returned an invalid result"). The task's `permission_mode` is Claude Code's `--permission-mode`
(`default`, `acceptEdits`, `plan`, `dontAsk`, `bypassPermissions`), capped by the runner's own
mode as for any harness. Cancel sends SIGINT ("To end the turn instead, send SIGINT", headless
docs).

## Your steps (from the phone or a computer)

In the app (M7-012c), all of this is on Your computer and New task, (and the first visit): the Claude row says
Connected or Not connected, and **Sign in to Claude** makes your sign-in workspace (`home`, no
repos, both `@claude-code` and `@openai`) if there is none, starts it if it is stopped, and opens
its terminal on `program=setup-token`. One round there is enough for tasks: open the link Claude
Code prints, sign in with your Claude account and approve, paste the code back and press Finish signing in.
The app shows it as two steps in words, with what the program prints one press away. Its back button
(and, after a clean finish, the page itself) comes back to where you were, a New task form as it was, and the row reads Connected (`GET /v1/workspaces/{id}/signins`,
client-api.md §5.18). New workspaces made there copy that sign-in (`login_from` is set for you;
"Sign-ins from" appears only when two of your workspaces hold sign-ins). A workspace page offers
the Claude programs (`login`, `setup-token`, `status`) only where the workspace reaches Claude's
hosts, and says to sign in from Your computer otherwise: a workspace made for an OpenAI agent
before Dec 23 could not reach `platform.claude.com`, so the sign-in's token exchange came back
`403` from our own egress filter.

By the API, once, in the workspace that will hold your login (it must keep running or asleep, not be stopped,
for copies to come from it):

1. Make it with Claude Code's hosts: `POST /v1/workspaces {"name": "claude-home", "egress":
   ["@claude-code"]}` (plus `repos` if you like).
2. Open its terminal with `program=login` (in the app: Your computer › Task copies › the copy › Sign in to
   Claude, M7-012a; or a WebSocket as above) and follow Claude's own flow: open the URL it prints, sign in on Anthropic's pages, and
   paste the code back if the browser shows one. This is your interactive sign-in, for you in
   that terminal.
3. Open the terminal again with `program=setup-token`. Claude Code prints a second sign-in URL;
   open it, approve, paste the code back. The token is never shown: the terminal says Laelaps
   saved it in the workspace (`/home/harness/.claude/laelaps/oauth-token`, 0600). `program=status`
   then shows the sign-in tasks use and when it ends.

Then for each task, from the phone: `POST /v1/workspaces {"name": "...", "egress":
["@claude-code"], "repos": [...], "github": "github_app", "login_from": "<that workspace's id>",
"task": {"prompt": "..."}}`. No model key.

The token lasts a year. To replace it, run `program=setup-token` again in the source workspace;
copies get the new one at their next start. `program=forget-token` deletes the file (copies made
before keep theirs until they stop; the token stays valid until it expires).

## Where the sign-in lives, and what survives what

| Event | The interactive sign-in (`.credentials.json`) | The setup token (`laelaps/oauth-token`) |
| --- | --- | --- |
| Sleep and wake (M0-011) | Kept: `/home/harness/.claude` is in the sleep backup (`SLEEP_DIRS`), restored into this same workspace on wake, like a Sprite's disk. The backup is the workspace's own archive in the R2 bucket of your Cloudflare account; the hub never reads it. | Kept, the same way, in the source and in each copy. |
| Turn checkpoints and their restore (M1A-012) | Not in them: checkpoints back up `/workspace` only. | Not in them. |
| Exports, previews | Never: neither reads the config dir. | Never. |
| Stop, then start | Gone (a stop after a wake deletes the sleep backups). Sign in again. | Source: gone; run `setup-token` again. A copy: copied again from the source at the start. |
| A new workspace | Never carried. | Carried only with `login_from`, only the token file, only for the source's owner. Settings files come with it (M4-008d, above), never a sign-in. |
| Its own expiry | Claude Code refreshes it while it can; `program=status` shows the end date. | One year; `program=status` (on the token) shows it. Run `setup-token` again before then. |

## Starting work from the phone: options

| | How | Trade-offs |
| --- | --- | --- |
| **(a) Sprite-style copies** (M4-008c) | One signed-in workspace with a setup token, kept running or asleep; every task a new workspace with `login_from` and a `task`. | Fully unattended: Claude Code runs, one PR per changed repo, on your plan. Clean disks per task. The source must not be stopped or archived. |
| (b) One long-lived personal workspace | Work in the signed-in workspace's terminal yourself (`program=claude`). | You drive Claude Code; one disk for everything. |
| (c) The model key | Bind a model key (M4-004, docs/ops/workspace-credentials.md); omp or another harness runs the task. Since M4-009d New task offers it for oh-my-pi and Teumi: "Claude models with an API key", the key saved once (docs/ops/agents-in-workspaces.md). | Billed per token to the key, not to your plan. The fallback, and the only option if Laelaps ever has more than one person. Never in the same workspace as the plan's sign-in (below). |

**Recommendation: (a)**, with (c) kept as the fallback.

### The plan or the key, never both (M4-009d)

The outbound handler replaces a request's own `authorization` and `x-api-key` with a binding's
header on the binding's host. A Claude API key bound on `api.anthropic.com` in a workspace that
also holds or copies the plan's sign-in would so turn Claude Code's plan requests there into
API-key requests, without a word. So the hub keeps them apart (crates/hub/src/workspaces/
claude_key.rs): no key binding with `login_from` or beside a `claude-code` task at create, none
added later to a workspace that copies a sign-in, waits to launch a `claude-code` task or holds
a saved `setup-token` sign-in, and no Claude Code sign-in program (`login`, `setup-token`,
`claude`, `continue`) in the terminal of a workspace with one. A Claude plan token
(`sk-ant-oat…`) is refused as an `agent_api_key` (`PUT /v1/secrets/{name}`, `400`), and the app
refuses it before it sends anything. Claude Code, oh-my-pi and Teumi can all run on the plan's
setup token; a key is the other way for oh-my-pi and Teumi, never beside the plan
(docs/ops/agents-in-workspaces.md).

## OpenAI Codex CLI

From the openai/codex repository: `codex login` has a `--device-auth` flag (codex-rs/cli
`LoginCommand`, `use_device_code`), the device-code sign-in for a machine without a browser; an
OpenAI maintainer thread (openai/codex issue 9253) shows ChatGPT workspace admins may have to
turn device-code sign-in on first. OpenAI's own Codex sign-in page now redirects off the domains
this check could read, so its terms for a hosted machine were not confirmed.

Built since (M4-009a, on Jacob's ask to make oh-my-pi, Codex and Teumi work natively): Codex,
omp and Teumi each sign in once with the owner's ChatGPT account in a workspace's own terminal,
as one person's own use of their own account. Since M4-009b (Jacob, 2026-12-22: "Copies borrow
its sign-in") a `login_from` copy borrows that session without ever holding its refresh token: its
refreshes go to the source's Workspace DO, the single refresher. See
docs/ops/agents-in-workspaces.md. None of them ever signs in to a Claude plan.

## Live checks still to do

- The image build in CI: Claude Code's release path (`downloads.claude.ai/claude-code-releases/
  <version>/linux-x64/claude`), the manifest signature and sha256, and `claude --version`.
- A real sign-in on a deployed workspace: the WebSocket through the hub's forward and the A2A
  Worker to the Workspace DO, `claude auth login` in the PTY as `harness`, the code pasted from a
  phone, `program=status` after a sleep and wake.
- The app's screens (M7-012a: Workspaces, a line-by-line terminal that mints a ticket and opens
  the socket; M7-012c: New task's Sign-ins with the sign-in workspace made, started and its
  terminal opened and come back from) are built and tested against a stub hub only; a real
  sign-in through them is still to do.

### Live test plan for M4-008c (after Jacob signs in)

Each step is container time and plan usage on Jacob's account; run them with his yes.

1. **The token is made and never shown.** In the source workspace, `program=setup-token`; check
   the terminal shows `[hidden by Laelaps]` where the token was and the saved line;
   `program=status` shows `oauth_token` and an end date a year out. Check the hub's, the A2A
   Worker's and the Workspace Worker's logs (wrangler tail during the run) hold no `sk-ant-`.
2. **A copy works.** `POST /v1/workspaces` with `login_from` and a small task on a scratch repo
   (no model key bound): `201`, audit `workspace.login_copied`, the task's events stream, an
   approval reaches the phone and answering it lets the call run, `RunFinished`, then one draft
   PR. Then `GET` the source's sleep backups: unchanged.
3. **Two copies past a refresh.** Start two workspaces with `login_from` from the same source and
   give each a task that runs for more than an hour (or several short tasks spread over 2 to 3
   hours, past any access-token lifetime), while Jacob also uses the source's interactive sign-in
   in its terminal. All three keep working: no `Login expired`, `OAuth session expired and could
   not be refreshed` or `401` in either task, and `program=status` in the source still shows its
   sign-in. (This is the check that the setup token is not rotated by use, and that the
   interactive sign-in, which never left the source, is unaffected.)
4. **Sleep and wake.** Let a copy sleep, send it a message: it wakes and its next turn runs on the
   token (in its sleep backup), with no new copy (`workspace.login_copied` count unchanged).
5. **Asleep source.** Let the source sleep, then create a copy: the copy is made from the sleep
   backup, which is still there afterwards.
6. **Refusals.** As another member (if one exists) or by API: `login_from` of Jacob's workspace,
   a thread on a copy's machine, and a `claude-code` thread on Jacob's source: all `403`.
