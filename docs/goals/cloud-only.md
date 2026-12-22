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
4. **Work:** omp (in the image, M7-011a) runs the prompt. The model key is injected at the edge
   in the same way, so it never sits in the sandbox env or files. The workspace stays awake while
   a run or an approval is open (M1A-010). It is backed up after each turn (M1A-012) and sleeps
   when idle (M0-011). The next message wakes it (M1A-010b).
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
| 7 | M1A-012, M1A-011 | Checkpoints per turn; previews | none |
| 8 | M4-007b | Launch a task with the workspace: `POST /v1/workspaces` with a prompt starts the first task on its sandbox machine (done) | none |
| 9 | M7-012 | App screens: new workspace (multi-repo picker), lifecycle, checkpoints, files, preview, egress | none |

## GitHub access

Clone and push need a token for every chosen repo. It is held by the hub as an encrypted org
credential (M2-002) and injected by the outbound handler only for those repos' paths. The
sandbox never holds it. Two ways to get one:

- **GitHub App** (recommended): it is installed on the repos or the org. The hub mints a
  short-lived installation token per workspace, scoped to that workspace's repos, and the PRs
  show as the app's. Jacob creates the app once and saves its private key with the hub.
- **Fine-grained personal access token:** quicker to set up, but long-lived, and every PR shows
  as Jacob's. It is scoped to the repos in GitHub's settings.

The build goes up to the point where only the credential is missing, then waits for Jacob's
choice.
