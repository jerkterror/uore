#!/usr/bin/env bash
# One offline-capable run after the tools and dependencies are cached.
set -euo pipefail
cd "$(dirname "$0")/.."

z3="z3-solver==5.5.0.0"
uv run --no-project --with "$z3" python verification/arithmetic.py

log="$(mktemp)"
trap 'rm -f -- "$log"' EXIT
uv run --no-project --with "$z3" cargo kani -p uore-epoch --lib \
    --output-format terse --jobs "${KANI_JOBS:-2}" | tee "$log"

# Kani reports reachability separately. Fail if a harness or its witnesses
# disappeared from the run, even if all remaining assertions passed.
src=programs/uore_epoch/src/math/proofs.rs
awk -v proofs="$(grep -c '^#\[kani::proof\]' "$src")" \
    -v covers="$(grep -c 'kani::cover!' "$src")" '
    /VERIFICATION:- SUCCESSFUL/ { passed++ }
    /cover properties satisfied/ {
        sub(/^.*\*\* /, "")
        if ($1 != $3) failed = 1
        reached += $1
    }
    END {
        if (failed || !proofs || !covers || passed != proofs || reached != covers) {
            print "Missing proof results or unreachable coverage goals" > "/dev/stderr"
            exit 1
        }
        print passed " Rust proofs passed and " reached " coverage goals reached"
    }
' "$log"
