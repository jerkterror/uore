//! Check the Rust rules that connect successive accounting states.
use super::*;

// The receipt formula is shared by SOL, principal and rewards. Scale real
// commitments by 2^27 so the two shares of a day are 3/8 and 5/8.
const LOT: u64 = 1 << 27;

fn receipt_for(day: &MiningEpoch, lots: u64) -> MiningReceipt {
    MiningReceipt {
        epoch_id: day.id,
        committed_sol: lots * LOT,
        ..Default::default()
    }
}

#[kani::proof]
fn early_refund_and_late_return_partition_the_budget() {
    let gross: u64 = kani::any();
    let returned: u64 = kani::any();
    let committed = 8 * LOT;
    kani::assume(gross > 0 && gross <= committed && returned <= gross);
    let mut day = MiningEpoch {
        id: 1,
        recovering: true,
        committed,
        deployed: u128::from(gross),
        remaining: committed - gross,
        ..Default::default()
    };
    let a = receipt_for(&day, 3);
    let b = receipt_for(&day, 5);
    let early = day.due(&a, day.remaining, 0).unwrap();
    day.refunded = early;
    let mut cash = committed - gross - early;
    day.check_custody(cash, 0).unwrap();

    // The late credit increases the cumulative pool, never the denominator.
    day.returned = u128::from(returned);
    day.remaining = add(day.remaining, returned).unwrap();
    cash += returned;
    let extra = day.due(&a, day.remaining, early).unwrap();
    let other = day.due(&b, day.remaining, 0).unwrap();
    assert_eq!(early + extra, day.remaining * 3 / 8);
    assert_eq!(other, day.remaining * 5 / 8);
    assert!(extra + other <= cash);
    let dust = cash - extra - other;
    assert!(dust < 2);
    day.refunded = early + extra + other;
    day.check_custody(dust, 0).unwrap();
    assert_eq!(committed, gross - returned + day.refunded + dust);
    kani::cover!(early > 0 && extra > 0 && dust == 1, "two refunds and dust");
    kani::cover!(gross == returned && dust == 0, "complete native return");
    kani::cover!(early > 0 && returned == 0 && extra == 0, "no return");
}

#[kani::proof]
fn no_new_claim_from_a_wrong_day_or_prior_overpayment() {
    let day = MiningEpoch {
        id: 11,
        committed: 8 * LOT,
        ..Default::default()
    };
    let mut r = receipt_for(&day, 3);
    r.epoch_id = kani::any();
    let paid: u64 = kani::any();
    let pool: u64 = kani::any();
    let right = (u128::from(pool) * 3 / 8) as u64;
    let result = day.due(&r, pool, paid);
    assert_eq!(result.is_ok(), r.epoch_id == day.id && paid <= right);
    if let Ok(due) = result {
        assert_eq!(due + paid, right);
        kani::cover!(paid > 0 && due > 0, "partially paid");
    }
    kani::cover!(r.epoch_id != day.id && paid == 0, "wrong day");
    kani::cover!(r.epoch_id == day.id && paid > right, "already overpaid");
}

#[kani::proof]
fn activating_a_weight_preserves_prior_members() {
    // Summarize the arbitrary prefix of the queue by its weight. Only the
    // prior tail is passed to activate. Its next pointer must be empty.
    let prefix: u64 = kani::any();
    let old: u64 = kani::any();
    let new: u64 = kani::any();
    kani::assume(old > 0 && prefix <= u64::MAX - old);
    let previous = prefix + old;
    kani::assume(new <= u64::MAX - previous);
    let mut p = Protocol {
        active_weight: previous,
        tail: 2,
        head: if prefix > 0 { 1 } else { 2 },
        head_expiry: TERM,
        remainder: kani::any(),
        index: kani::any(),
        funded: kani::any(),
        ..Default::default()
    };
    kani::assume(p.remainder < previous);
    let mut tail = MiningEpoch {
        id: 2,
        complete: true,
        weight: old,
        expires: TERM,
        ..Default::default()
    };
    let mut next = MiningEpoch {
        id: 3,
        weight: new,
        ..Default::default()
    };
    let (head, index, carry, funded) = (p.head, p.index, p.remainder, p.funded);
    let prior = (new > 0).then_some(&mut tail);
    p.activate(&mut next, prior, 1).unwrap();
    assert_eq!(p.active_weight, previous + new);
    assert_eq!(
        (p.index, p.funded, p.head, p.head_expiry),
        (index, funded, head, TERM)
    );
    assert!(next.complete);
    if new == 0 {
        assert!(next.rebate_finalized);
        assert_eq!((p.tail, tail.next, p.remainder), (2, 0, carry));
    } else {
        assert_eq!((p.tail, tail.next, tail.next_expiry), (3, 3, TERM + 1));
        assert_eq!(next.start_index, index);
        assert_eq!(p.remainder, 0);
    }
    kani::cover!(prefix > 0 && new > 0 && carry > 0, "append and clear carry");
    kani::cover!(
        new == 0 && carry > 0,
        "no weight leaves prior membership alone"
    );
}

