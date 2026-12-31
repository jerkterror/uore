//! Kani harnesses for the actual pool accounting methods.
use super::*;

#[kani::proof]
fn custody_covers_exactly_unpaid_sol() {
    let e = MiningEpoch {
        deployed: kani::any(),
        returned: kani::any(),
        committed: kani::any(),
        remaining: kani::any(),
        refunded: kani::any(),
        ..Default::default()
    };
    let balance = kani::any();
    let rent = kani::any();
    let valid = e.returned <= e.deployed
        && e.remaining <= e.committed
        && e.refunded <= e.remaining
        && e.deployed - e.returned == u128::from(e.committed - e.remaining)
        && u128::from(balance) >= u128::from(rent) + u128::from(e.remaining - e.refunded);
    let accepted = e.check_custody(balance, rent).is_ok();
    kani::cover!(
        accepted && e.refunded > 0 && e.returned > 0,
        "funded after partial refund"
    );
    kani::cover!(!accepted && e.remaining > 0, "invalid budget");
    assert_eq!(valid, accepted);
}

#[kani::proof]
#[kani::solver(z3)]
fn ordinary_funding_limit() {
    let gain: u64 = kani::any();
    let active: u64 = kani::any();
    kani::assume(active > 0);
    let cap = reward_cap(gain, active, 0);
    // The eligible amount is independent of the size of the active set.
    assert_eq!(cap, u128::from(gain) * 1_500 / 10_000);
    kani::cover!(gain == u64::MAX && active == u64::MAX, "full range");
}

#[kani::proof]
fn surviving_share_floors_once_small_domain() {
    let gain = u64::from(kani::any::<u8>());
    let active = u64::from(kani::any::<u8>() & 15);
    let cutoff = u64::from(kani::any::<u8>() & 15);
    kani::assume(active > 0 && active < cutoff);
    let cap = reward_cap(gain, active, cutoff);
    let num = 3 * u128::from(gain) * u128::from(active);
    let den = 20 * u128::from(cutoff);
    assert!(cap * den <= num && num < (cap + 1) * den);
    kani::cover!(
        gain == 9 && active == 3 && cutoff == 4 && cap == 1,
        "double-floor boundary"
    );
}

#[kani::proof]
fn reserve_and_principal_conserve_issuance() {
    let mut p = Protocol {
        locked: kani::any(),
        ..Default::default()
    };
    let mut e = MiningEpoch {
        outstanding: kani::any(),
        locked: kani::any(),
        principal: kani::any(),
        ..Default::default()
    };
    let issued: u64 = kani::any();
    let (locked, day_locked, principal) = (p.locked, e.locked, e.principal);
    // A single day cannot own more of the permanent reserve than the pool.
    kani::assume(day_locked <= locked && locked <= RESERVE);
    let need = RESERVE - locked;
    let distributable = issued.saturating_sub(need);
    let result = p.split_principal(&mut e, issued);
    let exclusive = issued == 0 || need == 0 || e.outstanding == 1;
    assert_eq!(
        result.is_ok(),
        exclusive && distributable <= u64::MAX - principal
    );
    if let Ok(added) = result {
        kani::cover!(
            added > 0 && distributable > 0,
            "one award funds both accounts"
        );
        kani::cover!(locked == RESERVE && issued > 0, "post-bootstrap issuance");
        assert!(p.locked <= RESERVE && p.locked >= locked);
        assert_eq!(p.locked - locked, added);
        assert_eq!(e.locked - day_locked, added);
        assert_eq!(e.principal - principal, distributable);
        assert_eq!(added + distributable, issued);
    }
}

#[kani::proof]
fn two_expiries_keep_the_original_cutoff() {
    let mut p = Protocol {
        index: kani::any(),
        ..Default::default()
    };
    let mut old = MiningEpoch {
        id: 1,
        weight: kani::any(),
        ..Default::default()
    };
    let mut live = MiningEpoch {
        id: 2,
        weight: kani::any(),
        ..Default::default()
    };
    kani::assume(old.weight > 0 && live.weight > 0 && old.weight <= u64::MAX - live.weight);
    let now: i64 = kani::any();
    kani::assume(now >= 0 && now <= i64::MAX - TERM - 1);
    p.activate(&mut old, None, now).unwrap();
    assert_eq!(old.expires, now + 180 * 86_400);
    assert_eq!(old.start_index, p.index);
    let intermediate: u128 = kani::any();
    kani::assume(intermediate >= p.index);
    p.index = intermediate;
    p.activate(&mut live, Some(&mut old), now + 1).unwrap();
    assert_eq!(live.start_index, intermediate);
    let end: u128 = kani::any();
    kani::assume(end >= intermediate);
    p.index = end;
    let first = old.expires;
    assert!(p.expire(&mut old, first - 1).is_err());
    assert!(p.expire(&mut live, first + 1).is_err());
    assert!(p.ready(first).is_err());
    p.expire(&mut old, first).unwrap();
    assert_eq!(old.end_index, end);
    assert!(old.rebate_finalized);
    assert_eq!(p.active_weight, live.weight);
    assert_eq!(p.cutoff_weight, old.weight + live.weight);
    assert!(p.ready(first).is_ok());
    assert!(p.expire(&mut old, first).is_err());
    assert!(p.ready(first + 1).is_err());
    // A second expiry with no intervening observation must keep the first denominator.
    p.expire(&mut live, first + 1).unwrap();
    assert_eq!(p.cutoff_weight, old.weight + live.weight);
    assert_eq!((p.head, p.tail, p.active_weight), (0, 0, 0));
    assert_eq!(old.end_index, end);
    kani::cover!(
        old.start_index < intermediate && intermediate < end,
        "two funded periods"
    );
}

