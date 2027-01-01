#!/bin/bash
set -euo pipefail

# Uploads the build as a new version of its Worker, and gives all traffic to that version.
# `wrangler deploy` does this too, but it also writes the custom domain,
# which the tokens in CI have no permission for.
# The arguments go to both commands: `--env dev`, or `--env ""` for production.

WRANGLER_OUTPUT_FILE_PATH="$(mktemp)"
export WRANGLER_OUTPUT_FILE_PATH

npx wrangler versions upload "$@"

# Wrangler also ends well when it uploads nothing, and the ID is then null.
VERSION_ID="$(jq --raw-output 'select(.type == "version-upload") | .version_id // empty' "$WRANGLER_OUTPUT_FILE_PATH")"
if [[ -z "$VERSION_ID" ]]; then
    echo "::error::Wrangler named no version that it uploaded, so nothing was deployed"
    exit 1
fi

npx wrangler versions deploy "$VERSION_ID@100%" "$@" --yes