#[kani::proof]
fn expiring_one_head_freezes_only_its_share() {
    let old: u64 = kani::any();
    let rest: u64 = kani::any();
    kani::assume(old > 0 && rest <= u64::MAX - old);
    let mut p = Protocol {
        head: 1,
        tail: if rest == 0 { 1 } else { 2 },
        head_expiry: TERM,
        active_weight: old + rest,
        cutoff_weight: kani::any(),
        index: kani::any(),
        funded: kani::any(),
        remainder: kani::any(),
        ..Default::default()
    };
    kani::assume(p.remainder < p.active_weight);
    kani::assume(p.cutoff_weight == 0 || p.cutoff_weight >= p.active_weight);
    let mut e = MiningEpoch {
        id: 1,
        complete: true,
        weight: old,
        expires: TERM,
        next: if rest == 0 { 0 } else { 2 },
        next_expiry: if rest == 0 { 0 } else { TERM + 1 },
        start_index: kani::any(),
        collected_rebate_shares: kani::any(),
        ..Default::default()
    };
    kani::assume(e.start_index <= p.index);
    let (start, paid) = (e.start_index, e.collected_rebate_shares);
    let (index, funded, cutoff) = (p.index, p.funded, p.cutoff_weight);
    p.expire(&mut e, TERM).unwrap();
    assert_eq!(p.active_weight, rest);
    assert_eq!(p.cutoff_weight, cutoff.max(old + rest));
    assert_eq!((p.index, p.funded, p.remainder), (index, funded, 0));
    assert_eq!((p.head, p.head_expiry), (e.next, e.next_expiry));
    assert_eq!(p.tail == 0, rest == 0);
    assert!(e.rebate_finalized);
    assert_eq!(
        (
            e.start_index,
            e.end_index,
            e.weight,
            e.collected_rebate_shares
        ),
        (start, index, old, paid)
    );
    kani::cover!(
        rest == 0 && cutoff > old,
        "last expiry after other expirations"
    );
    kani::cover!(rest > 0 && cutoff == 0, "first expiry with survivors");
}

#[kani::proof]
fn recovery_of_a_skipped_day_does_not_stop_later_service() {
    let active: bool = kani::any();
    let mut p = Protocol {
        committed_through: 4,
        recovery_through: 1,
        last_completed_epoch: if active { 1 } else { 3 },
        mining_epoch: if active { 3 } else { 0 },
        progress_at: kani::any(),
        ..Default::default()
    };
    let mut e = MiningEpoch {
        id: 2,
        committed: kani::any(),
        due_at: kani::any(),
        ..Default::default()
    };
    kani::assume(e.committed > 0 && e.due_at >= 0 && e.due_at <= i64::MAX - HALT);
    e.remaining = e.committed;
    let (budget, progress, mining) = (e.committed, p.progress_at, p.mining_epoch);
    let deadline = e.due_at + HALT;
    assert!(p.recover(&mut e, deadline - 1).is_err());
    p.recover(&mut e, deadline).unwrap();
    assert!(e.complete && e.recovering && e.rebate_finalized);
    assert_eq!((e.committed, e.remaining, e.refunded), (budget, budget, 0));
    assert_eq!(
        (p.recovery_through, p.progress_at, p.mining_epoch),
        (1, progress, mining)
    );
    assert!(p.recover(&mut e, deadline).is_err());
    kani::cover!(active && progress > e.due_at, "a later miner is live");
    kani::cover!(
        !active && budget > MIN_COMMITMENT,
        "later day already completed"
    );
}

#[kani::proof]
fn delayed_funding_counts_its_cutoff_once() {
    // 7 live weight units out of 10. A binding gain of 100 funds 10 raw
    // units; the next gain is limited by exposure (14), not the old cap.
    let prior: u64 = kani::any();
    let index: u128 = kani::any();
    let funded: u128 = kani::any();
    kani::assume(prior <= 900 && index <= u128::MAX - 4 * UNIT && funded <= u128::MAX - 22);
    let mut p = Protocol {
        recognized_refined: prior,
        index,
        funded,
        active_weight: 7,
        cutoff_weight: 10,
        head: 2,
        tail: 2,
        head_expiry: TERM,
        ..Default::default()
    };
    let mandatory = kani::any();
    let first = p
        .fund(1, 2 * FACTOR, prior + 100, 1000, 990, mandatory)
        .unwrap();
    assert_eq!((first, p.cutoff_weight), (10, 0));
    assert_eq!(p.recognized_refined, prior + 100);
    assert_eq!(p.factor, 2 * FACTOR);
    let second = p
        .fund(2, 4 * FACTOR, prior + 200, 1100, 1000, true)
        .unwrap();
    assert_eq!(second, 12);
    assert_eq!(p.funded, funded + 22);
    assert_eq!(p.index, index + 22 * UNIT / 7);
    assert_eq!(u128::from(p.remainder), 22 * UNIT % 7);
    kani::cover!(mandatory && index > 0, "settlement boundary");
    kani::cover!(!mandatory && funded > 0, "keeper observation");
}

