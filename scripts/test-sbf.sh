#!/usr/bin/env bash
# Run from anywhere. No validator, RPC endpoint, or funded keypair required.
set -euo pipefail
cd "$(dirname "$0")/.."

revision=0dcb5c73efff8aecffccbcdfbc04d59faafb671c
tools=v1.57
if [[ -z "${ORE_SO:-}" ]]; then
    work="$(mktemp -d)"
    trap 'rm -rf -- "$work"' EXIT
    git -C "$work" init -q
    git -C "$work" fetch --quiet --depth=1 https://github.com/regolith-labs/ore.git "$revision"
    git -C "$work" checkout -q --detach FETCH_HEAD
    [[ "$(git -C "$work" rev-parse HEAD)" == "$revision" ]]
    (
        cd "$work"
        cargo build-sbf --tools-version "$tools" --manifest-path program/Cargo.toml -- --locked
    )
    export ORE_SO="$work/target/deploy/ore.so"
fi

cargo build-sbf --tools-version "$tools" -- --locked
cargo test --locked -- --include-ignored "$@"
