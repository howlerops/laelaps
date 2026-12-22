# Goal: cloud-only tasks (start from the phone, end at a PR)

Set 2026-12-19 by Jacob: "Make it the next goal", then "We should allow for multi repo choices
too". The shape is Cursor's, Warp's or Grok's cloud agents. From the Laelaps app on a phone, pick
one or more GitHub repos and write a prompt. A workspace starts on Cloudflare with no computer of
yours involved, the agent works, and the result is one reviewable pull request per repo it
changed.

## The flow

1. **Pick:** the app's new-workspace screen takes a name, one or more repos (each with an
   optional branch or issue), a size and the extra hosts the work may reach.
2. **Create:** `POST /v1/workspaces` stores the workspace and admits it against the account's
   container limits (M4-002, done). The repo list is stored with it (M4-003, done). Its `task`
   (the prompt) becomes the first task of a thread on the workspace's sandbox machine once it
   starts, in the same call (M4-007b, done); a queued workspace launches it when it is started.
3. **Clone:** the sandbox starts with egress off. The outbound handler lets through github.com
   and api.github.com, plus the hosts asked for. It injects the GitHub token for the chosen repos
   only (M4-004; the create's `github` field binds it). The runner clones each repo into
   `/workspace/<repo>` (`<owner>-<repo>` when two share a name) on a branch `sm/<slug>`. A repo
   given with an issue seeds the first prompt from it (the runner's `~/.sm/repos/seed.md`). The
   runner holds the launch thread's first prompt until the clones are done (at most 10 minutes)
   and puts the seed before it, once (M4-007b, done).
4. **Work:** the task runs the unmodified Claude Code on your own Claude plan, Sprite-style
   (M4-008c, docs/ops/harness-login.md): make the workspace with `login_from` naming your
   signed-in workspace (signed in once in its terminal with `login`, then `setup-token`), and the
   Workspace Worker copies that one token file into the new sandbox before the task starts; the
   hub never sees it, and no model key is needed. Without `login_from`, omp (in the image,
   M7-011a) runs it on a model key injected at the edge (M4-004), so it never sits in the sandbox
   env or files. The workspace stays awake while a run or an approval is open (M1A-010). It is
   backed up after each turn (M1A-012) and sleeps when idle (M0-011). The next message wakes it
   (M1A-010b).
5. **Review:** when a run finishes successfully, the runner commits and pushes each repo whose
   tree changed and opens one draft PR per repo (M6-001, done); a repo that already has one is
   only pushed. The PRs' bodies name the task and link one another. Each new PR is a link of the
   task (`GET /v1/threads/{id}/links`) and sends one `pr_opened` push to the phone.

## Order of work

| # | Item | What | Needs from Jacob |
|---|---|---|---|
| 1 | M4-002 | Workspace create, size, egress list, admission | none (done) |
| 2 | M1A-010 | Awake during runs and approvals | none (done) |
| 3 | M4-004 | Outbound handler: allowlist, credential injection by host and path | none to build. Live check: the model key (M0-020) and a yes for the container time of the key test (M0-013) |
| 4 | M1A-010b | Wake on the next message | none |
| 5 | M4-003 | Workspace from repos: a list of `{repo, branch?, issue?}`, one clone each | GitHub access to the chosen repos (below) |
| 6 | M6-001 | Push and open one PR per changed repo (done) | same |
| 6b | M6-001b | GitHub App access: short-lived installation tokens per workspace's repos, refreshed before they expire (done) | create the app and set its two secrets (docs/ops/github-app.md) |
| 7 | M1A-012, M1A-011 | Checkpoints per turn; previews | none |
| 8 | M4-007b | Launch a task with the workspace: `POST /v1/workspaces` with a prompt starts the first task on its sandbox machine (done) | none |
| 8b | M4-008b | Sign in to Claude Code in the workspace terminal with your own subscription (no model key); the token stays in the workspace (done; live sign-in to run) | a real sign-in from the phone once the app has the terminal screen |
| 8c | M4-008c | Tasks run Claude Code on your own sign-in; new workspaces copy it from your signed-in workspace (`login_from`), Sprite-style (built; live runs to do) | the sign-in and `setup-token` in one workspace, then a yes for the live test plan in docs/ops/harness-login.md |
| 9a | M7-012a | App screens, first slice: the workspaces list, new workspace (multi-repo, task, "Use my Claude sign-in from", the queue on 429), a workspace's page (Start, Archive, the task and its PRs) and a line-by-line terminal for Claude Code's sign-in (done; stub hub only) | the first real sign-in from the phone |
| 9b | M4-009a | oh-my-pi, Codex and Teumi as first-class agents: each signs in once with your ChatGPT account in a workspace's terminal (`@openai` egress), keeps it across sleep, and runs tasks there; new workspaces made with `login_from` borrow it (M4-009b) (docs/ops/agents-in-workspaces.md; built, live sign-ins to do) | a real sign-in per agent from the phone |
| 9c | M4-009b | New workspaces borrow the source's ChatGPT sign-in: copies hold a placeholder, never the refresh token, and the source's Workspace DO is the single refresher behind the edge (docs/ops/agents-in-workspaces.md, "Borrowing a ChatGPT sign-in"; built) | the two-copies-past-a-refresh live test |
| 9 | M7-012 | App screens: the rest (size and extra egress on create, checkpoints, files, preview, credentials, a full terminal) | none |

## GitHub access

Clone, push and pull requests need a token for every chosen repo, injected by the outbound
handler only for those repos' paths. The sandbox never holds it. Jacob chose the **GitHub App**
(2026-12-20), built in M6-001b:

- A workspace made with `"github": "github_app"` gets bindings of source `github_app` for its
  repos. At every start and wake the A2A Worker signs an app JWT (RS256, WebCrypto), finds the
  app's installation for each repo owner and mints one installation token per owner, for
  exactly that owner's chosen repos, with `contents: write`, `pull_requests: write`,
  `issues: read`, `metadata: read`. PRs show as the app's.
- Tokens last an hour. The Workspace Worker's outbound handler asks the A2A Worker for fresh ones
  5 minutes before they run out (`POST /internal/workspaces/{id}/credentials/refresh`, over a new
  `A2A` service binding the sandbox cannot reach), with a refresh grant that holds only for the
  workspace's current sandbox credential (until its next start, wake or stop, at most 12 hours).
- Nothing is stored: no token in D1, logs, the audit log or any answer.
- The app is configured on the A2A Worker: secret `GITHUB_APP_PRIVATE_KEY` (the `.pem` as
  GitHub gives it) and `GITHUB_APP_ID`. Owner steps: docs/ops/github-app.md.

A fine-grained personal access token still works as an org credential
(`"github": "org_credential:<name>"`), but it is long-lived and every PR shows as its owner's.

Live check still to do: create the app, set the two values, and start a workspace on a real
repo.
