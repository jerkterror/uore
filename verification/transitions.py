"""Inductive accounting checks over mathematical integers.

These transitions model successful ledger updates. They do not authorize a
transaction or establish that an external transfer or a future crank occurs.
The Kani harnesses and local program tests check those connections separately.
"""

from dataclasses import dataclass, replace

from arithmetic import UNIT, amounts, prove
from z3 import And, ArithRef, Bool, BoolRef, If, Implies, Int, Ints, Not, Or


@dataclass(frozen=True)
class Budget:
    # Remaining includes amounts since refunded. Deployed includes pending.
    remaining: ArithRef | int
    deployed: ArithRef | int
    returned: ArithRef | int
    pending: ArithRef | int
    refunded: ArithRef | int
    bank: ArithRef | int
    recovering: BoolRef | bool
    complete: BoolRef | bool


def sol_budget():
    committed, extra, gross, credit, refund = Ints(
        "committed extra gross credit refund"
    )
    day = Budget(
        *Ints("remaining deployed returned pending refunded bank"),
        Bool("recovering"),
        Bool("complete"),
    )

    def valid(s):
        unpaid = s.remaining - s.refunded
        spent = s.deployed - s.returned - s.pending
        return And(
            s.pending >= 0,
            s.returned >= 0,
            spent >= 0,
            s.refunded >= 0,
            unpaid >= 0,
            committed == spent + s.pending + unpaid + s.refunded,
            s.bank == extra + unpaid,
            Implies(s.complete, s.pending == 0),
            Implies(s.refunded > 0, Or(s.recovering, s.complete)),
        )

    # Extra includes rent and any unaccounted gifts. A new gift increases
    # bank and extra equally. Neither is an input to a participant's share.
    initial = [committed > 0, extra >= 0]
    prove(
        "SOL starts covered at any frozen commitment total",
        initial,
        valid(Budget(committed, 0, 0, 0, 0, committed + extra, False, False)),
    )
    pre = [*initial, valid(day)]

    def open_for_mining(s):
        return And(Not(s.complete), Not(s.recovering), s.pending == 0)

    deploy = replace(
        day,
        deployed=day.deployed + gross,
        pending=gross,
        remaining=day.remaining - gross,
        bank=day.bank - gross,
    )
    prove(
        "deployment isolates one full pending exposure",
        [*pre, open_for_mining(day), gross > 0, gross <= day.remaining],
        valid(deploy),
        deploy.bank >= extra,
        deploy.pending > 0,
    )
    recover = replace(day, recovering=True, complete=day.deployed == 0)
    prove(
        "recovery preserves the pending round and locally available capital",
        [*pre, Not(day.complete), Not(day.recovering)],
        valid(recover),
        Implies(day.pending > 0, Not(recover.complete)),
        Not(open_for_mining(recover)),
    )
    settle = replace(
        day,
        pending=0,
        returned=day.returned + credit,
        remaining=day.remaining + credit,
        bank=day.bank + credit,
    )
    prove(
        "one settlement releases only verified returned SOL",
        [*pre, day.pending > 0, credit >= 0, credit <= day.pending],
        valid(settle),
        settle.pending == 0,
        Implies(day.recovering, Not(open_for_mining(settle))),
        settle.remaining - settle.refunded == day.remaining - day.refunded + credit,
    )
    prove(
        "completion freezes a resolved budget",
        [*pre, Not(day.complete), day.pending == 0],
        valid(replace(day, complete=True)),
    )
    payout = replace(day, refunded=day.refunded + refund, bank=day.bank - refund)
    prove(
        "any covered refund preserves rent, donations and remaining cash",
        [
            *pre,
            Or(day.complete, day.recovering),
            refund > 0,
            refund <= day.remaining - day.refunded,
        ],
        valid(payout),
        payout.bank >= extra,
        Not(open_for_mining(payout)),
    )


