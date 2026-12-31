use ::uore_epoch::{client::*, *};
use solana_program::pubkey::Pubkey;

fn epoch_with(id: u64, weight: u64) -> MiningEpoch {
    MiningEpoch {
        id,
        weight,
        committed: 100,
        ..Default::default()
    }
}
#[test]
fn boundaries_and_gross_budget() {
    let p = Protocol {
        genesis: 123,
        ..Default::default()
    };
    assert_eq!(LENGTH, 1_100);
    let start = p.genesis + LENGTH;
    assert!(p.future(p.genesis - 1, 1).is_err());
    assert!(p.future(start - 1, 1).is_ok());
    assert!(p.future(start, 1).is_err());
    assert!(p.future(start, 31).is_ok());
    assert!(p.future(start, 32).is_err());
    for id in 1..=LAST_PILOT_EPOCH {
        let first = p.genesis + id * LENGTH;
        assert_eq!(p.number(first - 1).unwrap(), id - 1);
        assert_eq!(p.number(first).unwrap(), id);
        assert_eq!(p.number(first + LENGTH - 1).unwrap(), id);
    }
    assert_eq!(plan(1_000_000_000, LENGTH).unwrap(), 8_588_175);
    assert_eq!(plan(MIN_COMMITMENT, LENGTH).unwrap(), 85_875);
    assert!(plan(MIN_COMMITMENT, LENGTH + 1).is_err());
    for n in 1..=LENGTH {
        for b in [1, 50, 1_000_000, 10_000_000_000, u64::MAX] {
            let d = plan(b, n).unwrap();
            let divisor = 100_000 + (n as u128 - 1) * 10_504;
            assert_eq!(d % 25, 0);
            assert!(d as u128 * divisor <= b as u128 * 100_000);
            assert!((d as u128 + 25) * divisor > b as u128 * 100_000);
        }
    }
}
#[test]
fn cumulative_rebate_collection_and_expiry() {
    let mut p = Protocol::default();
    let mut e = epoch_with(1, 100);
    let mut r = MiningReceipt {
        epoch_id: 1,
        committed_sol: 10,
        ..Default::default()
    };
    assert_eq!(e.rewards(&p, 0).unwrap(), 0);
    p.activate(&mut e, None, 13).unwrap();
    let end = 13 + TERM;
    assert_eq!(e.expires, end);
    for (total, expected) in [(100, 10), (100, 0), (160, 6)] {
        p.index = total * UNIT / 100;
        let due = e
            .due(&r, e.rewards(&p, 14).unwrap(), r.collected_rebate_shares)
            .unwrap();
        assert_eq!(due, expected);
        r.collected_rebate_shares += due;
    }
    assert!(e.rewards(&p, end).is_err());
    assert!(p.expire(&mut e, end - 1).is_err());
    p.expire(&mut e, end).unwrap();
    p.index += 100 * UNIT;
    assert_eq!(e.rewards(&p, i64::MAX).unwrap(), 160);
    assert_eq!(p.active_weight, 0);
}
#[test]
fn observed_income_and_cutoff_do_not_leak() {
    let mut p = Protocol::default();
    let mut a = epoch_with(3, 60);
    let mut b = epoch_with(300, 40);
    p.activate(&mut a, None, 1).unwrap();
    assert_eq!(p.fund(2, FACTOR, 500, 1000, 940, true).unwrap(), 60);
    p.activate(&mut b, Some(&mut a), 3).unwrap();
    assert_eq!(b.rewards(&p, 3).unwrap(), 0);
    assert_eq!(p.fund(4, FACTOR, 500, 1000, 1000, true).unwrap(), 0);
    assert!(p.expire(&mut b, TERM + 5).is_err());
    assert!(p.fund(TERM + 1, FACTOR * 2, 600, 1100, 1000, true).is_err());
    p.expire(&mut a, TERM + 1).unwrap();
    // G=100. Survivor gets at most 40% of the 15-unit cap.
    assert_eq!(
        p.fund(TERM + 2, FACTOR * 2, 600, 1100, 1000, true).unwrap(),
        5
    );
    assert_eq!(a.rewards(&p, TERM + 2).unwrap(), 60);
    assert_eq!(b.rewards(&p, TERM + 2).unwrap(), 5);
    p.expire(&mut b, TERM + 3).unwrap();
    assert_eq!((p.head, p.tail, p.active_weight), (0, 0, 0));
    assert_eq!(
        p.fund(TERM + 4, FACTOR * 3, 700, 1200, 1005, true).unwrap(),
        0
    );
}
#[test]
fn aggregate_conservation_randomized() {
    let mut x = 190871u64;
    let mut random = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for i in 1..=200 {
        let w = random() % 1_000_000 + 1;
        let mut p = Protocol::default();
        let mut e = epoch_with(i, w);
        p.activate(&mut e, None, 0).unwrap();
        let mut s = 10_000_000;
        let mut g = 0;
        let mut df = 0;
        let mut paid = 0;
        let a = random() % 100 + 1;
        let r = MiningReceipt {
            epoch_id: i,
            committed_sol: a,
            ..Default::default()
        };
        for t in 1..=200 {
            let gain = random() % 100_000;
            g += gain;
            df += random() as u128 % FACTOR;
            let b = 10_000_000 + g;
            let m = p.fund(t, df, g, b, s, true).unwrap();
            assert!(m as u128 * b as u128 <= (u128::from(gain) * 3 / 20) * (s + m) as u128);
            s += m;
            assert_eq!(p.fund(t, df, g, b, s, true).unwrap(), 0);
            let total = e.rewards(&p, t).unwrap();
            assert!(total as u128 <= p.funded);
            paid += e.due(&r, total, paid).unwrap();
            assert_eq!(paid, portion(total, a, 100).unwrap());
            let split =
                portion(total, a / 2, 100).unwrap() + portion(total, a - a / 2, 100).unwrap();
            assert!(split <= paid);
            assert!(
                paid + portion(total, 100 - a, 100).unwrap() <= u64::try_from(p.funded).unwrap()
            );
        }
        assert_eq!(paid, portion(e.rewards(&p, 201).unwrap(), a, 100).unwrap());
    }
}

