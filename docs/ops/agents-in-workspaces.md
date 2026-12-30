# oh-my-pi, Codex and Teumi in a cloud workspace (M4-009a, M4-009b, M4-009d, M4-009e, M4-009f)

Besides Claude Code (docs/ops/harness-login.md), a cloud workspace runs three more agents as
first-class harnesses, each signed in once, in that workspace's own terminal, with the
owner's own ChatGPT account:

| Agent | In the image | Task harness (ACP) | Sign-in (terminal program) | Status | Where the sign-in lives |
| --- | --- | --- | --- | --- | --- |
| Codex | official CLI `@openai/codex` 0.179.0 (npm, lockfile integrity) at `/usr/local/bin/codex`; `codex-acp` (`@zed-industries/codex-acp` 0.16.0) for tasks | `codex` = `codex-acp` with `CODEX_HOME=/home/harness/.codex` | `codex-login` = `codex login --device-auth` | `codex-status` = `codex login status` | `/home/harness/.codex/auth.json` |
| oh-my-pi | `@oh-my-pi/pi-coding-agent` 19.6.1 (already there) | `omp` = `omp acp` | `omp-login` = `omp login openai-codex-device` | (none: omp's `login` prints the account it saved) | `/home/harness/.omp/agent/agent.db` (provider `openai-codex`) |
| Teumi | release v0.1.21, the `teumi` binary only (sha256 of the tarball pinned) at `/usr/local/bin/teumi` | `teumi` = `teumi acp`, which reads its own task's idea and searches shared context without asking (`--allow`; the search is checked by `crates/hub/tests/context_teumi.rs`) with `TEUMI_DEFAULT_PROVIDER=chatgpt` | `teumi-login` = `teumi auth login --provider chatgpt` | `teumi-status` = `teumi auth status` | `/home/harness/.teumi/auth/openai.json`, `/home/harness/.config/teumi` |

Every program runs as the `harness` user in a pseudo-terminal in `/workspace`, with
`HOME=/home/harness` and `CODEX_HOME=/home/harness/.codex`, through the same fixed allowlist as
Claude Code's programs: the hub's `AGENT_PROGRAMS` (crates/hub/src/workspaces/terminal.rs) and
the Workspace DO's `AGENT_PROGRAMS` (workers/workspace/src/terminal.ts). Only the workspace's owner
may open the terminal (`403` for anyone else), and the audit log records only the program.

## Teumi is the default agent (M4-009f)

A task that names no agent runs **Teumi** (howlerops/teumi, Laelaps's own agent): the hub's
`launch::DEFAULT_AGENT` for `POST /v1/workspaces` with a `task` (with or without `login_from`), the
app's New task (Teumi shows picked, first in the list) and a workspace page's new task. Claude
Code, oh-my-pi and Codex stay choices (`task.agent`, or the picker). Teumi runs on any one of:

- the owner's copied Claude plan token (`login_from` from a workspace with `setup-token`, through
  `sm claude-plan`, M4-009e);
- a borrowed ChatGPT sign-in (`login_from` from a workspace with `codex-login`, M4-009b);
- a Claude API key bound on `api.anthropic.com` (M4-009d).

A copied or borrowed sign-in comes back at every wake too (Dec 29). The hub sends the wake the
source it was given (`loginFrom`, checked as at a start: same org and owner, not archived), and the
Workspace DO copies it again only where it is missing, as after a lost container, which comes back
with `/workspace` alone. One that is there is left as it is. When it cannot be copied, the wake
still goes on and the DO leaves the runner a note (`~/.sm/login-missing`), so the next task that
cannot start ends with "the agent isn't signed in in this workspace. Sign in again here, then send
your message again." in place of waiting.

With none of them the hub refuses the create (`400`) before anything is written, saying what to sign
in to ("Teumi needs a sign-in to run on ...": Sign in to Claude or Sign in with ChatGPT and
`login_from`, a Claude API key, or another agent), rather than starting a task that would fail. A
model key on any other host (OpenAI's API, OpenRouter, Gemini) is not one Teumi uses, so it is
refused too. With `login_from` from a source holding neither sign-in, the create is `409`
("Teumi needs your Claude or ChatGPT sign-in, and that workspace has neither"). The New task
page says the same before it sends: "Teumi needs your Claude or ChatGPT sign-in first: press Sign
in to Claude or Sign in with ChatGPT above."

On a person's own machine the runner (`sm`, `sm rc`, the desktop embed, `sm doctor`) starts Teumi
when no agent is named and `teumi` is installed there (`harness::default_found`); a machine
without Teumi keeps the table's order (oh-my-pi first), so `sm` still works with what it has.

## Cloud tasks ask no questions by default (M4-014a)

A task started in a cloud workspace without a permission mode runs in `bypassPermissions` when
`workspaces::no_questions::ON_PUBLIC_REPOS` is on (every connected repo, public ones too, with
the credential checks below); off, only workspaces that cannot push to a public repo would. In
`bypassPermissions` the
agent edits, runs commands and pushes without stopping to ask. The bridge answers each of its
permission requests with the request's own allow option (once, before always), so this works the
same for Teumi, Claude Code, omp and Codex. A task can still ask for `default`, `acceptEdits` or
`plan`, and then asks as before. Forms and sign-in links the agent opens are still asked. A task
on a person's own machine is unchanged: it asks unless that machine's runner was started looser.

What an agent can reach with no question: the workspace's files (including the copied sign-ins in
the harness home), the egress allowlist, and the workspace's GitHub App token (contents and pull
requests on the workspace's repos; admin paths are refused).
## Credentials never leave in a commit or a push (M4-014d)

With no approval questions, an agent, or an instruction hidden in a repo, could commit a copied
sign-in and push it. Two checks stop that, both on by default:

- **At commit, in the workspace.** The image's system git config points `core.hooksPath` at a
  pre-commit hook that refuses a commit adding an Anthropic, OpenAI, GitHub or AWS key, a JWT, a
  private key, or a `.env` (`.env.example`, `.env.sample`, `.env.template`, `.env.defaults` and
  `.env.dist` are fine), `.credentials.json`, `.netrc`, `.git-credentials`, `oauth-token` or SSH
  private key file, or anything under `.teumi/`. It says what it found, never the value, then runs
  the repo's own `pre-commit` hook. An agent can skip it with `--no-verify`, and a repo whose own
  config sets `core.hooksPath` (husky and the like) replaces it; `SM_CREDENTIAL_CHECK=off` turns
  it off.
- **At push, outside the workspace.** The outbound handler reads every push to github.com
  (each object of the pack, deltas included, and every directory's file names) and every write
  to api.github.com (the text, and base64 file content), and refuses one with the same patterns
  or names with a 403 that says what was found. The agent cannot reach or switch it off. A push
  it cannot read is refused too.

What they can't catch: a credential with no known pattern, one split, encoded or encrypted, a
file name not on the list, and anything sent to another allowed host. A repo that already tracks
a `.env` file has every push that touches the same folder refused. Ordinary dotfiles
(`.gitignore`, `.github`, `.claude/settings.json`, `.npmrc`) go through. There is no switch in
the app yet to turn the checks off.

## Teumi's Claude traffic in a workspace (M4-014c)

A workspace's HTTPS goes through Cloudflare's intercept, re-signed by a CA made for that
container. curl, Node and git trust it through `SSL_CERT_FILE` and friends, but Teumi's TLS
client (rustls) fails its handshake with the intercept whatever CA setup it is given. So the
runner points Teumi's Anthropic provider at `http://api.anthropic.com`: that plain-HTTP leg ends at
the workspace's own outbound handler, on the same machine, which sends it on as HTTPS
(`UPGRADE_TO_HTTPS`). Plain HTTP to api.anthropic.com never leaves as plain HTTP.

Still open on Teumi's side: its ChatGPT provider has no such setting, so Teumi on a ChatGPT
sign-in hits the same handshake failure. `scripts/egress-probe.sh` (sandbox-spike
`egress-probe`) checks this in a real preview workspace.

## One sign-in home for every agent (M4-009c)

Keep one long-lived workspace that holds all your sign-ins, and make every task's workspace with
`login_from` set to it. In the app (M7-012c), New task does this for you: every workspace it
makes reaches both presets (`@claude-code` and `@openai`), whatever the agent, and its
"Sign-ins" rows make and use one home (`home`). **Sign in to Claude** opens that home's terminal
on `setup-token`, **Sign in with ChatGPT** on `codex-login` (the Codex sign-in copies borrow for
Codex, oh-my-pi and Teumi), each starting the home first when it is stopped and coming back to
New task with the form kept. Under the agent picker the page says whether the picked agent's
sign-in is ready (Claude Code needs Claude's, the others ChatGPT's) and offers that sign-in there.
Copies then run Claude Code, oh-my-pi and Teumi on the copied Claude token when the source holds
one, and Codex, Teumi and oh-my-pi on the borrowed ChatGPT sign-in. When both are there, oh-my-pi
and Teumi use the Claude token.

## Claude models on the Claude plan (M4-009e)

The owner's `setup-token` sign-in is a one-year OAuth token. `login_from` copies that file.
With no Claude API key bound, the runner starts oh-my-pi and Teumi through `sm claude-plan`,
which reads the file as `harness` and never prints it. omp gets the token as
`ANTHROPIC_OAUTH_TOKEN`. That token is shaped `sk-ant-oat`, so omp uses its Claude Code
subscription path: `Authorization: Bearer`, not `x-api-key`, plus the Claude Code headers
(`claude-cli` user agent, the OAuth `anthropic-beta` list, the billing header). Teumi's
subscription path sends the same kind of request from `~/.teumi/auth/anthropic.json` holding
only `access_token`, with `TEUMI_DEFAULT_PROVIDER=anthropic`. Both are given the image's Claude
Code version (`PI_AI_CLAUDE_CODE_VERSION`, `TEUMI_CLAUDE_CODE_VERSION`) so the user agent matches
the installed binary. With no refresh token and no expiry Teumi does not try to renew the
year-long token. An API key would bill the API instead of the coding plan. Codex stays on
ChatGPT. A workspace with a Claude API key does not use this path.

## Claude models on a Claude API key (M4-009d)

A Claude API key the owner adds himself, billed per use by Anthropic, is the other way for
oh-my-pi and Teumi to run Claude models, for a workspace that is not on the plan.

**The rule: a workspace runs on the Claude plan or on a Claude API key, never both.** The outbound
handler injects a binding by host: on `api.anthropic.com` it drops the request's own
`authorization` and `x-api-key` and sets the bound key. A key bound there in a workspace that
also holds or copies the plan's sign-in would turn Claude Code's plan requests into API-key
requests without a word. The hub enforces it (crates/hub/src/workspaces/claude_key.rs):

| Where | Refused |
| --- | --- |
| `POST /v1/workspaces` | a `credentials` binding on `api.anthropic.com` with `login_from` (`400`, before the source's DO is asked), or beside a `claude-code` task (`400`); nothing is written |
| `PUT /v1/workspaces/{id}/credentials/{binding}` on `api.anthropic.com` | a workspace with `login_from` or a pending `claude-code` task (`400`); one whose own Workspace DO holds a saved `setup-token` sign-in (`409`; `502` when it cannot say) |
| the terminal of a workspace with such a binding | `login`, `setup-token`, `claude`, `continue` (`400`); the ChatGPT programs and `status`, `logout`, `forget-token` still run |
| `PUT /v1/secrets/{name}` kind `agent_api_key` | a Claude plan token (`sk-ant-oat…`, `400`); the app refuses it before sending |

**The ChatGPT borrow (M4-009b) in key mode: none.** It rides on `login_from`, and a workspace on
the key has no `login_from`, so it copies no Claude token and borrows no ChatGPT session. Its
oh-my-pi and Teumi run on the key. (Its own `codex-login` in its terminal still works for Codex.)
New task says so beside the choice.

**How the runner learns it.** Every start and wake of a workspace with a binding on
`api.anthropic.com` gives the runner `SM_EDGE_KEYS=anthropic` (crates/hub workspace_do/credential.rs
`with_repos`, next to `SM_REPOS`; a provider's name, never a key, so the Workspace DO's
`keyShaped` check passes it). The runner (`harness::EdgeKeys`, `sandbox_env_for`,
`sandbox_args`, crates/runner/src/harness/mod.rs) then starts:

| Agent | Without the key (as before) | With `SM_EDGE_KEYS=anthropic` |
| --- | --- | --- |
| oh-my-pi | `omp acp`, ChatGPT (`openai-codex`) | `omp acp --model anthropic/claude-opus-5-5` with `ANTHROPIC_API_KEY=<placeholder>`; `ANTHROPIC_OAUTH_TOKEN`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL` removed |
| Teumi | `teumi acp`, `TEUMI_DEFAULT_PROVIDER=chatgpt` | `teumi acp`, `TEUMI_DEFAULT_PROVIDER=anthropic`, `ANTHROPIC_API_KEY=<placeholder>`, the same three removed |
| Codex, `claude`, `claude-code` | unchanged | unchanged |

The placeholder is `claude_code::KEY_PLACEHOLDER` (`sm-placeholder-injected-by-outbound-handler`),
which the outbound handler replaces with the bound key. Both agents send an API key as
`x-api-key`, and neither takes its Claude Code path for it: omp switches to Claude Code's OAuth
profile only for a key containing `sk-ant-oat` (pi-catalog 19.6.1 utils.ts `isAnthropicOAuthToken`;
it reads `ANTHROPIC_OAUTH_TOKEN` before `ANTHROPIC_API_KEY`, pi-ai registry/hooks/env.ts, hence the
removal), Teumi's `AnthropicProvider::new` sends only `x-api-key` (teumi-providers 0.1.8
anthropic.rs). The model: omp's own default for its `anthropic` provider (`default-model` in
pi-catalog compat/rules/providers/anthropic.kdl), named with `--model` so an `openai-codex` sign-in
in the same workspace does not win omp's own pick; Teumi's engine default (`claude-sonnet-5-5`,
teumi-core `EngineConfig::default`).

**In the app.** New task, with oh-my-pi or Teumi picked, offers "ChatGPT sign-in" or
"Claude models with an API key (billed per use by Anthropic)". The key choice reads the saved key
(`GET /v1/secrets`: names and last four characters only), lets the owner paste one once in a masked
field (`PUT /v1/secrets/anthropic-key {kind: "agent_api_key", value}` with an Idempotency-Key;
admin), never shows it again (only "ends in WXYZ", and "Replace the key"), and makes the workspace
with `"credentials": {"anthropic": {"host": "api.anthropic.com", "paths": ["/v1/*"], "header":
"x-api-key", "source": "org_credential:anthropic-key"}}` and no `login_from`. The page says this
never uses the Claude plan and that Claude Code needs the Claude sign-in instead. A workspace's
page shows `claude_api_key: true` as "Claude models: On your Claude API key", offers no Claude Code
program and defaults a new task to Teumi (M4-009f; oh-my-pi before).

**Residual risks.**
- Teumi's `anthropic` provider prefers a Claude subscription sign-in saved at
  `~/.teumi/auth/anthropic.json` over the key, and follows that file while it runs
  (teumi-providers factory.rs `provider_from_env_with`, `following_stored_sign_in`). Laelaps never
  makes it: `teumi-login` always passes `--provider chatgpt`, and Teumi's app, whose `/auth` would
  make it, is not in the image. Likewise omp's `anthropic` OAuth in its store: there is no
  `omp login anthropic` program. If either existed, the edge would still put the key in place of
  its `authorization`, but the request would carry Claude Code's headers. Not checked at runtime.
- The key is the org's (`org_secrets`), as every org credential: any admin may bind it.
- Not run: a real omp or Teumi task on a real key (it needs Jacob's key and his go), so whether
  omp 19.6.1's ACP `session/new` honours `--model` as the launch path does, and the exact model ids
  Anthropic serves, are read from source only.

## How a sign-in goes

1. Make the workspace with OpenAI's hosts: `"egress": ["@openai"]` (in the app every new
   workspace has them, with Claude Code's). `@openai` stands for `api.openai.com`, `auth.openai.com` and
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
2. On New task, press Sign in with ChatGPT (Codex's sign-in, in the sign-in home), or on the
   workspace's page (Codex, oh-my-pi and Teumi), press Sign in to Codex, oh-my-pi or Teumi. The agent prints a link and a one-time code. Open the link, sign in with the ChatGPT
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

- **The Claude plan token reaches oh-my-pi and Teumi only through `sm claude-plan`.** The
  terminal still gives the other agents' sign-in programs an environment with no
  `CLAUDE_CONFIG_DIR`, no `CLAUDE_CODE_OAUTH_TOKEN` and nothing naming `/home/harness/.claude`.
  The runner still removes `CLAUDE_CODE_OAUTH_TOKEN` from the spawn environment. When the setup
  token file is there and no Claude API key is bound, `sm claude-plan` (as `harness`) reads that
  file and starts omp with `ANTHROPIC_OAUTH_TOKEN` and `--model anthropic/claude-opus-5-5`, or
  writes Teumi's `~/.teumi/auth/anthropic.json` with the access token only and sets
  `TEUMI_DEFAULT_PROVIDER=anthropic`. The token is not printed. With no token file they stay on
  ChatGPT. A Claude API key still excludes the plan (M4-009d).
- **Teumi's "reuse a sign-in" offer is never used.** Teumi can offer, in its own app's setup
  screen, to import a sign-in it finds in `~/.codex/auth.json` or `~/.claude/.credentials.json`
  (teumi-core auth.rs `discovery`). Laelaps never runs Teumi's app (`teumi-app-tui` is not in
  the image) or its server, and the terminal runs only the fixed programs above. Inside a
  sandbox every process can read every file (harness-login.md, "Who can use a login"), so this
  is a rule about what Laelaps runs, not a wall.
- **No copy of a real refresh token.** `login_from` copies Claude Code's setup token as before
  (`/home/harness/.claude/laelaps/oauth-token`; those scripts name no other path), and since
  M4-009b a copy borrows the source's ChatGPT session through files the source makes without its
  real refresh token (below). No agent dir is ever moved between workspaces, and a sleep backup of
  `~/.codex` is never handed to a copy.

## What survives what

| Event | Codex, omp and Teumi sign-ins |
| --- | --- |
| Sleep and wake | Kept: `/home/harness/.codex`, `/home/harness/.omp`, `/home/harness/.teumi` and `/home/harness/.config/teumi` are in the sleep backup (`SLEEP_DIRS`), restored into this same workspace. Before each sleep, a dir an older image lacks is made as `harness`, 0700 (`SLEEP_PREPARE_SCRIPT`). Four more backups per sleep and restores per wake. |
| Turn checkpoints and their restore | Not in them: checkpoints back up `/workspace` only. |
| Exports, previews | Never. |
| `login_from` copies | Borrowed (M4-009b): the source's Codex session, without its refresh token, at every start of the copy. |
| Stop, then start | Gone (a stop after a wake deletes the sleep backups). Sign in again. |
| A new workspace | Sign in again in it, or make it with `login_from` from a signed-in one to borrow that session. |

## Tools you install are kept (M4-012a)

What you or an agent install for the `harness` user outside the project goes to one kept tools
folder, `/home/harness/.local`, which is in the sleep backup like `/workspace`:

- `npm i -g` (`NPM_CONFIG_PREFIX`), `bun add -g` (`BUN_INSTALL`; Bun's cache is in
  `~/.cache/bun`, not kept), `cargo install` (`CARGO_INSTALL_ROOT`), and anything you put in
  `~/.local/bin` yourself.
- `~/.local/bin` is first on the harness user's PATH, in the terminal and for every agent (the
  runner starts agents through `env PATH=...` after `sudo`, whose `secure_path` would replace it).
  The runner's own PATH never has it: the folder is the harness user's to write.
- `CARGO_HOME` is `~/.cargo` for the harness user, so `cargo` can fetch crates (the image's
  `/opt/cargo` is read-only to it). That cache is not kept.
- Not kept: system packages (`apt` needs root, which the harness user has not), caches, and
  anything else outside `/workspace` and the folders in the table below. A stop, then a start,
  loses the kept folder too, as it does the project files.
- It is backed up at every sleep, so a large install makes sleep and wake slower.

## Borrowing a ChatGPT sign-in (M4-009b)

Jacob's decision (2026-12-22): "Copies borrow its sign-in". A workspace made with
`login_from: "<signed-in workspace>"` borrows that workspace's ChatGPT session for Codex,
oh-my-pi and Teumi, as Claude Code's copies carry the setup token.

Why it cannot be a plain copy: OpenAI's ChatGPT sign-ins rotate the refresh token on every
refresh (codex-rs `persist_rotation` writes the new one; a reused one is refused with
`refresh_token_reused`, classified `Exhausted` in login/src/auth/manager.rs), OpenAI's guidance is
one `auth.json` per machine with refreshes serialized, and access tokens last about an hour. Two
workspaces holding the same refresh token would sign each other out at the first refresh.

### The design: one refresher, behind the edge

- **One session to borrow: the source's Codex sign-in** (`/home/harness/.codex/auth.json`, from
  `codex-login`). A workspace whose `auth.json` holds a ChatGPT sign-in with a real refresh token
  can lend (`sm openai-borrow check`; the Workspace DO's `loginStatus` answers `chatgpt`). A copy
  never lends: its refresh token is a placeholder.
- **Copies never hold the real refresh token.** At each start of a copy (`borrowChatgpt` in the
  Workspace DO's start, set by the hub from `workspaces.borrows_chatgpt`, migration 0046), the
  source's DO, running (woken through the hub if asleep: a sleep backup of `~/.codex` holds the
  real token and is never handed over), stages the Claude token if any and runs
  `sm openai-borrow export --source <source id>` (crates/runner/src/openai_borrow.rs), which writes
  the copy's three files with `refresh_token` replaced by `laelaps-borrowed:<source workspace id>`
  and `last_refresh` set to now. They move DO to DO as the Claude token does: one staged
  directory, one DirectoryBackup in the Workspace Worker's R2 bucket, only the handle crossing
  between the DOs, deleted after the restore. In the copy, `sm openai-borrow import` installs them
  as `harness`, 0600 in 0700 dirs, and refuses any file that holds a real refresh token.
- **The copy's refresh goes to the source, through the edge.** The copy's outbound handler
  (workers/workspace/src/outbound.ts, `borrowed`) takes `POST https://auth.openai.com/oauth/token`
  with `grant_type=refresh_token` and the copy's own placeholder (JSON as Codex sends it, form as
  omp and Teumi do) and hands it to the source's DO (`borrowRefresh`, a DO RPC in the same
  Worker; the copy's Egress props carry the source's DO name, kept in the copy's DO storage as a
  name so a wake or restore sets it again). The placeholder anywhere else (another path, a revoke,
  a query, a header, another source's placeholder) is refused with `400` and never leaves the
  edge. Bodies are read on `auth.openai.com` only.
- **The source's DO is the single refresher** (workers/workspace/src/core.ts `borrowRefresh`),
  one request at a time (a promise queue per DO; a sleep or stop waits for it):
  1. it asks the A2A Worker (`POST /internal/workspaces/{source}/borrow`, crates/hub
     `workspaces::login::borrow_check`) whether the copy is not archived, made from it, borrowing, and
     its owner's: `403` otherwise, `409` for an archived source. Every refresh, cached or not;
  2. a cached answer (this DO's memory only, its refresh token already the placeholder) whose
     access token has 10 minutes or more left is lent again, `expires_in` set to what is left;
  3. otherwise, woken through the hub if asleep, it reads the real refresh token from its own
     container (`sm openai-borrow token`), sends the copy's request to OpenAI with the real token
     in the placeholder's place, and on `200` writes the rotated access, id and refresh tokens and
     `last_refresh` into its own `auth.json` (`sm openai-borrow store`: atomic, owner kept, 0600)
     **before** it answers; then it caches and answers with `refresh_token` the placeholder again.
     If it cannot save, it answers `500` and lends nothing. A non-`200` from OpenAI goes back with
     its status and every token-like field removed (`error.code` such as `refresh_token_reused`
     kept, so the agent knows why), and the file is left alone.
- **Where the real refresh token is**: the source container's `auth.json` (and so the source's
  own sleep backup, which already held its home dir), and the source DO's memory for the length
  of one refresh. Never in the hub, the A2A Worker, D1, R2 (but that sleep backup), a copy, a log,
  an error or DO storage. vitest checks that no console method is called and that nothing put into
  DO storage holds a token (workers/workspace/test/borrow.test.ts).

### What each agent in a copy gets

| Agent | File in the copy | Shape (the source's tokens, refresh token the placeholder) |
| --- | --- | --- |
| Codex, codex-acp | `/home/harness/.codex/auth.json` | `{"auth_mode": "chatgpt", "OPENAI_API_KEY": null, "tokens": {"id_token", "access_token", "refresh_token", "account_id", "oauth_provenance"?, "login_owner_id"?}, "last_refresh": "<now, RFC 3339>"}`: codex-rs `AuthDotJson`/`TokenData` (login/src/auth/storage.rs, login/src/token_data.rs at `rust-v0.179.0`); other saved sessions (`other_sessions`) and any API key or other credential are left out. |
| Teumi | `/home/harness/.teumi/auth/openai.json` | `{"access_token", "refresh_token", "account_id", "saved_at"}`: what Teumi's own Codex import writes (teumi-core auth.rs `chatgpt::save_at`, crates/teumi-cli/src/auth.rs `chatgpt_login`). Written only when the account id is known (`tokens.account_id`, else the id token's `https://api.openai.com/auth`.`chatgpt_account_id`). |
| oh-my-pi | its SQLite store (`~/.omp/agent/agent.db`, provider `openai-codex`) | `omp auth-broker import <file>` run as `harness` with no broker variables, of CLIProxyAPI's JSON `{"type": "codex", "access_token", "refresh_token", "id_token", "expired": "<access token's exp>", "last_refresh", "account_id", "email"}` (pi-coding-agent 19.6.1 src/cli/auth-broker-cli.ts `loadImportPlan`, which upserts `{type: "oauth", access, refresh, expires}` into the local store); the file is deleted after. An omp import that fails is reported on stderr and does not fail the start (Codex and Teumi still work); omp then has no sign-in there. |

The refresh each sends, all to `https://auth.openai.com/oauth/token` with client id
`app_EMoamEEZ73f0CkXaXp7hrann`:

- Codex 0.179.0: JSON `{"client_id", "grant_type": "refresh_token", "refresh_token",
  "refresh_reason"}` (login/src/oauth/client.rs `refresh`, `TokenEncoding::Json` in
  auth/manager.rs `request_chatgpt_token_refresh`); it reads `id_token`, `access_token`,
  `refresh_token` from the answer. It refreshes when the access token's JWT `exp` is within 5
  minutes (`proactive_refresh_reason`), else after 8 days from `last_refresh`, and on a `401`.
- omp 19.6.1: form `grant_type=refresh_token&client_id&refresh_token&refresh_reason`
  (pi-catalog src/compat/rules/auth/openai-codex.kdl `refresh`); it needs `expires_in` in the
  answer, which the source always sets.
- Teumi 0.1.8: form `grant_type=refresh_token&client_id&refresh_token`
  (teumi-providers openai_responses.rs `refresh_grant`), on a `401` only.

Runner and agents in a copy keep `CODEX_HOME=/home/harness/.codex` and
`TEUMI_DEFAULT_PROVIDER=chatgpt`; `last_refresh` now and the source's still-valid access token
mean nothing refreshes at start.

### A second sign-in in a copy is refused

In a borrowing copy the terminal refuses `codex-login`, `omp-login` and `teumi-login` (`400`,
"sign in there instead"): a second session there would be one the source's refresher knows
nothing of. `codex-status` and `teumi-status` still run. To change the account, sign in again on
the source; copies get the new session at their next start, and the source drops its cached
answer when a terminal program ends there.

### Residual risks

- **The source's own Codex refreshing at the same moment.** If Codex running in the source itself
  refreshes while the DO refreshes for a copy, both send the same refresh token and one of them
  gets `refresh_token_reused` (and OpenAI may revoke the session). The DO does not see the
  source's own processes. Keep the source a sign-in holder: mostly asleep or idle, not running
  tasks of its own. Codex re-reads `auth.json` on a `401` and takes the rotated tokens the DO
  wrote, so ordinary use there recovers; a true race does not.
- **A failed save.** If OpenAI rotates the token and the DO then cannot write it back (the
  container died mid-refresh), the session is lost: sign in again on the source. Sleep and stop
  wait for a refresh in progress, so only a crash leads here.
- **Every refresh needs the source and the hub.** An asleep source is woken for a refresh (once an
  hour per source at most, given the cache); a stopped or archived source, or an unreachable hub,
  means the copies' refreshes fail (`503`/`409`; Codex treats those as transient and retries).
- **Inside a copy every process can read the borrowed access token**, as for any sign-in in a
  workspace (harness-login.md, "Who can use a login"). A copy is its owner's alone (`guard_thread`
  refuses anyone else any thread there).

### Live test plan (needs Jacob's yes: container time and plan usage)

1. In the source: `codex-login`, then `codex-status` shows ChatGPT.
2. Make two copies with `login_from` and no task; `GET` each: `borrows_chatgpt: true`, audit
   `workspace.login_copied` with `chatgpt: true`. In each, `codex-status` shows ChatGPT and
   `codex-login` is refused.
3. In each copy start a `codex` task, an `omp` task and a `teumi` task that run, or are re-sent,
   for more than an hour, past the access token's expiry, while the source sleeps in between.
4. Pass: no `refresh_token_reused`, `401` or sign-out in any of the three workspaces; the source's
   `codex-status` still signed in; `wrangler tail` on the Workspace Worker shows `egress_borrow`
   lines with status 200 and no token anywhere in the hub's, A2A's or the Workspace Worker's logs.
5. Archive the source: the copies' next refresh is refused (`409`), with no call to OpenAI.

## Owner only, and what is still open

- The terminal (and so every sign-in) is the workspace owner's only, as for Claude Code.
- Threads that can use a workspace's sign-ins are the owner's only: on a cloud workspace's
  machine, `login::guard_thread` refuses (`403`) anyone but the owner a thread with `agent`
  `claude-code`, `codex`, `omp` or `teumi`, or with no agent (threads must name one; the
  default for tasks is Teumi, M4-009f), and
  any thread at all on a workspace that holds a copied login. Another admin can still run an
  agent that only uses a model key, such as `opencode`, on a workspace without a copy.
- The reading of OpenAI's and Anthropic's terms behind these sign-ins holds only while Laelaps
  is one person's: the owner's own plans, used by that person alone.
- A launched task (`POST /v1/workspaces` with `task`) needs a model key unless it runs Claude
  Code, omp or Teumi on `login_from`'s Claude token, or Codex, omp or Teumi on `login_from`'s
  borrowed ChatGPT session (M4-009b). Teumi, the default (M4-009f), takes only those or a Claude
  API key.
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
