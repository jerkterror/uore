#!/usr/bin/env bash
# Only the account capture contacts RPC. All actions use disposable LiteSVM keys.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/fork-accounts.sh
cargo build-sbf --tools-version v1.57 --features continuous --sbf-out-dir target/continuous -- --locked
cargo test --locked --features fork-tests --test lifecycle fork::continuous:: -- --ignored --nocapture