#[test]
fn overlapping_epochs_conserve_the_funded_vault_across_turnover() {
    let mut p = Protocol::default();
    let mut epochs = Vec::<MiningEpoch>::new();
    let mut paid = Vec::<u64>::new();
    let mut supply = 200 * RESERVE;
    let mut refined = 0;
    let mut factor = 0;
    let mut cursor = 0;
    let mut seed = 71_u64;
    let mut draw = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for step in 0..256 {
        let now = step * (TERM / 16);
        let prior_weight = p.active_weight;
        while p.head != 0 && now >= p.head_expiry {
            p.expire(&mut epochs[cursor], now).unwrap();
            cursor += 1;
        }
        let gain = draw() % RESERVE;
        refined += gain;
        factor += draw() as u128 % (FACTOR / 8);
        let backing = 200 * RESERVE + refined;
        let minted = p.fund(now, factor, refined, backing, supply, true).unwrap();
        supply += minted;
        if prior_weight > 0 {
            let cap = 3 * gain as u128 * p.active_weight as u128 / (20 * prior_weight as u128);
            assert!(minted as u128 * backing as u128 <= cap * supply as u128);
        } else {
            assert_eq!(minted, 0);
        }
        if step < 240 {
            let mut e = epoch_with(step as u64 + 1, draw() % (25 * RESERVE) + 1);
            p.activate(&mut e, epochs.last_mut(), now).unwrap();
            assert_eq!(e.rewards(&p, now).unwrap(), 0);
            epochs.push(e);
            paid.push(0);
        }
        let mut accrued = 0u128;
        for (e, claimed) in epochs.iter().zip(&mut paid) {
            let total = e.rewards(&p, now).unwrap();
            accrued += total as u128;
            let r = MiningReceipt {
                epoch_id: e.id,
                committed_sol: 37,
                ..Default::default()
            };
            *claimed += e.due(&r, total, *claimed).unwrap();
            assert_eq!(*claimed, portion(total, 37, 100).unwrap());
            assert!(*claimed + portion(total, 63, 100).unwrap() <= total);
        }
        assert!(accrued <= p.funded);
    }
    assert_eq!(cursor, epochs.len());
    assert_eq!((p.head, p.active_weight), (0, 0));
    // Under these weights (< UNIT), each membership change leaves less
    // than one raw share in index dust, plus less than one per epoch.
    let final_shares: u128 = epochs
        .iter()
        .map(|e| e.rewards(&p, i64::MAX).unwrap() as u128)
        .sum();
    assert!(p.funded - final_shares < 256 + epochs.len() as u128);
}
#[test]
fn dust_only_sync_does_not_consume_interval() {
    let mut p = Protocol::default();
    let mut e = epoch_with(1, 20);
    p.activate(&mut e, None, 0).unwrap();
    for i in 1..=100 {
        p.fund(
            i,
            FACTOR * i as u128 / 100,
            i as u64,
            1000 + i as u64,
            1000 + u64::try_from(p.funded).unwrap(),
            false,
        )
        .unwrap();
    }
    assert!(p.funded > 0 && p.funded <= 15);
    assert!(p.fund(101, 0, 0, 1100, 1000, true).is_err());
}
#[test]
fn arithmetic_boundaries() {
    assert_eq!(weight(u64::MAX, u64::MAX, u64::MAX).unwrap(), u64::MAX);
    assert_eq!(weight(11, 3, 5).unwrap(), 6);
    assert!(weight(1, 0, 0).is_err());
    assert!(weight(1, 3, 2).is_err());
    assert_eq!(accrued(u64::MAX, 0, UNIT).unwrap(), u64::MAX);
    assert!(accrued(u64::MAX, 0, u128::MAX).is_err());
    assert!(accrued(3, 5, 4).is_err());
    assert!(portion(1, 1, 0).is_err());
    let mut p = Protocol {
        index: u128::MAX,
        active_weight: 10,
        ..Default::default()
    };
    assert!(p.fund(1, FACTOR, 50, 100, 100, true).is_err());
    assert!(p.activate(&mut epoch_with(1, 1), None, i64::MAX).is_err());
}
#[test]
fn wallet_summary_and_batches() {
    let owner = Pubkey::new_unique();
    let mut p = Protocol::default();
    let mut a = epoch_with(1, 20);
    let mut b = epoch_with(2, 30);
    p.activate(&mut a, None, 10).unwrap();
    p.index = UNIT;
    p.activate(&mut b, Some(&mut a), 20).unwrap();
    p.index += UNIT;
    let r = MiningReceipt {
        authority: owner,
        epoch_id: 1,
        committed_sol: 50,
        collected_rebate_shares: 5,
        ..Default::default()
    };
    let s = MiningReceipt {
        authority: owner,
        epoch_id: 2,
        committed_sol: 100,
        ..Default::default()
    };
    let rows = [(&a, &r), (&b, &s)];
    let q = summary(&p, owner, 100, &rows).unwrap();
    assert_eq!(
        (
            q.claimable_mining_rewards,
            q.active_weight,
            q.collected_on_open_receipts
        ),
        (45, 40, 5)
    );
    assert_eq!(
        (q.next_expiry, q.final_expiry),
        (Some(10 + TERM), Some(20 + TERM))
    );
    assert_eq!(
        summary(&p, owner, 10 + TERM, &rows)
            .unwrap()
            .needs_finalization,
        vec![1]
    );
    assert!(summary(&p, owner, 100, &[rows[0], rows[0]]).is_err());
    assert_eq!(
        batches(owner, owner, &[1, 2, 3, 4, 5, 6, 7], Action::CollectAll)
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>(),
        [7]
    );
}

