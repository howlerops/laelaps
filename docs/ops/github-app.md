# GitHub App for cloud workspaces (M6-001b)

Cloud workspaces clone, push and open pull requests with short-lived GitHub App installation
tokens. The hub never stores a GitHub token: at every start and wake the A2A Worker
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
tokens). No token is kept in D1, logs, the audit log or any answer.

A workspace uses the app when it is made with `"github": "github_app"` (client-api.md §5.18).

## What the A2A Worker needs

Both on the A2A Worker, environment `production` (`crates/a2a-worker/wrangler.toml`):

| Name | Kind | Value |
| --- | --- | --- |
| `GITHUB_APP_PRIVATE_KEY` | secret | the `.pem` file GitHub downloads, as is (`BEGIN RSA PRIVATE KEY`; `BEGIN PRIVATE KEY` works too) |
| `GITHUB_APP_ID` | secret | the app's numeric App ID |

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
4. **Callback URL**: leave empty. Turn **Request user authorization (OAuth) during installation**
   off. Leave **Device flow** off.
5. **Webhook**: turn **Active** off (no webhook URL or secret).
6. **Repository permissions**:
   - **Contents**: Read and write
   - **Pull requests**: Read and write
   - **Issues**: Read-only
   - **Metadata**: Read-only (set by GitHub)
   - everything else: No access. Organization and account permissions: none.
7. **Where can this GitHub App be installed?**: **Only on this account**.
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

- A push that changes files under `.github/workflows/` needs the **Workflows** permission, which
  the app does not ask for; GitHub refuses such a push.
- To use repos of another account (for example a personal account), set **Where can this GitHub
  App be installed?** to **Any account** and install it there too. Each owner gets its own
  installation token.
