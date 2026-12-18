#!/usr/bin/env bash
# Deletes the preview environment's container application(s) (docs/ops/preview-env.md).
#
# `wrangler delete --env preview` removes the Worker and its Durable Object namespace but leaves
# its Durable Object-managed container application behind. The next `wrangler deploy --env
# preview` then stops with "Container application settings were not fully applied" (sandbox-spike
# runs 50345500751 and 50347329265). sandbox-spike.yml runs this before the deploy and after the
# delete. Only names that start with `sm-workspace-preview` are touched; production's
# application is `sm-workspace-...` without `preview`. Run from workers/workspace with
# CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID set. Fails if one is still there afterwards.
set -euo pipefail

list() {
  npx --no-install wrangler containers list --json \
    | jq -r '.[] | select(.name | startswith("sm-workspace-preview")) | "\(.id) \(.name)"'
}

list | while read -r id name; do
  echo "deleting container application $name"
  npx --no-install wrangler containers delete "$id" >/dev/null
done

left=$(list)
if [ -n "$left" ]; then
  echo "::error::preview container application still there: $(echo "$left" | cut -d' ' -f2- | tr '\n' ' ')"
  exit 1
fi
echo "no preview container application left"