#[test]
fn commitment_batches_respect_live_window() {
    let p = Protocol {
        genesis: 888,
        ..Default::default()
    };
    let owner = Pubkey::new_unique();
    let plan =
        |first, count, amount| commit_batches(&p, p.genesis + LENGTH, owner, first, count, amount);
    let seven = plan(2, 7, 1_000_000_000).unwrap();
    assert_eq!(seven.iter().map(Vec::len).collect::<Vec<_>>(), [4, 3]);
    assert_eq!(plan(2, 30, 1_000_000_000).unwrap().len(), 8);
    assert!(plan(3, 30, 1_000_000_000).is_err());
    assert!(plan(1, 1, 1_000_000_000).is_err());
    assert!(plan(2, 1, MIN_COMMITMENT - 1).is_err());
    assert!(plan(2, 1, MIN_COMMITMENT).is_ok());
    assert!(plan(2, 2, u64::MAX).is_err());
}

#[test]
fn commitment_floor_and_micro_award_regression() {
    // At 1,200 ORE per liquORE with the 1 liquORE floor, a split worth 300
    // raw ORE units mints nothing. Compare the same competition and
    // winning tile at the local floor. This example is not a price bound.
    let split = |budget| {
        let tile = plan(budget, LENGTH).unwrap() / 25;
        assert!(tile >= ore_api::consts::MIN_DEPLOY_LAMPORTS);
        let won = portion(RESERVE, tile, 600_000_000 + tile).unwrap();
        let net = won - won / 10;
        (net, net / 1_200)
    };
    // Smallest budget that deploys two lamports per tile over a full mining day.
    assert_eq!(split(5_822), (300, 0));
    let (value, issued) = split(MIN_COMMITMENT);
    assert!(issued > 0 && (value - issued * 1_200) * 100 < value);
}