#[kani::proof]
fn redemption_checks_wallet_limits() {
    let s = Snapshot {
        supply: kani::any(),
        slot: kani::any(),
        unrefined: kani::any(),
        global_unrefined: kani::any(),
        refined: kani::any(),
        backing: kani::any(),
        ..Default::default()
    };
    let r = Redemption {
        bps: kani::any(),
        expiry_slot: kani::any(),
        max_shares_in: kani::any(),
        min_ore_out: kani::any(),
    };
    let balance: u64 = kani::any();
    if let Ok(q) = s.check_burn(r, balance) {
        kani::cover!(r.bps == 1 && q.shares_in > 0, "one basis point accepted");
        kani::cover!(r.bps == 10_000, "full quote accepted before reserve check");
        assert!(s.slot <= r.expiry_slot);
        assert!((1..=10_000).contains(&r.bps));
        assert!(q.shares_in <= balance && q.shares_in <= r.max_shares_in);
        assert!(q.ore_out > 0 && q.fee <= q.unrefined);
        assert!(r.bps == 10_000 || q.shares_in != s.supply);
    }
}

#[kani::proof]
fn expired_receipt_keeps_its_funded_shares() {
    let start: u128 = kani::any();
    kani::assume(start <= u128::MAX - UNIT);
    let day = MiningEpoch {
        weight: kani::any(),
        start_index: start,
        end_index: start + UNIT,
        complete: true,
        rebate_finalized: true,
        expires: TERM,
        ..Default::default()
    };
    let p = Protocol {
        index: kani::any(),
        ..Default::default()
    };
    kani::assume(p.index >= day.end_index);
    kani::cover!(
        p.index > day.end_index && day.weight > 0,
        "ongoing income after expiry"
    );
    assert_eq!(day.rewards(&p, i64::MAX).unwrap(), day.weight);
}

#[kani::proof]
fn replaying_an_observation_cannot_issue_rewards() {
    let mut p = Protocol {
        index: kani::any(),
        funded: kani::any(),
        active_weight: kani::any(),
        recognized_refined: kani::any(),
        factor: kani::any(),
        ..Default::default()
    };
    let (index, funded) = (p.index, p.funded);
    let supply: u64 = kani::any();
    let backing: u64 = kani::any();
    let mandatory = kani::any();
    kani::assume(supply > 0 && p.active_weight > 0 && backing >= p.recognized_refined);
    let issued = p
        .fund(
            1,
            p.factor,
            p.recognized_refined,
            backing,
            supply,
            mandatory,
        )
        .unwrap();
    assert_eq!(issued, 0);
    assert_eq!((p.index, p.funded), (index, funded));
    kani::cover!(mandatory && p.factor > 0, "mandatory sync");
    kani::cover!(!mandatory && p.recognized_refined > 0, "voluntary sync");
}

#[kani::proof]
fn funding_uses_only_new_income() {
    // A target above the cap, with a variable prior factor and refined baseline.
    // These base units make Q = 15 and S = B - Q, hence E = 15 exactly.
    let old: u64 = kani::any();
    let factor: u128 = kani::any();
    kani::assume(old <= 900 && factor <= i128::MAX as u128 - FACTOR);
    let mut p = Protocol {
        active_weight: 30,
        recognized_refined: old,
        factor,
        ..Default::default()
    };
    let observation = factor + FACTOR;
    let result = p.fund(1, observation, old + 100, 1000, 985, true).unwrap();
    assert_eq!(result, 15);
    assert_eq!(p.funded, 15);
    assert_eq!(p.recognized_refined, old + 100);
    assert_eq!(p.factor, observation);
    assert_eq!(p.index, UNIT / 2);
    assert_eq!(p.remainder, 0);
    kani::cover!(old == 900 && factor > 0, "pre-existing refined balance");
}

#[kani::proof]
fn repeated_collection_uses_cumulative_totals() {
    // A quarter-share receipt, over any two ordered u64 pool totals.
    let day = MiningEpoch {
        id: 1,
        committed: 4,
        ..Default::default()
    };
    let receipt = MiningReceipt {
        epoch_id: 1,
        committed_sol: 1,
        ..Default::default()
    };
    let first: u64 = kani::any();
    let last: u64 = kani::any();
    kani::assume(first <= last);
    let paid = day.due(&receipt, first, 0).unwrap();
    let more = day.due(&receipt, last, paid).unwrap();
    assert_eq!(paid + more, last / 4);
    assert_eq!(day.due(&receipt, last, paid + more).unwrap(), 0);
    kani::cover!(
        paid > 0 && more > 0 && last % 4 != 0,
        "two payouts with dust"
    );
}

