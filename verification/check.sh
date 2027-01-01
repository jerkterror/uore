#!/usr/bin/env bash
# One offline-capable run after the tools and dependencies are cached.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ $# == 1 && $1 == --lifecycle ]]; then
    # Use only an existing snapshot. Fail early if the native pin has moved.
    ./scripts/check-native.sh --lifecycle
elif [[ $# != 0 ]]; then
    echo "Usage: $0 [--lifecycle]" >&2
    exit 2
fi

z3="z3-solver==5.5.0.0"
for model in arithmetic transitions; do
    uv run --no-project --with "$z3" python -B "verification/$model.py"
done

log="$(mktemp)"
trap 'rm -f -- "$log"' EXIT
# The Anchor receipt harness deserializes accounts larger than 64 bytes.
# Tracking their fields separately keeps the bound of 33 for Pubkey
# comparisons practical, with all default safety checks left in place.
uv run --no-project --with "$z3" cargo kani -p uore-epoch --lib \
    --output-format terse --jobs "${KANI_JOBS:-2}" \
    -Z unstable-options --cbmc-args --max-field-sensitivity-array-size 512 | tee "$log"

# Kani reports reachability separately. Fail if a harness or its witnesses
# disappeared from the run, even if all remaining assertions passed.
src=programs/uore_epoch/src/math
awk '
    FILENAME ~ /[.]rs$/ {
        if (/^#\[kani::proof\]/) {
            proofs++
            pending = 1
        }
        if (pending && /^fn /) {
            name = $2
            sub(/\(.*/, "", name)
            if (name in expected) failed = 1
            expected[name] = 1
            pending = 0
        }
        if (/kani::cover!/) covers++
        next
    }
    /Checking harness / {
        sub(/^.*::/, "")
        sub(/[.]+$/, "")
        if (!($0 in expected)) failed = 1
        delete expected[$0]
    }
    /VERIFICATION:- SUCCESSFUL/ { passed++ }
    /cover properties satisfied/ {
        sub(/^.*\*\* /, "")
        if ($1 != $3) failed = 1
        reached += $1
    }
    END {
        for (name in expected) {
            print "Missing harness " name > "/dev/stderr"
            failed = 1
        }
        if (pending || failed || !proofs || !covers || passed != proofs || reached != covers) {
            print "Missing proof results or unreachable coverage goals" > "/dev/stderr"
            exit 1
        }
        print passed " Rust proofs passed and " reached " coverage goals reached"
    }
' "$src/proofs.rs" "$src"/proofs/*.rs "$log"
