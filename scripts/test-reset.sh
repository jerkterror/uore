#!/usr/bin/env bash
# Read public fork accounts and run the one-round sponsor rehearsal in LiteSVM.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/fork-accounts.sh
cargo test --locked --features fork-tests --test lifecycle fork::reset:: -- --ignored --nocapture