def proportional_claims():
    # This is the shared allocation law for refunds, principal and rewards.
    # With fixed receipt weights summing to T, repeated binary splits imply
    # total rights <= pool with less than one raw unit of dust per receipt.
    a, b, t, pool, previous = Ints("a b t pool previous")
    parts = [*amounts(a, b, t, pool), t > 0, a + b <= t]
    combined = pool * (a + b) / t
    separate = pool * a / t + pool * b / t
    prove(
        "each binary receipt split leaves zero or one unit of dust",
        parts,
        combined - separate >= 0,
        combined - separate <= 1,
        Implies(a + b == t, combined == pool),
    )

    right = pool * a / t
    before = previous * a / t
    prove(
        "paying before a late return never forfeits the later increase",
        [*parts, previous >= 0, previous <= pool],
        right >= before,
        right - before <= pool - previous,
        before + (right - before) == right,
    )
    # Other represents all the other claims on this pot, including any
    # already paid to now closed receipts. The split bound provides the
    # aggregate entitlement assumption. The order of claims is arbitrary.
    paid, other, sent = Ints("paid other sent")
    eligible = [
        *parts,
        0 <= paid,
        paid <= right,
        0 <= sent,
        sent <= other,
        right + other <= pool,
    ]
    cash = pool - paid - sent
    due = right - paid
    prove(
        "one collection leaves enough to pay everyone else",
        eligible,
        0 <= due,
        due <= cash,
        cash - due >= other - sent,
        right - (paid + due) == 0,
    )
    # A receipt closes only after completion, final reward weight removal
    # and full payment. Check independently against the floor inequalities,
    # including the case where a raw fee or reward rounds the right to zero.
    funds = Ints("refund_total principal_total rebate_total")
    prior = Ints("refund_paid principal_paid rebate_paid")
    complete, finalized = Bool("day_complete"), Bool("reward_finalized")
    closes = And(
        complete,
        finalized,
        *(value * a / t - paid == 0 for value, paid in zip(funds, prior)),
    )
    prove(
        "closure requires all three exact entitlements and finality",
        [*amounts(a, t, *funds, *prior), a > 0, a <= t],
        closes
        == And(
            complete,
            finalized,
            *(
                And(paid * t <= a * value, a * value < (paid + 1) * t)
                for value, paid in zip(funds, prior)
            ),
        ),
    )


def pooled_escrow():
    # Fold a list of receipts in any order. The prefix summarizes a proof,
    # not an on-chain operation. Each prior payment was made against a pool
    # no larger than today's. Closed receipts stay in the lifetime sums.
    pool, total, included, count, allocated, paid = Ints(
        "pool total included count allocated paid"
    )

    def accounted(included, count, allocated, paid):
        gap = pool * included - allocated * total
        return And(
            0 <= count,
            count <= included,
            included <= total,
            0 <= paid,
            paid <= allocated,
            0 <= gap,
            If(count == 0, And(included == 0, gap == 0), gap < count * total),
        )

    base = [*amounts(pool, total), total > 0]
    prove("an empty receipt prefix owes nothing", base, accounted(0, 0, 0, 0))
    prefix = [*base, accounted(included, count, allocated, paid)]
    amount, previous, sent = Ints("amount previous sent")
    right = pool * amount / total
    prove(
        "adding any receipt preserves coverage and the aggregate rounding bound",
        [
            *prefix,
            amount > 0,
            included + amount <= total,
            0 <= previous,
            previous <= pool,
            0 <= sent,
            sent <= previous * amount / total,
        ],
        accounted(included + amount, count + 1, allocated + right, paid + sent),
    )
    # Apply separately to a day's SOL, principal or funded rewards. The
    # global index proof bounds the sum of the reward pools by total funding.
    unclaimed = allocated - paid
    cash = pool - paid
    prove(
        "after any prior collections the escrow covers all remaining claims",
        [*prefix, included == total],
        0 <= unclaimed,
        unclaimed <= cash,
        0 <= cash - unclaimed,
        cash - unclaimed < count,
    )


def final_receipt():
    # A fully resolved receipt has three independent pots. Assume valid
    # signers, destinations, transaction inclusion, final indices and
    # working local transfers. No native ORE call is a prerequisite here.
    rights = Ints("sol principal reward")
    paid = Ints("paid_sol paid_principal paid_reward")
    cash = Ints("cash_sol cash_principal cash_reward")
    other = Ints("other_sol other_principal other_reward")
    # Cash excludes rent. Other includes every other unpaid receipt.
    pre = [*amounts(*rights, *paid, *cash, *other)]
    due = [r - p for r, p in zip(rights, paid)]
    for d, c, o in zip(due, cash, other):
        pre.extend([d >= 0, c >= d + o])

    def pending(unpaid):
        return sum(If(d > 0, 1, 0) for d in unpaid)

    # Each step delivers one complete unpaid balance. Users may combine
    # principal and rewards, which can only reduce the step count.
    moves = [And(d > 0, c >= d) for d, c in zip(due, cash)]
    rank = pending(due)
    prove(
        "a resolved receipt can close or has a funded collection available",
        pre,
        0 <= rank,
        rank <= 3,
        (rank == 0) == And(*(p == r for p, r in zip(paid, rights))),
        (rank > 0) == Or(*moves),
    )
    which = Int("leg")
    send = [If(which == i, d, 0) for i, d in enumerate(due)]
    remaining = [d - n for d, n in zip(due, send)]
    prove(
        "collecting any unpaid balance reduces remaining work and preserves every other claim",
        [*pre, Or(*(And(which == i, move) for i, move in enumerate(moves)))],
        pending(remaining) == rank - 1,
        *(0 <= d for d in remaining),
        *(p + n <= r for p, n, r in zip(paid, send, rights)),
        *(c - n >= o + d for c, n, o, d in zip(cash, send, other, remaining)),
    )