#[test]
fn burned_supply_and_fractional_principal_bound() {
    use bytemuck::Zeroable;
    use ore_api::state::{Miner, Treasury};
    // Existing backing of 1,200 ORE. Independent burns do not remove any.
    let mut m = Miner::zeroed();
    m.ore_unrefined = 1000 * RESERVE;
    m.ore_refined = 300 * RESERVE;
    let mut t = Treasury::zeroed();
    t.total_unrefined = m.ore_unrefined + 1;
    t.total_refined = m.ore_refined;
    let old = m.ore_unrefined;
    let b = 1200 * RESERVE;
    for lock in [1, 5, 10] {
        let floor = lock * RESERVE;
        for burn in [0, 9000, 9900, 9990, 10000] {
            let s = 1000 * RESERVE - portion(1000 * RESERVE - floor, burn, 10000).unwrap();
            for d in [1, 2, 5, 50, 100, 1000, 1_000_000, RESERVE] {
                m.ore_unrefined = old + d;
                t.total_unrefined = m.ore_unrefined + 1;
                let admission = liquore_accounting::admission(1, old, &m, &t, s).unwrap();
                let v = admission.after.backing - b;
                let remainder = v as u128 * s as u128 - admission.issued as u128 * b as u128;
                assert!(remainder < b as u128);
                assert!(
                    remainder * floor as u128
                        <= (s as u128 + admission.issued as u128) * MAX_BACKING as u128
                );
                if d == 1 {
                    assert_eq!(admission.issued, 0);
                }
            }
        }
    }
    assert!(liquore_accounting::admission(1, old, &m, &t, 0).is_err());
}

#[test]
fn repeat_redemption_stops_at_native_granularity() {
    use liquore_accounting::Snapshot;
    for lock in [1, 5, 10] {
        let floor = lock * RESERVE;
        let mut s = 10_000 * RESERVE;
        let mut u = s;
        for _ in 0..256 {
            let bps = portion(10_000, s - floor, s).unwrap().min(9500);
            if bps == 0 {
                break;
            }
            let live = Snapshot {
                unrefined: u,
                global_unrefined: u + RESERVE,
                backing: u - u / 10,
                supply: s,
                ..Default::default()
            };
            let q = live.quote(bps as u16).unwrap();
            s -= q.shares_in;
            u -= q.unrefined;
            assert!(s >= floor);
        }
        assert!((s - floor) * 10000 < s);
    }
    let max = liquore_accounting::Snapshot {
        unrefined: MAX_BACKING,
        global_unrefined: MAX_BACKING,
        backing: MAX_BACKING,
        supply: MAX_BACKING,
        ..Default::default()
    };
    assert!(max.quote(61).is_ok());
    assert!(max.quote(62).is_err()); // Native claim multiplies the raw amount by bps in u64.
}

