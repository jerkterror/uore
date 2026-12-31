"""Independent integer specifications for the Rust accounting rules.

Each proof asks for a counterexample. A timeout, unknown answer, empty input
domain, or counterexample fails the run. This file does not execute Rust.
"""

from z3 import And, If, Implies, Ints, Not, Solver, sat, unsat

U64 = 2**64 - 1
U128 = 2**128 - 1
FACTOR = 2**48
UNIT = 10**18


def prove(name, domain, *claims):
    solver = Solver()
    solver.set(timeout=15_000)
    solver.add(*domain)
    if solver.check() != sat:
        raise RuntimeError(f"{name} has an empty or undecidable domain")
    solver.add(Not(And(*claims)))
    result = solver.check()
    if result != unsat:
        detail = solver.model() if result == sat else solver.reason_unknown()
        raise RuntimeError(f"{name} failed ({result}) {detail}")
    print(f"PASS  {name}", flush=True)


def amounts(*xs):
    return [And(x >= 0, x <= U64) for x in xs]


def is_floor(q, n, d):
    # Independent of how the implementation divides the product.
    return And(d > 0, q * d <= n, n < (q + 1) * d)


def reward_limits():
    # programs/uore_epoch/src/math.rs: weight and reward_cap
    award, refined, after = Ints("award refined after")
    weight = award * refined / after
    prove(
        "full exposure cannot exceed the award",
        [*amounts(award, refined, after), after > 0, refined <= after],
        award * refined <= U128,
        is_floor(weight, award * refined, after),
        weight <= award,
        Implies(refined == 0, weight == 0),
    )

    gain, active, cutoff = Ints("gain active cutoff")
    ordinary = gain * 1_500 / 10_000
    prove(
        "ordinary 15% funding limit",
        amounts(gain),
        gain * 1_500 <= U128,
        is_floor(ordinary, 3 * gain, 20),
    )

    # Split the numerator as the Rust code does. Check against a single
    # floor over exact integers even when the naive product exceeds u128.
    n = gain * active
    d = 10_000 * cutoff
    whole = (n / d) * 1_500
    tail = (n % d) * 1_500
    limit = whole + tail / d
    delayed = [*amounts(gain, active, cutoff), active > 0, cutoff > active]
    prove(
        "missed expiry preserves the original denominator and floors once",
        delayed,
        is_floor(limit, 3 * gain * active, 20 * cutoff),
        0 <= limit,
        limit <= ordinary,
    )
    prove(
        "missed expiry fits the Rust intermediates",
        delayed,
        n <= U128,
        d > 0,
        d <= U128,
        whole <= U128,
        tail <= U128,
        limit <= U64,
    )


def funding():
    # Protocol::fund compares against a ceiling before multiplying the
    # full native factor delta by the active weight.
    w, delta, limit = Ints("weight delta limit")
    threshold = (limit * FACTOR + w - 1) / w
    q = If(delta >= threshold, limit, delta * w / FACTOR)
    target = delta * w / FACTOR
    prove(
        "factor comparison selects the smaller target without overflow",
        [*amounts(w, limit), w > 0, 0 <= delta, delta < 2**127],
        limit * FACTOR + w - 1 <= U128,
        Implies(delta < threshold, delta * w <= U128),
        q == If(target <= limit, target, limit),
        q >= 0,
        q <= U64,
    )

    b, s, q, g = Ints("backing supply allocation gain")
    domain = [*amounts(b, s, q, g), b > 0, s > 0, g <= b, 20 * q <= 3 * g]
    issued = q * s / (b - q)
    prove(
        "reward shares cost at most the allocation and retain at least 85% of gain",
        domain,
        q < b,
        q * s <= U128,
        issued * b <= q * (s + issued),
        (issued + 1) * b > q * (s + issued + 1),
        20 * b * s >= (20 * b - 3 * g) * (s + issued),
    )
    # This stronger result requires the stated NAV condition. The preceding
    # valuation inequality does not require the supply to fit after issuance.
    prove(
        "supply fits when pre-gain backing covers supply one for one",
        [*domain, s <= b - g],
        issued <= q,
        issued + s <= b,
    )


