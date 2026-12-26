#!/usr/bin/env bash
# One read-only observation per run. No authority, credentials or transaction signing.
set -euo pipefail
cd "$(dirname "$0")"
case "${1:-}" in
  --refresh)
    workspace="$PWD"
    scratch="$(mktemp -d)"
    trap 'rm -rf -- "$scratch"' EXIT
    cd "$scratch"
    unset FORK_JSON
    source "$workspace/../scripts/fork-accounts.sh"
    cd "$workspace"
    ;;
  "") export FORK_JSON="${FORK_JSON:-$PWD/target/fork/mainnet.json}" ;;
  *) echo 'Use --refresh for a read-only RPC snapshot or set FORK_JSON for a local capture.' >&2; exit 2 ;;
esac
cargo test --offline --locked --test compatibility -- --ignored --nocapture