#[test]
fn no_mining_two_keeper_cutoff() {
    // A single 10 ORE observation is eligible for 1.5 ORE if seen in time.
    // Compare a silent keeper, a second permissionless payer and repeated calls.
    for keepers in [0, 1, 2] {
        let mut p = Protocol::default();
        let mut e = epoch_with(1, 128 * RESERVE);
        p.activate(&mut e, None, 0).unwrap();
        let mut supply = 600 * RESERVE;
        let backing = 610 * RESERVE;
        for k in 0..keepers {
            let n = p
                .fund(TERM - 1, FACTOR / 64, 10 * RESERVE, backing, supply, false)
                .unwrap();
            assert_eq!(n > 0, k == 0);
            supply += n;
        }
        p.expire(&mut e, TERM).unwrap();
        assert_eq!(
            p.fund(TERM + 1, FACTOR / 64, 10 * RESERVE, backing, supply, true)
                .unwrap(),
            0
        );
        let earned = e.rewards(&p, i64::MAX).unwrap();
        let value = portion(backing, earned, supply).unwrap();
        if keepers == 0 {
            assert_eq!(value, 0)
        } else {
            let cap = 3 * RESERVE / 2;
            assert!((cap - 2..=cap).contains(&value));
        }
    }
}
#[test]
fn cutoff_batches_preserve_original_cap() {
    let mut p = Protocol::default();
    let mut a = epoch_with(1, 40);
    let mut b = epoch_with(3, 50);
    let mut c = epoch_with(999, 10);
    p.activate(&mut a, None, 1).unwrap();
    p.activate(&mut b, Some(&mut a), 2).unwrap();
    p.activate(&mut c, Some(&mut b), 3).unwrap();
    p.expire(&mut a, TERM + 2).unwrap();
    assert!(p.fund(TERM + 2, FACTOR, 100, 1000, 999, false).is_err());
    p.expire(&mut b, TERM + 2).unwrap();
    assert_eq!(p.fund(TERM + 2, FACTOR, 100, 1000, 999, false).unwrap(), 1);
    assert_eq!(c.rewards(&p, TERM + 2).unwrap(), 1);
    assert_eq!(
        a.rewards(&p, i64::MAX).unwrap() + b.rewards(&p, i64::MAX).unwrap(),
        0
    );
}

#[test]
fn post_expiry_sync_with_no_payout_closes_only_the_cutoff_interval() {
    for dust in [0, 1, 9] {
        let mut p = Protocol::default();
        let mut old = epoch_with(1, 90);
        let mut live = epoch_with(2, 10);
        p.activate(&mut old, None, 0).unwrap();
        p.activate(&mut live, Some(&mut old), 100).unwrap();
        p.expire(&mut old, TERM).unwrap();
        assert_eq!(p.cutoff_weight, 100);

        // At most 10% of the pre-expiry 15% cap is eligible up to this observation.
        // Even if that rounds to zero, the next interval belongs to live alone.
        let f = FACTOR * dust as u128 / 10;
        assert_eq!(p.fund(TERM, f, dust, 1000 + dust, 1000, false).unwrap(), 0);
        assert_eq!(
            (p.cutoff_weight, p.factor, p.recognized_refined),
            (0, f, dust)
        );
        let n = p
            .fund(
                TERM + 1,
                f + 2 * FACTOR,
                dust + 100,
                1100 + dust,
                1000,
                false,
            )
            .unwrap();
        assert_eq!(n, 15 * 1000 / (1085 + dust));
        assert_eq!(live.rewards(&p, TERM + 1).unwrap(), n);
        assert_eq!(old.rewards(&p, i64::MAX).unwrap(), 0);
    }
}
#[test]
fn reward_cap_uses_one_floor_across_the_full_range() {
    assert_eq!(REWARD_CAP_BPS, 1_500);
    let max = u64::MAX;
    for (gain, active, cutoff, expected) in [
        (100, 14, 0, 14),
        (100, 15, 0, 15),
        (100, 16, 0, 15),
        // Rounding either the cap or the survivor share first would yield zero.
        (9, 3, 4, 1),
        // Multiplying gain * active * 3 directly would overflow u128.
        (max, max - 1, max, ((max - 1) as u128 * 3 / 20) as u64),
    ] {
        let mut p = Protocol {
            active_weight: active,
            cutoff_weight: cutoff,
            ..Default::default()
        };
        // S = B - Q makes the share count equal to the funded value.
        let supply = gain - expected;
        assert_eq!(
            p.fund(1, FACTOR, gain, gain, supply, true).unwrap(),
            expected
        );
        assert_eq!(p.fund(1, FACTOR, gain, gain, gain, false).unwrap(), 0);
    }
}