#[kani::proof]
fn a_pending_expiry_blocks_recognition() {
    let mut p = Protocol {
        head: 1,
        head_expiry: TERM,
        tail: 1,
        active_weight: 3,
        index: kani::any(),
        funded: kani::any(),
        ..Default::default()
    };
    let (index, funded) = (p.index, p.funded);
    let now: i64 = kani::any();
    kani::assume(now >= TERM);
    assert!(p.fund(now, FACTOR, 100, 1000, 997, kani::any()).is_err());
    assert_eq!((p.index, p.funded), (index, funded));
    assert_eq!((p.factor, p.recognized_refined), (0, 0));
    kani::cover!(now == TERM, "exact deadline");
    kani::cover!(now > TERM, "late observation");
}

#[kani::proof]
fn admission_excludes_the_new_award_from_the_old_price() {
    use steel::Zeroable;
    // Price one blended vault at 4/3, including the native fee. A power of
    // two for old backing makes the floor tractable over a wide award range.
    const BACKING: u64 = 1 << 40;
    const SUPPLY: u64 = 3 * (BACKING / 4);
    let win: u64 = kani::any();
    kani::assume(win <= MAX_BACKING - BACKING);
    let old = 10 * RESERVE;
    let miner = Miner {
        ore_unrefined: old + win,
        ore_refined: BACKING - 9 * RESERVE,
        ..Miner::zeroed()
    };
    let treasury = Treasury {
        total_unrefined: miner.ore_unrefined + 1,
        total_refined: miner.ore_refined,
        ..Treasury::zeroed()
    };
    let a = liquore_accounting::admission(1, old, &miner, &treasury, SUPPLY).unwrap();
    assert_eq!((a.old_backing, a.won), (BACKING, win));
    assert_eq!(a.after.supply, SUPPLY + a.issued);
    let net = a.after.backing - BACKING;
    assert!(net <= win);
    assert_eq!(a.issued, net * 3 / 4);
    kani::cover!(win > 0 && a.issued == 0, "rounded to zero");
    kani::cover!(win == MAX_BACKING - BACKING && a.issued > 0, "large award");
}

#[kani::proof]
fn missed_first_deployment_has_a_fixed_recovery_deadline() {
    // A stopped board cannot mark the day due. Cover every offset of the
    // second mining day and all supported advance booking lengths.
    let offset: u64 = kani::any();
    let ahead: u64 = kani::any();
    let now: i64 = kani::any();
    kani::assume(offset < 1_100 && ahead > 0 && ahead <= 30);
    kani::assume(now >= 0 && now <= i64::MAX - 30 * 1_100 * 144 - HALT);
    let id = 2 + ahead;
    let round = 1 + 2 * 1_100 + offset;
    let mut p = Protocol {
        genesis: 1,
        locked: RESERVE,
        committed_through: 1,
        last_completed_epoch: 1,
        ..Default::default()
    };
    let mut e = MiningEpoch {
        id,
        ..Default::default()
    };
    p.record_commitment(&mut e, round, now, Pubkey::default())
        .unwrap();
    let due = now + ((ahead * 1_100 - offset) as i64) * 144;
    assert_eq!(e.due_at, due);
    assert_eq!(p.committed_through, id);
    // Commit transfers the funds separately. Recovery should work even
    // if the native board never advances after this booking.
    e.committed = MIN_COMMITMENT;
    e.remaining = e.committed;
    let at: i64 = kani::any();
    kani::assume(at >= now);
    let eligible = at >= due + 14 * 86_400;
    assert_eq!(p.recover(&mut e, at).is_ok(), eligible);
    assert_eq!(
        (e.complete, e.rebate_finalized, e.recovering),
        (eligible, eligible, eligible)
    );
    assert_eq!((e.remaining, e.refunded), (MIN_COMMITMENT, 0));
    assert_eq!(p.recovery_through, if eligible { id } else { 0 });
    kani::cover!(
        ahead == 30 && offset == 0 && at == due + HALT,
        "longest fallback"
    );
    kani::cover!(
        ahead == 1 && offset == 1_099 && at == due + HALT - 1,
        "shortest fallback"
    );
}