def reward_index():
    # O is the sum of weight * opening index for live days. X is the sum
    # of weight * (end - start) for frozen days, including closed accounts.
    # Both are ghost variables: neither needs to be stored on chain.
    w, opening, frozen, index, carry, funded = Ints("W O X I C F")

    def solvent(w, opening, frozen, index, carry, funded):
        earned = w * index - opening
        return And(
            w >= 0,
            index >= 0,
            opening >= 0,
            frozen >= 0,
            earned >= 0,
            carry >= 0,
            If(w == 0, carry == 0, carry < w),
            earned + frozen + carry <= funded * UNIT,
        )

    prove("empty index and queue start solvent", [], solvent(0, 0, 0, 0, 0, 0))
    pre = [solvent(w, opening, frozen, index, carry, funded)]
    new, start = Ints("weight start")
    prove(
        "activation grants no past earnings even when the index is nonzero",
        [*pre, new > 0],
        solvent(w + new, opening + new * index, frozen, index, 0, funded),
        (w + new) * index - (opening + new * index) == w * index - opening,
    )

    # Removing a real member leaves a sum of starts within the same bounds
    # for the other live members. This is where valid FIFO membership matters.
    rest = opening - new * start
    fixed = new * (index - start)
    prove(
        "expiry freezes the exiting weight without spending other rights",
        [
            *pre,
            new > 0,
            new <= w,
            start >= 0,
            start <= index,
            0 <= rest,
            rest <= (w - new) * index,
        ],
        solvent(w - new, rest, frozen + fixed, index, 0, funded),
        (w - new) * index - rest + frozen + fixed == w * index - opening + frozen,
    )

    # The index quotient and remainder identity is proved in arithmetic.py.
    issued, increase, residue = Ints("issued increase residue")
    prove(
        "one funding step covers every live and frozen day together",
        [
            *pre,
            w > 0,
            issued >= 0,
            increase >= 0,
            0 <= residue,
            residue < w,
            w * increase + residue == issued * UNIT + carry,
        ],
        solvent(w, opening, frozen, index + increase, residue, funded + issued),
    )

    # Each day floors only after applying its own start and end. Repeated
    # application of the two-part bound in arithmetic.py covers any partition.
    paid, rights = Ints("paid rights")
    prove(
        "collected and uncollected reward shares stay within funding",
        [
            *pre,
            0 <= paid,
            paid <= rights,
            rights * UNIT <= w * index - opening + frozen,
        ],
        funded - paid >= rights - paid,
        rights <= funded,
    )


def token_inventory():
    # Principal and rewards are separate ledgers. Donations from circulating
    # wallets are tracked as surplus even if they land in a pool account.
    supply, locked, principal, rewards, wallets, surplus = Ints(
        "supply locked principal rewards wallets surplus"
    )
    mined, funded, burned = Ints("mined funded burned")
    paid_p, paid_r = Ints("paid_p paid_r")
    reserve = 10**11

    def balanced(s, lock, p, r, users, gifts, m, f, burn, cp, cr):
        return And(
            *(v >= 0 for v in [s, lock, p, r, users, gifts, m, f, burn, cp, cr]),
            lock <= reserve,
            s == lock + p + r + users + gifts,
            s + burn == m + f,
            m == lock + p + cp,
            f == r + cr,
        )

    prove("zero supply starts with no liabilities", [], balanced(*([0] * 11)))
    pre = [
        balanced(
            supply,
            locked,
            principal,
            rewards,
            wallets,
            surplus,
            mined,
            funded,
            burned,
            paid_p,
            paid_r,
        )
    ]
    issue, reward, collect_p, collect_r, redeem, independent, donate = Ints(
        "issue reward collect_p collect_r redeem independent donate"
    )
    lock = If(issue <= reserve - locked, issue, reserve - locked)
    removed = redeem + independent
    new_users = wallets + collect_p + collect_r - removed - donate
    out = supply + issue + reward - removed
    # Independent nonnegative deltas include the single-action cases. User
    # transfers within the circulating set have zero aggregate effect.
    prove(
        "issuance, collection, transfers and burns conserve live supply",
        [
            *pre,
            *amounts(issue, reward, collect_p, collect_r, redeem, independent, donate),
            collect_p <= principal,
            collect_r <= rewards,
            removed + donate <= wallets,
        ],
        balanced(
            out,
            locked + lock,
            principal + issue - lock - collect_p,
            rewards + reward - collect_r,
            new_users,
            surplus + donate,
            mined + issue,
            funded + reward,
            burned + removed,
            paid_p + collect_p,
            paid_r + collect_r,
        ),
        out >= locked + lock,
        Implies(locked == reserve, out >= reserve),
        Implies(And(issue == 0, reward == 0, removed == 0), out == supply),
    )


