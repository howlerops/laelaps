# Workspace credentials (M4-004)

A cloud workspace's keys (the model key, a GitHub token) never enter its sandbox. The Workspace
DO's outbound handler (`workers/workspace/src/outbound.ts`, the `Egress` entrypoint) adds them to
the sandbox's HTTPS requests at the edge, by host and path. The API is in
docs/specs/client-api.md §5.18 ("Credential bindings").

## How a credential reaches a request

1. An admin binds it: `PUT /v1/workspaces/{id}/credentials/{binding}` with the host, path
   prefixes, header and `source` (an org credential, or a Secrets Store secret by name). D1
   `workspace_credentials` (migration 0038) keeps the binding, never the value. Claude's sign-in
   hosts (`claude.ai`, `claude.com`, `platform.claude.com`, `console.anthropic.com`,
   `sso.claude.com`) cannot be bound: a person's own sign-in to Claude Code goes there with its
   own headers (M4-008b, docs/ops/harness-login.md).
2. Each start and wake, the hub (the A2A Worker, which serves the workspace routes) resolves
   the bindings: it decrypts org credentials with the master key and keeps Secrets Store
   secrets as names. It sends them in `StartRequest.credentials` / `WakeRequest.credentials`.
3. The Workspace DO registers, before the container starts: `hub.internal` (HTTP, to the hub),
   the backup gateway, then `interceptOutboundHttps("*")` and `interceptAllOutboundHttp()` to
   the `Egress` entrypoint, whose props carry the allowlist (`egress` plus every bound host) and
   the rules. Props live in the runtime; the container never sees them. The DO never stores,
   logs or returns the rules.
4. The handler checks the request's own host and scheme, refuses and logs hosts not allowed,
   drops the sandbox's own auth headers on bound hosts, refuses GitHub admin paths, sets the
   header over HTTPS on a matching path, and fetches with `redirect: "manual"`.

A workspace with no `egress` list and no bindings (the bare `/runner` route) keeps egress fully
off: only `hub.internal` resolves, as before M4-004.

A binding's `source` may also be `github_app` (M6-001b): the A2A Worker mints a GitHub App
installation token per repo owner at each start and wake, and the outbound handler refreshes it
before it expires over its `A2A` service binding. Setup and owner steps: docs/ops/github-app.md.

After a Durable Object eviction or a container restart the intercepts and their props are gone
with the container. Nothing to restore: the next start or wake resolves the bindings again. A
binding added or removed while the workspace runs takes effect at its next start or wake.

## Setup (operator)

- **Master key on the A2A Worker.** Org credentials are decrypted by the A2A Worker, so it needs
  the same master key as the hub: `npx wrangler secret put MASTER_KEY --env production` in
  `crates/a2a-worker` (Worker `sm-hub-a2a-production`), with the hub's value. Without it a start
  of a workspace bound to an org credential fails with `503 not_configured` (Secrets Store
  bindings need no master key).
- **Secrets Store secrets.** A binding per secret is static Worker config, so each secret a
  workspace may name needs a `secrets_store_secrets` entry in `workers/workspace/wrangler.jsonc`
  (`env.production`) named `SS_` plus the secret's name with `-` as `_`:

  ```jsonc
  "secrets_store_secrets": [
    { "binding": "SS_ANTHROPIC_API_KEY", "store_id": "<store id>", "secret_name": "ANTHROPIC_API_KEY" }
  ]
  ```

  A rule whose secret has no binding answers the sandbox `503` and logs
  `credential_unavailable`. Org credentials need no Worker config.
- **CA trust.** Intercepted HTTPS is signed by the runtime's CA at
  `/etc/cloudflare/certs/cloudflare-containers-ca.crt`. With the outbound handler on, the DO
  adds `SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`, `GIT_SSL_CAINFO`, `CURL_CA_BUNDLE` and
  `REQUESTS_CA_BUNDLE` pointing at it to the container's env; the runner hands its env to the
  harness (`sudo -E`).
  The runner's own HTTPS clients add the same file as a root: the GitHub calls
  (`sidecar::repo::GithubIssues`) and, since M1A-017a, the fetch of a task's attachments
  (`sidecar::bridge::files`, `FilePolicy::ca_file`, from `SSL_CERT_FILE`).

## The model key and the `claude` agent (M1A-017a)

The `claude` agent (`claude-agent-acp`, the ACP adapter on the Agent SDK) runs only on a model
key bound at the edge, never on a Claude sign-in. In a cloud workspace the runner starts it with
`ANTHROPIC_API_KEY` set to the placeholder `sm-placeholder-injected-by-outbound-handler`
(`claude_code::KEY_PLACEHOLDER`, the one the `claude-code` harness uses when it has no sign-in),
`DISABLE_AUTOUPDATER=1`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`, `CLAUDE_CONFIG_DIR` the
driven config dir `/home/harness/.config/laelaps/claude-driven` and `CLAUDE_CODE_OAUTH_TOKEN`
removed (`harness::sandbox_env`, `harness::spawn_command_in`). The placeholder is set on the
agent's process only, never in the container's env (where `keyShaped` would refuse a
`*_API_KEY` that is not a placeholder). On `api.anthropic.com` the outbound handler drops the
request's own `x-api-key` and sets the bound one, so a workspace needs an `x-api-key` binding on
`api.anthropic.com` (`/v1/*`) for this agent; without one its model calls fail. Its sessions
are in the driven config dir, which is in the sleep backup (`SLEEP_DIRS`) and never in a
checkpoint or a copied login.

## Logs

The handler writes one JSON line per refusal or injection to the Workspace Worker's logs, never
a value, header or query string: `{"event":"egress_denied","workspace","method","host","path",
"reason"}` with `reason` one of `host`, `scheme`, `admin_path`, `path` (an escaped `/` or `\` in
a path that would get a credential), `credential_unavailable`; and
`{"event":"egress_credential",...,"binding"}` for each request a credential was added to.

## Not yet verified live

The intercept order and the `*` catch-alls run only on deployed containers. The leader-run check
(`cargo run -p cli -- e2e credentials --env preview`, M4-004's last acceptance line) has to
confirm that `hub.internal`, the backup gateway and a model call with the injected key all work
on the preview environment.
