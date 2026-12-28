#!/usr/bin/env bash
# Only --refresh contacts an RPC. All transactions run in a disposable local VM.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
refresh=false
lifecycle=false
for arg in "$@"; do
    case "$arg" in
        --refresh) refresh=true ;;
        --lifecycle) lifecycle=true ;;
        *) echo "Usage: $0 [--refresh] [--lifecycle]" >&2; exit 2 ;;
    esac
done
saved="$PWD/target/fork/native.json"
if "$refresh"; then
    mkdir -p "$(dirname "$saved")"
    tmp="$(mktemp "$saved.XXXXXXXX")"
    trap 'rm -f -- "$tmp"' EXIT
    # ORE program + ProgramData, mint, treasury, ATA, board, config,
    # Entropy and ORE Mint with ProgramData, Var, mint authority, fee collector.
    curl --fail --silent --show-error --retry 2 --max-time 45 \
        -H 'Content-Type: application/json' --data-binary @- \
        "${RPC_URL:-https://api.mainnet-beta.solana.com}" -o "$tmp" <<'JSON'
{"jsonrpc":"2.0","id":1,"method":"getMultipleAccounts","params":[[
    "oreV3EG1i9BEgiAJ8b177Z2S2rMarzak4NMv1kULvWv",
    "GXa6JV9AwsccP3hxvKFcZGp4w3MMtf7PJ6HYuTSyokfJ",
    "oreoU2P8bN6jkk3jbaiVxYnG1dCXcYxwhwyK9jSybcp",
    "45db2FSR4mcXdSVVZbKbwojU6uYDpMyhpEi7cC8nHaWG",
    "GwZS8yBuPPkPgY4uh7eEhHN5EEdpkf7EBZ1za6nuP3wF",
    "BrcSxdp1nXFzou1YyDnQJcPNBNHgoypZmTsyKBSLLXzi",
    "9c9X7aDRAF41faiDs94ELjT19UrGnn72wBW9hPsS4Awy",
    "3jSkUuYBoJzQPMEzTvkDFXCZUBksPamrVhrnHR9igu2X",
    "2Kvu78wApwvXQm8XQi9ESFb21AxZYWdXLJ4PgEzSk6uv",
    "mintzxW6Kckmeyh1h6Zfdj9QcYgCzhPSGiC8ChZ6fCx",
    "GdcxuJDHxLXGFqY6NH5YjwuBTjUpqMaQUZXFRcpjQCuh",
    "BWCaDY96Xe4WkFq1M7UiCCRcChsJ3p51L5KrGzhxgm2E",
    "BiN8KJqtGanTmHzgTyJA3ALwLaqygt5KzRydH7gX5rf4",
    "DyB4Kv6V613gp2LWQTq1dwDYHGKuUEoDHnCouGUtxFiX"
], {"encoding":"base64","commitment":"finalized"}]}
JSON
    export FORK_JSON="$tmp"
else
    file="${FORK_JSON:-$saved}"
    if [[ ! -s "$file" ]]; then
        echo "Missing native snapshot. Run $0 --refresh or set FORK_JSON." >&2
        exit 1
    fi
    export FORK_JSON="$(cd "$(dirname "$file")" && pwd)/$(basename "$file")"
fi
cargo test --locked -p uore-epoch --test compatibility -- --ignored --nocapture
if "$refresh"; then
    mv -- "$tmp" "$saved"
    export FORK_JSON="$saved"
fi
if "$lifecycle"; then
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
    mkdir -p "$CARGO_TARGET_DIR"
    CARGO_TARGET_DIR="$(cd "$CARGO_TARGET_DIR" && pwd)"
    cargo build-sbf --manifest-path programs/uore_epoch/Cargo.toml \
        --arch v3 --tools-version v1.57 --sbf-out-dir "$CARGO_TARGET_DIR/deploy" -- --locked
    export LIQUORE_PROGRAM="$CARGO_TARGET_DIR/deploy/uore_epoch.so"
    cargo test --locked -p liquore-native-tests --test lifecycle -- --ignored --nocapture
fi
