# Sourced by local test runners from the repository root.
mkdir -p target/fork
if [[ -z "${FORK_JSON:-}" ]]; then
    export FORK_JSON="$PWD/target/fork/mainnet.json"
    # Raydium program, ProgramData, config #0 and fee receiver, then ORE
    # program, ProgramData, mint, treasury, treasury ATA, board and config.
    # Then Entropy and ORE Mint programs with ProgramData, entropy variable,
    # mint authority, and admin fee collector for round reset simulations.
    capture="$(mktemp target/fork/bank.XXXXXXXX)"
    curl --fail --silent --show-error --retry 3 --max-time 45 \
        -H 'Content-Type: application/json' --data-binary @- \
        "${RPC_URL:-https://api.mainnet-beta.solana.com}" -o "$capture" <<'JSON'
{"jsonrpc":"2.0","id":1,"method":"getMultipleAccounts","params":[[
    "CPMMoo8L3F4NbTegBCKVNunggL7H1ZpdTHKxQB5qKP1C",
    "DMawCQzbgNTmbzaESc7o6pvL1KAeetY8zA7jNpzntHhU",
    "D4FPEruKEHrG5TenZ2mpDGEfu1iUvTiqBxvpU8HLBvC2",
    "DNXgeM9EiiaAbaWvwjHj9fQQLAX5ZsfHyvmYUNRAdNC8",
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
    mv "$capture" "$FORK_JSON"
fi
