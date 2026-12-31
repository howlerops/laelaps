# GitHub App for cloud workspaces and sign-in (M6-001b, M2-003i, M6-001c)

One GitHub App does three things: it gives cloud workspaces their repo tokens (below), it is
the "Continue with GitHub" sign-in beside email sign-in ([Sign in with GitHub](#sign-in-with-github)),
and it lets each person connect their own GitHub accounts so New task can list the repos
they can reach and the hub can check, at creation, that they can push to the repos they chose
([Connected GitHub accounts](#connected-github-accounts-and-the-repo-picker)).

Cloud workspaces clone, push and open pull requests with short-lived GitHub App installation
tokens. Installation tokens are never stored: at every start and wake the A2A Worker
(`sm-hub-a2a-production`) signs an app JWT with the app's private key, finds the app's
installation for each repo owner and mints one installation token per owner, scoped to exactly
that workspace's repos of that owner, with these permissions:

| Permission | Level |
| --- | --- |
| Contents | read and write (clone, push the work branch) |
| Pull requests | read and write (open the draft PR) |
| Issues | read (the issue a workspace starts from) |
| Metadata | read (GitHub requires it) |

The Workspace Worker's outbound handler injects each token for that owner's repo paths only
(`github.com/<owner>/<repo>.git/*`, `/<owner>/<repo>/*`, `api.github.com/repos/<owner>/<repo>/*`).
Tokens last an hour; 5 minutes before one runs out the outbound handler asks the A2A Worker for
fresh ones (`POST /internal/workspaces/{id}/credentials/refresh`, over the Workspace Worker's
`A2A` service binding, which the sandbox cannot reach). The refresh holds only for the
workspace's current sandbox credential: it stops at the workspace's next start, wake or stop, and
after at most 12 hours (the sandbox credential's lifetime; the next start or wake mints new
tokens). No installation token is kept in D1, logs, the audit log or any answer.

A workspace uses the app when it is made with `"github": "github_app"` (client-api.md §5.18).
Since M6-001c such a workspace is made only for repos one of its creator's own connected GitHub
accounts can push to (below); the installation covers more than any one person may use, so this
check is what keeps each person to their own GitHub access.

## What the A2A Worker needs

All on the A2A Worker, environment `production` (`crates/a2a-worker/wrangler.toml`):

| Name | Kind | Value | For |
| --- | --- | --- | --- |
| `GITHUB_APP_PRIVATE_KEY` | secret | the `.pem` file GitHub downloads, as is (`BEGIN RSA PRIVATE KEY`; `BEGIN PRIVATE KEY` works too) | workspace tokens |
| `GITHUB_APP_ID` | secret | the app's numeric App ID | workspace tokens |
| `GITHUB_APP_CLIENT_ID` | secret | the app's Client ID (`Iv23li…`) | sign-in |
| `GITHUB_APP_CLIENT_SECRET` | secret | a client secret generated on the app's page | sign-in |

The app id is not secret, but it is set as a Worker secret too: a var in `wrangler.toml` would
need a commit, and a var and a secret cannot share a name. The code reads `GITHUB_APP_ID` as a
secret, or as a var if one is ever added instead. The installation is not configured: the hub
looks it up per repo owner (`GET /repos/{owner}/{repo}/installation`).

Until both are set, a start of a workspace made with `"github": "github_app"` answers
`503 not_configured` naming the missing one, and nothing starts. A repo owner the app is not
installed on, or a repo it cannot reach, is `409 conflict`.

## Create the app (once)

1. On github.com go to the **howlerops** org → **Settings** → **Developer settings** →
   **GitHub Apps** → **New GitHub App**.
2. **GitHub App name**: `Laelaps howlerops` (any free name; PRs show as this app).
3. **Homepage URL**: `https://laelaps.howlerops.com`.
4. **Callback URL**: `https://laelaps.howlerops.com/auth/github/callback` (see
   [the callback URL](#the-callback-url)). Keep **Expire user authorization tokens** as it is
   (on is fine). Turn **Request user authorization (OAuth) during installation** off. Leave
   **Device flow** off.
5. **Webhook**: turn **Active** off (no webhook URL or secret).
6. **Repository permissions**:
   - **Contents**: Read and write
   - **Pull requests**: Read and write
   - **Issues**: Read-only
   - **Metadata**: Read-only (set by GitHub)
   - **Workflows**: Read and write (agents may change CI files where a repository's switch is
     on, [CI files](#ci-files))
   - **Checks**, **Actions**, **Commit statuses**: Read-only (agents can read their pull
     request's CI results, [CI results](#ci-results))
   - everything else: No access. Organization permissions: none.
   - **Account permissions** → **Email addresses**: Read-only (sign-in reads your verified
     primary email once, to link your GitHub account the first time). Every other account
     permission: No access.
7. **Where can this GitHub App be installed?**: **Any account**, so people can install it on their
   own account and their other orgs (New task's **Install on another account or org**).
   **Only on this account** works for the howlerops org's repos alone.
8. **Create GitHub App**.

## After creating it

1. On the app's page (**General**), note the **App ID** (a number).
2. Under **Private keys**, choose **Generate a private key**. The browser downloads a file named
   like `laelaps-howlerops.2026-12-20.private-key.pem`.
3. **Install App** (left menu) → **Install** next to **howlerops** → choose **Only select
   repositories** and pick the repos workspaces may use (or **All repositories**) → **Install**.

## Set the two values (on the Mac, in the repo)

In a terminal, in the repo (`~/projects/sprite-machine`), signed in to wrangler
(`npx wrangler login`). Replace the file name with the one you downloaded and `123456` with the
App ID:

```sh
cd ~/projects/sprite-machine
npx wrangler secret put GITHUB_APP_PRIVATE_KEY \
  --config crates/a2a-worker/wrangler.toml --env production \
  < ~/Downloads/laelaps-howlerops.2026-12-20.private-key.pem
printf '%s' 123456 | npx wrangler secret put GITHUB_APP_ID \
  --config crates/a2a-worker/wrangler.toml --env production
```

Then delete the downloaded key; the Worker secret is the only copy needed:

```sh
rm ~/Downloads/laelaps-howlerops.2026-12-20.private-key.pem
```

A secret takes effect at once (no deploy). `npx wrangler secret list --config
crates/a2a-worker/wrangler.toml --env production` shows both names (never the values).

The Workspace Worker reaches the A2A Worker through its `A2A` service binding
(`workers/workspace/wrangler.jsonc`, env `production`), deployed by `deploy-workspace.yml`; the
D1 migration `0043_github_app_source.sql` that allows `github_app` bindings is applied by
`deploy-hub.yml`. Both run on merge to main.

## Let it make repos (APP-006)

"Build it" on an idea can make the app's private repo itself, in an organization whose installation has one
more permission. It allows making repos and nothing else on them (no delete, no settings); without it the
button is not there.

1. The **howlerops** org → **Settings** → **Developer settings** → **GitHub Apps** → the Laelaps app →
   **Edit** → **Permissions & events** → **Repository creation**: **Read and write** → **Save changes**.
2. The org's **Settings** → **GitHub Apps** → the app → **Review request** → accept.

Nothing is stored and nothing is deployed for it. A repo it makes is private and in the app's reach at once,
also where the app has **Only select repositories**. A person works on it with their own GitHub account, so
someone who is not an owner of the organization may need access to it there.

## Sign in with GitHub

"Continue with GitHub" on the sign-in screen uses the same app's user sign-in (GitHub's OAuth web
flow, with PKCE). Email sign-in stays as it is. Who can sign in with GitHub:

- a member whose GitHub account is linked to them (found by GitHub's numeric account id, so a
  renamed GitHub login keeps working and a re-registered old login does not);
- you, the first time: when the GitHub account's primary email, verified by GitHub, is the hub's
  `SIGNIN_EMAIL`, that GitHub account is linked to you (the account the email sign-in signs in)
  and you are signed in. On a hub nobody has signed in to yet, this makes the org and you as its
  owner, as the first email sign-in does;
- a signed-in member who links GitHub in **Settings** → **Account** → **Link GitHub**.

Anyone else is told the account has no access, and nothing is created.

The button shows only on the hub's own page at its public address (`https://laelaps.howlerops.com`):
GitHub can only return there. Until the client id and secret are set, the GitHub routes answer
`503 not_configured` and the app shows no button.

### The callback URL

The hub sends GitHub `<hub public URL>/auth/github/callback`. The hub public URL is
`HUB_PUBLIC_URL` of the A2A Worker, in `crates/a2a-worker/wrangler.toml` under
`[env.production.vars]`: today `https://laelaps.howlerops.com`, so the callback is
`https://laelaps.howlerops.com/auth/github/callback`. GitHub only accepts a callback that is
listed exactly, and a GitHub App takes up to 10, so you can also add
`https://hub.howlerops.com/auth/github/callback` and `<HUB_URL>/auth/github/callback` (the
workers.dev address in the repo variable `HUB_URL`, **Settings** → **Secrets and variables** →
**Actions** → **Variables** on GitHub). Those two only matter if `HUB_PUBLIC_URL` is ever changed
to one of them.

### Turn it on (the app already exists)

1. On github.com: the **howlerops** org → **Settings** → **Developer settings** → **GitHub
   Apps** → the Laelaps app → **Edit** (General).
2. **Callback URL**: `https://laelaps.howlerops.com/auth/github/callback` (**Add Callback URL**
   for the optional extra ones above). Leave **Request user authorization (OAuth) during
   installation** off. **Expire user authorization tokens** may stay on. **Save changes**.
3. **Permissions & events** → **Account permissions** → **Email addresses**: **Read-only** →
   **Save changes**. If GitHub asks the howlerops installation to accept the new permission,
   accept it (org **Settings** → **GitHub Apps** → the app → **Review request**).
4. Back on **General**, note the **Client ID** (starts with `Iv`). Under **Client secrets**,
   choose **Generate a new client secret** and copy it now (GitHub shows it once).
5. On the Mac, in the repo, signed in to wrangler (`npx wrangler login`). Run each command on
   its own, not pasted as one block: a pasted block can feed the next line, or a bare newline,
   to a prompt as the value (on 2026-12-22 the client secret was saved empty that way). First the
   Client ID, replacing `Iv23liEXAMPLE`:

   ```sh
   cd ~/projects/sprite-machine
   printf '%s' Iv23liEXAMPLE | npx wrangler secret put GITHUB_APP_CLIENT_ID \
     --config crates/a2a-worker/wrangler.toml --env production
   ```

   Then the client secret, on its own. wrangler asks for it at its own hidden prompt; paste it
   there and press Enter, so it is not in your shell history:

   ```sh
   npx wrangler secret put GITHUB_APP_CLIENT_SECRET --config crates/a2a-worker/wrangler.toml --env production
   ```

   A secret takes effect at once. `npx wrangler secret list --config
   crates/a2a-worker/wrangler.toml --env production` shows the names, never the values, so it
   cannot show an empty value. Check that the values work:

   ```sh
   curl -s https://laelaps.howlerops.com/v1/auth/options
   ```

   It must show `"github":true`. `"github_off":"secret_blank"` means a value was saved empty: put
   that secret again with the command above. `"not_configured"` means a name is missing.
6. Nothing else to set: the A2A Worker gets the hub's `SIGNIN_EMAIL` from the hub with each
   sign-in request. The D1 migration `0044_github_signin.sql` and both Workers are deployed by
   `deploy-hub.yml` on merge to main.
7. Check: open `https://laelaps.howlerops.com`, signed out. **Continue with GitHub** shows under
   the email form. Press it, authorize the app on GitHub, and you land signed in. (Sign out
   first if you are signed in, or link from **Settings** instead.)

To rotate the client secret: **Generate a new client secret**, set it with the same `read` and
`wrangler secret put GITHUB_APP_CLIENT_SECRET` lines, then delete the old secret on the app's
page. To turn GitHub sign-in off, `npx wrangler secret delete GITHUB_APP_CLIENT_SECRET --config
crates/a2a-worker/wrangler.toml --env production`.

## Connected GitHub accounts and the repo picker

New task lists the repos a person can use, through the GitHub accounts they connected
(`GET /v1/github/repos`, client-api.md §5.19). A person connects an account when they link GitHub
(**Connect GitHub** on New task, or **Link GitHub** in Settings), and **Use another account**
asks GitHub for its account picker (`prompt=select_account`) to connect a second one: a personal
account and a work account, say, each with its orgs. Signing in with GitHub connects that account
too. Connecting works for someone who signed in by email; like the sign-in, it only works on the
hub's own page at its public address.

What the hub stores, and where:

- **What**: per connected account (D1 table `github_accounts`, migration
  `0047_github_accounts.sql`): the person, the GitHub account's numeric id and login, and the
  GitHub App's **user access token** (8 hours) and **refresh token** (6 months) from the sign-in's
  code trade, with their expiry times.
- **Sealed how**: each token is sealed with the hub's master key (the same envelope as org
  credentials: a fresh AES-256-GCM data key per token, wrapped by the master key), with associated
  data naming the person, the GitHub account and which token, so a sealed token opens only on its
  own row. Without a master key an account is still connected but no token is kept, and New
  workspace says repos can only be typed. Between GitHub's callback and the app's trade of the
  hub's one-time code (at most 2 minutes) the sealed pair rides on that code's row; the trade
  clears it whatever its outcome.
- **Read by**: the A2A Worker only (`sm-hub-a2a-production`), which opens a token to call GitHub as
  that person. It never goes to a workspace, a log, the audit log or an answer.
- **Used for**: listing the person's installations and their repos (`GET /user/installations`,
  `GET /user/installations/{id}/repositories`), a repo's branches, and at workspace creation
  `GET /repos/{owner}/{repo}`: the workspace is refused (`403`) unless one of the creator's own
  accounts has push on each chosen repo. GitHub answers a user token only for repos both the
  person and the app can reach. Workspaces still get their repo access from installation tokens,
  as above.
- **Refreshed**: when an access token is within 5 minutes of its expiry, with its refresh token
  (GitHub rotates both; both are sealed again).
- **Revoked or dropped**: removing an account (`DELETE /v1/github/accounts/{id}`) revokes its token
  at GitHub and deletes the row. A token that GitHub refuses (`401`, a refused refresh) or that no
  longer opens (the master key was replaced without `MASTER_KEY_PREVIOUS`) is dropped, and the
  account shows as needing a reconnect. Removing an account does not change which GitHub account
  the person signs in with (`users.github_id`). The person can also revoke the app's access on
  GitHub (**Settings** → **Applications** → **Authorized GitHub Apps**).

App settings this needs (on the app's **General** page):

- **Expire user authorization tokens**: keep it **on** (8-hour tokens with refresh tokens). Off
  works too (tokens without expiry), but on is safer.
- **Where can this GitHub App be installed?**: **Any account**, so a person can install it on their
  own account or another org they belong to. With **Only on this account** only the howlerops org's
  repos can be listed or used.
- Optional: the A2A Worker var `GITHUB_APP_SLUG` (the `<slug>` of `github.com/apps/<slug>`) gives
  the **Install on another account or org** address directly; without it the A2A Worker reads the
  slug once from `GET /app` with the app's JWT.

When an org has the app but not on the repo someone wants, New task offers **Add <org> repos
on GitHub** (the installation's settings page: an org owner picks the repos there).

## Rotate the key

1. On the app's page → **Private keys** → **Generate a private key** (the old one keeps working
   until you delete it).
2. Put the new file with the same `wrangler secret put GITHUB_APP_PRIVATE_KEY` command as above,
   then `rm` the downloaded file.
3. Back on the app's page, **Delete** the old key.

Workspaces started after step 2 use the new key. A workspace that was running keeps its current
tokens until they expire (at most an hour), but its refresh grant was keyed by the old private
key, so it gets no fresh ones: wake or restart it (`POST /v1/workspaces/{id}/start` after a
stop) to give it new ones. If a key may have leaked, delete it on GitHub first: every token it
minted still expires within an hour.

## Notes

- A push that changes files under `.github/workflows/` needs the **Workflows** permission: see
  [CI files](#ci-files).
- To use repos of another account (for example a personal account), set **Where can this GitHub
  App be installed?** to **Any account** and install it there too. Each owner gets its own
  installation token. The person also connects a GitHub account that can push there (above).

## CI files

Each repository has a switch, **Settings** → **Repositories** in the app, that lets agents add
or change its CI files (`.github/workflows/`). It is on for every repository unless a Laelaps
owner or admin who is also an admin of the repository on GitHub turns it off (M1A-017e, `crates/hub/src/github/ci_files.rs`). Where it is on, the hub asks
GitHub for a token with `workflows: write` too; repositories turned off get a token minted apart,
without it.

A CI file runs on GitHub with that repository's saved keys (Actions secrets) in reach, unless a
key is in an environment limited to protected branches. The page says so next to the switches.

The app must have the **Workflows** permission for the switch to do anything. Until it does,
the hub asks for a token without it (it reads the installation's permissions first, and on a
`422` asks again without it), so the workspace still starts, notes the owner in
`github_app_gaps`, and the Repositories page names the owners that lack it. To add it:

1. On github.com: the **howlerops** org → **Settings** → **Developer settings** → **GitHub
   Apps** → the Laelaps app → **Edit** → **Permissions & events**.
2. **Repository permissions** → **Workflows**: **Read and write**; **Checks**, **Actions** and
   **Commit statuses**: **Read-only** ([CI results](#ci-results)) → **Save changes**.
3. Each installation then has to accept it: for the howlerops org, org **Settings** → **GitHub
   Apps** → the app → **Review request** → **Accept new permissions**; for an installation on
   a personal account, that account's **Settings** → **Applications** → **Installed GitHub
   Apps** → the app → **Review request**.

Workspaces started or woken after that get tokens with it; a running one gets it at its next
token refresh (within the hour).

Where a repository's switch is off, the workspace's owner can still allow one CI change from
the task page (M1A-017f): a push GitHub refused for a CI file shows **Allow and push**. The yes
holds for that workspace and repository for an hour (`ci_file_grants`); the outbound handler
then asks the hub for a token with `workflows` for that one push
(`/internal/workspaces/{id}/credentials/push`) and keeps nothing. It too needs the App's
Workflows permission.

## CI results

Every token also asks for read on **Checks**, **Actions** and **Commit statuses** (M1A-017g,
`CI_READ_PERMISSIONS` in `crates/hub/src/github/app.rs`), so an agent can read its own pull
request's check runs, Actions runs and commit statuses through `api.github.com/repos/<owner>/<repo>/…`
(the only API paths its token reaches). Each is asked for only where the installation has it,
and one that is missing never takes the others: an app with Workflows but without Checks still
gives Workflows. If GitHub's installation answer does not list its permissions, the hub asks
with all of them and, on a `422`, again without the CI reads, then without Workflows, then with
neither. The Repositories page names only a missing Workflows permission.
