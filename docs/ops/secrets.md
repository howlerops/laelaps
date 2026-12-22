# Org credentials and the master key

The hub keeps each org's service credentials (GitHub tokens, bring-your-own agent API keys,
Cloudflare Access service tokens, Cloudflare deploy tokens for promotion) in the D1 table
`org_secrets`, envelope-encrypted. The API is in docs/specs/client-api.md §5.12; the code is
`crates/hub/src/secrets/`.

## How a value is stored

- Each row has its own random 256-bit data key. The value is sealed with AES-256-GCM under that
  key, with the org, the credential name and its version as associated data, so a ciphertext
  copied to another row does not open.
- The data key is itself sealed with AES-256-GCM under the master key (associated data: the
  master key's id and the same row identity). D1 holds `key_id`, `wrapped_key` and
  `ciphertext`, never the value or the data key.
- `key_id` is the first 8 bytes of the master key's SHA-256, in hex. It names which master key
  wrapped a row, so a rotation can find the rows still on the old key.
- A model key is never in D1. Its row has `kind = model_key` and `secret_ref`, the name of a
  Cloudflare Secrets Store secret; the key stays in the Secrets Store.
- The audit log records `org_secret.set`, `org_secret.test` and `org_secret.delete` with the
  kind and version, never the value. `tests/org_settings.rs` scans the local D1 files for the
  token text after a set and a rotation and finds none.

## Where the master key comes from

In this order:

1. A Secrets Store binding `MASTER_KEY_STORE` (production). The binding is commented out in
   `crates/hub/wrangler.toml` under `[env.production]`; it needs the account's store id.
2. A Worker secret `MASTER_KEY` (`wrangler secret put MASTER_KEY --env production`), or a
   `--var` in local runs (`scripts/hub-test.sh` makes a random one per run).

The value is 32 random bytes, as base64 or as 64 hex digits:

```sh
head -c 32 /dev/urandom | base64
```

Without a master key the hub still runs; the credential routes that seal or open a value answer
503 `not_configured`, and listing still works.

Keep a copy of the master key outside Cloudflare (a password manager). Without it the rows in
`org_secrets` cannot be opened, and a D1 restore (docs/ops/dr.md) brings back rows that only that
key opens.

## Set the master key from CI

`.github/workflows/master-key.yml` makes a new key and sets it as `MASTER_KEY` on the hub and
the A2A Worker (`sm-hub-a2a-production`, which decrypts org credentials for workspace starts).
Run it by hand once (Actions → master-key → Run workflow, `confirm` = `replace-master-key`).
It is not part of any deploy, so a deploy never makes a new key.

It stops before making a key if the A2A Worker already has `MASTER_KEY` (so a second run never
replaces a live key) or if D1 holds a sealed org credential or a trigger (their values would
become unreadable). The key is masked in the log, piped straight to `wrangler secret put`, and
kept nowhere else, so nobody holds a copy. That costs nothing while nothing is sealed; once
values are stored, change the key only by the rotation below.

## Rotate the master key

1. Make a new key (above). Note its id: the first 16 hex digits of `sha256` of the 32 key bytes.
2. Set the old key as `MASTER_KEY_PREVIOUS` and the new one as `MASTER_KEY`:

   ```sh
   wrangler secret put MASTER_KEY_PREVIOUS --env production   # paste the old key
   wrangler secret put MASTER_KEY --env production            # paste the new key
   ```

   With a Secrets Store binding, put the new key in the store and the old one in
   `MASTER_KEY_PREVIOUS`.
3. Reads keep working at once: a row opens with whichever of the two keys wrapped it. New sets
   use the new key.
4. The hourly cron re-wraps up to 200 rows per run onto the new key. The values and their data
   keys do not change; only `wrapped_key` and `key_id` do. Check progress:

   ```sh
   wrangler d1 execute DB --env production --remote \
     --command "SELECT count(*) FROM org_secrets WHERE ciphertext IS NOT NULL AND key_id <> '<new id>'"
   ```

5. When the count is 0, delete the previous key:

   ```sh
   wrangler secret delete MASTER_KEY_PREVIOUS --env production
   ```

Do not drop `MASTER_KEY_PREVIOUS` before step 5: rows still on the old key would then fail to
open (`POST /v1/secrets/{name}/test` reports it).

## Rotate one credential

`PUT /v1/secrets/{name}` with the new value. The version goes up, the row gets a new data key,
and the last test result clears. Then `POST /v1/secrets/{name}/test`. Revoke the old token at
its provider (GitHub, Cloudflare) yourself; the hub does not.

## If the master key leaks

Rotate it as above at once, then rotate every credential in every org (each `PUT` gets a new data
key), and revoke the old tokens at their providers. Re-wrapping alone is not enough: whoever had
the old key and a copy of D1 can open the old data keys.