#[kani::proof]
fn zero_supply_cannot_assign_old_assets() {
    use steel::Zeroable;

    // Native accounts at a shared factor, just after a checkpoint. Include
    // the case where a single unrefined unit has zero net claim value.
    let miner = Miner {
        ore_unrefined: kani::any(),
        ore_refined: kani::any(),
        ..Miner::zeroed()
    };
    let treasury = Treasury {
        total_unrefined: kani::any(),
        total_refined: miner.ore_refined,
        ..Treasury::zeroed()
    };
    let before = kani::any();
    kani::assume(before <= miner.ore_unrefined && miner.ore_unrefined <= treasury.total_unrefined);
    let result = liquore_accounting::admission(0, before, &miner, &treasury, 0);
    let empty = before == 0 && miner.ore_refined == 0;
    assert_eq!(result.is_ok(), empty);
    if let Ok(award) = result {
        assert_eq!(award.old_backing, 0);
        assert_eq!(award.issued, award.after.backing);
        assert_eq!(award.issued, award.after.supply);
        kani::cover!(award.issued > 0, "first mining award");
    }
    kani::cover!(
        before == 1 && miner.ore_refined == 0 && miner.ore_unrefined < treasury.total_unrefined,
        "one old unit still blocks fresh bootstrap"
    );
}

#[kani::proof]
fn recovery_preserves_unresolved_capital() {
    // The active day has deployed funds. A later booking can also be
    // recovered if this miner stalls, even before that booking's due date.
    let mut p = Protocol {
        mining_epoch: 1,
        committed_through: 2,
        progress_at: kani::any(),
        deployed_round: kani::any(),
        gross: kani::any(),
        ..Default::default()
    };
    let active: bool = kani::any();
    let mut day = MiningEpoch {
        id: if active { 1 } else { 2 },
        committed: kani::any(),
        due_at: i64::MAX,
        ..Default::default()
    };
    let now: i64 = kani::any();
    kani::assume(p.progress_at >= 0 && p.progress_at <= i64::MAX - HALT);
    kani::assume(p.gross > 0 && p.deployed_round > 0 && day.committed > 0);
    if active {
        kani::assume(p.gross <= day.committed);
        day.deployed = u128::from(p.gross);
        day.remaining = day.committed - p.gross;
    } else {
        day.remaining = day.committed;
    }
    let pending = (p.deployed_round, p.gross, p.mining_epoch);
    let ledger = (day.committed, day.remaining, day.deployed);
    let elapsed = now >= p.progress_at + 14 * 86_400;
    let accepted = p.recover(&mut day, now).is_ok();
    assert_eq!(accepted, elapsed);
    assert_eq!((p.deployed_round, p.gross, p.mining_epoch), pending);
    assert_eq!((day.committed, day.remaining, day.deployed), ledger);
    assert_eq!(day.recovering, elapsed);
    assert_eq!(day.complete, elapsed && !active);
    assert_eq!(day.rebate_finalized, elapsed && !active);
    assert_eq!(p.recovery_through, if elapsed { 2 } else { 0 });
    kani::cover!(active && accepted && day.remaining > 0, "stalled miner");
    kani::cover!(!active && accepted && now < day.due_at, "future booking");
    kani::cover!(!accepted && now >= p.progress_at, "inside timeout");
}

#[kani::proof]
fn exposure_weight_at_fixed_backing() {
    // Choose a power of two so the SAT solver can reduce the division to a
    // shift. Include every award and refined amount through this backing.
    let post = 1_u64 << 32;
    let refined: u64 = kani::any();
    let award: u64 = kani::any();
    kani::assume(refined <= post && award <= post);
    let w = weight(award, refined, post).unwrap();
    let exposure = u128::from(award) * u128::from(refined);
    assert!(u128::from(w) * u128::from(post) <= exposure);
    assert!(exposure < (u128::from(w) + 1) * u128::from(post));
    kani::cover!(w > 0 && w < award, "blended vault");
    kani::cover!(exposure > 0 && w == 0, "dust has no weight");
}

#[kani::proof]
#[kani::solver(z3)]
fn prospective_capacity_is_strict() {
    let vault: u64 = kani::any();
    let global: u64 = kani::any();
    let conservative: bool = kani::any();
    let bps = if conservative { 250 } else { 500 };
    let multiple: u128 = if conservative { 40 } else { 20 };
    let allowed = capacity_open(vault, global, bps);
    if vault > global {
        assert!(allowed.is_err());
    } else {
        let lhs = u128::from(vault) * multiple;
        assert_eq!(
            allowed.unwrap(),
            u128::from(vault) * 10_000 < u128::from(global) * u128::from(bps)
        );
        kani::cover!(vault > 0 && lhs == u128::from(global), "at capacity");
        kani::cover!(lhs + 1 == u128::from(global), "one unit below");
    }
}

mod close;
mod flows;