#[test]
fn frequent_sync_bounds_and_maximum_issuance() {
    let mut p = Protocol {
        active_weight: u64::MAX,
        ..Default::default()
    };
    let max = p
        .fund(
            1,
            i128::MAX as u128,
            MAX_BACKING,
            MAX_BACKING,
            MAX_BACKING,
            true,
        )
        .unwrap();
    assert_eq!(max, MAX_BACKING * 3 / 17);
    assert_eq!(
        p.fund(
            1,
            i128::MAX as u128,
            MAX_BACKING,
            MAX_BACKING,
            MAX_BACKING + max,
            false
        )
        .unwrap(),
        0
    );
    let mut p = Protocol {
        active_weight: 128 * RESERVE,
        ..Default::default()
    };
    let mut s = 600 * RESERVE;
    let steps = 8192u64;
    let mut lost = 0u128;
    for i in 1..=steps {
        let g = 10 * RESERVE * i / steps;
        let q = 3 * (g - p.recognized_refined) / 20;
        let b = 600 * RESERVE + g;
        let f = FACTOR / 64 * i as u128 / steps as u128;
        let mint = p.fund(1, f, g, b, s, false).unwrap();
        s += mint;
        assert_eq!(p.fund(1, f, g, b, s, false).unwrap(), 0);
        let price = portion(b, mint, s).unwrap();
        assert!(price <= q);
        lost += (q - price) as u128;
    }
    // Includes per-step integer valuation of issued shares.
    assert!(lost <= steps as u128 * 3);
}
#[test]
fn large_roster_allocations_are_cumulative() {
    let count = 100_003;
    let total = 53 * RESERVE + 123;
    let per = portion(total, 1, count).unwrap();
    let dust = total - count * per;
    assert!(dust < count);
    let mut paid = 0;
    for i in 1..=LENGTH {
        paid += portion(total * i / LENGTH, 1, count).unwrap() - paid;
    }
    assert_eq!(per, paid);
}

#[test]
fn keeper_uses_live_checkpoint_deadline_and_synch_when_idle() {
    use bytemuck::Zeroable;
    let mut p = Protocol::default();
    let mut c = solana_program::clock::Clock::default();
    assert_eq!(maintenance(&p, &c, 5, 0, None).unwrap(), Maintenance::Sync);
    p.deployed_round = 5;
    p.checkpoint_deadline = 25;
    let round = ore_api::state::Round {
        id: 5,
        closes_at: 100,
        ..Zeroable::zeroed()
    };
    c.slot = 50;
    assert_eq!(
        maintenance(&p, &c, 6, 0, Some(&round)).unwrap(),
        Maintenance::Checkpoint {
            round: 5,
            deadline: 100,
            forfeited: false
        }
    );
    c.slot = 100;
    assert_eq!(
        maintenance(&p, &c, 6, 0, Some(&round)).unwrap(),
        Maintenance::Checkpoint {
            round: 5,
            deadline: 100,
            forfeited: true
        }
    );
    assert_eq!(
        maintenance(&p, &c, 6, 5, None).unwrap(),
        Maintenance::Settle(5)
    );
    p.head = 2;
    p.head_expiry = 1;
    c.unix_timestamp = 1;
    assert_eq!(
        maintenance(&p, &c, 6, 5, None).unwrap(),
        Maintenance::Expire(2)
    );
}