def cumulative_accounting():
    # Fixed membership during one interval. A change of members clears the
    # carry. No share value can be created by carrying the remainder.
    issued, active, carry = Ints("issued active carry")
    numerator = issued * UNIT + carry
    increase, residue = numerator / active, numerator % active
    prove(
        "index increment conserves funded shares and carry",
        [*amounts(issued, active, carry), carry < active],
        numerator <= U128,
        0 <= residue,
        residue < active,
        increase * active + residue == issued * UNIT + carry,
    )

    # L counts gross earned shares in index units, including closed periods.
    # With fixed membership, every active day accrues its weight times the
    # same index change. Entry starts at the current index and exit freezes
    # the index, so neither changes L. Both drop the old remainder.
    earned, funded = Ints("earned funded")
    next_earned = earned + active * increase
    prove(
        "funding and changes of membership preserve index solvency",
        [
            *amounts(issued, active, carry),
            carry < active,
            0 <= earned,
            earned + carry <= funded * UNIT,
            funded + issued <= U128,
        ],
        earned <= next_earned,
        next_earned + residue <= (funded + issued) * UNIT,
        next_earned <= (funded + issued) * UNIT,
        earned <= funded * UNIT,
    )
    # Combining two days gives the induction step for any number of days.
    left, right = Ints("left right")
    prove(
        "flooring per day cannot increase the sum of claims",
        [left >= 0, right >= 0],
        left / UNIT + right / UNIT <= (left + right) / UNIT,
    )

    w, diff = Ints("day_weight index_delta")
    whole = (diff / UNIT) * w
    frac = (diff % UNIT) * w
    shares = whole + frac / UNIT
    prove(
        "an epoch's split index calculation floors once",
        [*amounts(w), diff >= 0, diff <= U128],
        frac <= U128,
        is_floor(shares, diff * w, UNIT),
        Implies(shares <= U64, And(whole <= U128, whole + frac / UNIT <= U128)),
    )

    a, b, total, earlier, later, paid = Ints("a b total earlier later paid")
    before, after = a * earlier / total, a * later / total
    due = before - paid
    prove(
        "incremental collections equal one late collection",
        [
            *amounts(a, total, earlier, later, paid),
            total > 0,
            a <= total,
            earlier <= later,
            paid <= before,
        ],
        due >= 0,
        after >= before,
        paid + due + (after - before) == after,
        after <= later,
        a * later <= U128,
    )
    prove(
        "splitting a receipt cannot increase its allocation",
        [*amounts(a, b, later, total), total > 0, a + b <= total],
        a * later / total + b * later / total <= (a + b) * later / total,
    )


def pricing_and_budget():
    # crates/accounting/src/lib.rs: admission and Snapshot::quote
    old, added, s = Ints("old added supply")
    minted = added * s / old
    prove(
        "principal issuance preserves NAV with less than one share of rounding",
        [*amounts(old, added, s), old > 0, s > 0, old + added <= U64],
        added * s <= U128,
        old * (s + minted) <= (old + added) * s,
        (old + added) * s < old * (s + minted + 1),
    )
    bps, locked = Ints("bps locked")
    burn = (s * bps + 9_999) / 10_000
    prove(
        "native claim rounds the burn up and respects the reserve boundary",
        [*amounts(s, locked), s > 0, locked <= s, 1 <= bps, bps <= 10_000],
        s * bps + 9_999 <= U128,
        1 <= burn,
        burn <= s,
        (burn - 1) * 10_000 < s * bps,
        s * bps <= burn * 10_000,
        (s - burn >= locked) == (s * bps <= (s - locked) * 10_000),
    )

    vault, total, limit = Ints("vault total limit")
    allowed = vault * 10_000 < total * limit
    prove(
        "both ownership limits close at equality and at empty global supply",
        [*amounts(vault, total), vault <= total, (limit == 250) | (limit == 500)],
        vault * 10_000 <= U128,
        total * limit <= U128,
        allowed == If(limit == 250, vault * 40 < total, vault * 20 < total),
        Implies(total == 0, Not(allowed)),
    )

    budget, rounds = Ints("budget rounds")
    divisor = 100_000 + 10_504 * (rounds - 1)
    gross = (budget * 100_000 / divisor) / 25 * 25
    prove(
        "planned gross deployment is the largest affordable 25-tile multiple",
        [*amounts(budget), 1 <= rounds, rounds <= 1_100],
        budget * 100_000 <= U128,
        gross % 25 == 0,
        0 <= gross,
        gross <= budget,
        gross * divisor <= budget * 100_000,
        budget * 100_000 < (gross + 25) * divisor,
    )


if __name__ == "__main__":
    reward_limits()
    funding()
    cumulative_accounting()
    pricing_and_budget()
