#!/usr/bin/env bash
# Read mainnet accounts once, then execute the uORE/ORE pool test in LiteSVM.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/fork-accounts.sh
cargo build-sbf --tools-version v1.57 -- --locked
cargo test --locked --features fork-tests --test lifecycle fork::classic_shares_in_raydium_cpmm -- --ignored --nocapture
