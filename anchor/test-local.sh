#!/usr/bin/env bash
# Offline. No RPC, deployment, wallet or real transactions.
set -euo pipefail
cd "$(dirname "$0")"
export CARGO_NET_OFFLINE=true
export FORK_JSON="${FORK_JSON:-$PWD/target/fork/mainnet.json}"
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build-sbf --manifest-path programs/uore_epoch/Cargo.toml --tools-version v1.57 -- --locked
mkdir -p target/idl
anchor idl build -o target/idl/uore_epoch.json
if [[ ! -f "$FORK_JSON" ]]; then
    echo "Missing local account capture at $FORK_JSON. See anchor/README.md." >&2
    exit 1
fi
./check-native.sh
cargo test --locked --test fork -- --ignored --nocapture