def native_fee(q, global_u):
    return If(Or(q == 0, q == global_u), 0, If(q < 10, 1, q / 10))


def native_claim():
    # Quantities are native raw units after updating pending income and
    # before any subsequent fee redistribution. Use the actual portion
    # claimed. This also covers any conservative supported bps rounding.
    u, refined, total, take_u, take_r = Ints("u refined total take_u take_r")
    domain = [
        *amounts(u, refined, total, take_u, take_r),
        take_u <= u,
        u <= total,
        take_r <= refined,
    ]
    fee = native_fee(take_u, total)
    out = take_u + take_r - fee
    left_u, left_r = u - take_u, refined - take_r
    net = u + refined - native_fee(u, total)
    left_net = left_u + left_r - native_fee(left_u, total - take_u)
    prove(
        "native redemption accounts for gross ORE, output and fees exactly",
        domain,
        fee <= take_u,
        out >= 0,
        left_u + left_r + out + fee == u + refined,
        Implies(take_u == total, fee == 0),
    )
    # Net backing is a valuation. Two native fee floors need not equal one.
    change = left_net + out - net
    prove(
        "splitting an ordinary native claim changes net value by at most one raw unit",
        [*domain, u < total],
        -1 <= change,
        change <= 1,
    )
    prove(
        "the sole global holder's partial fee stays separate until redistributed",
        [*domain, u == total],
        change == -fee,
    )
    # Reversing the win also reduces global unrefined by the same amount.
    award = take_u
    new_net = net - (left_u + refined - native_fee(left_u, total - award))
    prove(
        "the incremental net backing for a win stays within the gross award",
        domain,
        0 <= new_net,
        new_net <= award,
        Implies(award == 0, new_net == 0),
    )


def redemption_bounds():
    # Analyze the live floor-portion rule, assuming that native arithmetic
    # and the claim succeed. B is redeemable backing before the claim.
    u, r, total, b = Ints("u r total b")
    d = 10_000
    domain = [*amounts(u, r, total), u <= total, 1 <= b, b <= d]
    x = u * b / d
    y = r * b / d
    before = u + r - native_fee(u, total)
    claim = x + y - native_fee(x, total)
    after = u - x + r - y - native_fee(u - x, total - x)
    prove(
        "ordinary payout stays below its requested fraction plus one raw unit",
        [*domain, u < total],
        d * claim < b * before + d,
    )
    prove(
        "ordinary remaining backing stays above its fraction less one raw unit",
        [*domain, u < total],
        d * after + d > (d - b) * before,
    )
    prove(
        "a sole global holder cannot extract more than its requested fraction",
        [*domain, u == total],
        d * claim <= b * before,
        d * after >= (d - b) * before,
    )
    # Translate the bounds from basis points to the actual burn fraction.
    backing, out, left, supply, burn = Ints("backing out left supply burn")
    prove(
        "the rounded-up burn protects surviving backing to within one raw unit",
        [
            1 <= b,
            b <= d,
            backing > 0,
            out > 0,
            left >= 0,
            supply > burn,
            burn * d >= supply * b,
            d * out < b * backing + d,
            d * left + d > (d - b) * backing,
        ],
        out * supply < burn * backing + supply,
        left * supply + supply > (supply - burn) * backing,
    )
    wallet = Int("wallet")
    maximum = wallet * d / supply
    used = (maximum * supply + d - 1) / d
    prove(
        "one maximum wallet-sized burn leaves less than one original basis point",
        [*amounts(wallet, supply), wallet < supply],
        0 <= maximum,
        maximum < d,
        0 <= used,
        used <= wallet,
        (wallet - used) * d < supply,
        (maximum + 1) * supply > wallet * d,
        (maximum == 0) == (wallet * d < supply),
    )


if __name__ == "__main__":
    sol_budget()
    proportional_claims()
    pooled_escrow()
    final_receipt()
    reward_index()
    token_inventory()
    native_claim()
    redemption_bounds()
