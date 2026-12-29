#!/bin/bash
set -euo pipefail

PLUS=",plus"
if [[ "${IS_BENCHER_PLUS:-}" == "false" ]]; then
    echo "Building without \`plus\` feature"
    PLUS=""
fi

PROFILE="--release"
if [[ "$(uname -m)" == "aarch64" ]]; then
    # `release` without `wasm-opt`, as bencher_valid's Cargo.toml sets it
    PROFILE="--profiling"
fi

wasm-pack build ../../lib/bencher_valid --target web "$PROFILE" "$@" --no-default-features --features "wasm$PLUS"

# wasm-pack copies over the LICENSE.md file
# https://github.com/rustwasm/wasm-pack/issues/407
rm -f ../../lib/LICENSE.md
