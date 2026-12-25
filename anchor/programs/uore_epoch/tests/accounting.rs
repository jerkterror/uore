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
    assert!(p.future(122, 1).is_err());
    assert!(p.future(1122, 1).is_ok());
    assert!(p.future(1123, 1).is_err());
    assert!(p.future(1123, 31).is_ok());
    assert!(p.future(1123, 32).is_err());
    for n in 1..=1000 {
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
fn amendment_example_and_expiry() {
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
    // G=100. Survivor gets at most 40% of the 20-unit cap.
    assert_eq!(
        p.fund(TERM + 2, FACTOR * 2, 600, 1100, 1000, true).unwrap(),
        7
    );
    assert_eq!(a.rewards(&p, TERM + 2).unwrap(), 60);
    assert!(b.rewards(&p, TERM + 2).unwrap() <= 7);
    p.expire(&mut b, TERM + 3).unwrap();
    assert_eq!((p.head, p.tail, p.active_weight), (0, 0, 0));
    assert_eq!(
        p.fund(TERM + 4, FACTOR * 3, 700, 1200, 1007, true).unwrap(),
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
            assert!(m as u128 * b as u128 <= ((gain / 5) as u128) * (s + m) as u128);
            s += m;
            assert_eq!(p.fund(t, df, g, b, s, true).unwrap(), 0);
            let total = e.rewards(&p, t).unwrap();
            assert!(total <= p.funded);
            paid += e.due(&r, total, paid).unwrap();
            assert_eq!(paid, portion(total, a, 100).unwrap());
            let split =
                portion(total, a / 2, 100).unwrap() + portion(total, a - a / 2, 100).unwrap();
            assert!(split <= paid);
            assert!(paid + portion(total, 100 - a, 100).unwrap() <= p.funded);
        }
        assert_eq!(paid, portion(e.rewards(&p, 201).unwrap(), a, 100).unwrap());
    }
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
            1000 + p.funded,
            false,
        )
        .unwrap();
    }
    assert!(p.funded > 0 && p.funded <= 20);
    assert!(p.fund(101, 0, 0, 1100, 1000, true).is_err());
}
#[test]
fn arithmetic_boundaries() {
    assert_eq!(
        weight(u64::MAX, u64::MAX, u64::MAX).unwrap(),
        (u64::MAX as u128 * 7 / 10) as u64
    );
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
        [3, 3, 1]
    );
}

#[test]
fn commitment_batches_respect_live_window() {
    let p = Protocol {
        genesis: 888,
        ..Default::default()
    };
    let owner = Pubkey::new_unique();
    let plan = |first, count, amount| commit_batches(&p, 1888, owner, first, count, amount);
    let seven = plan(2, 7, 1_000_000_000).unwrap();
    assert_eq!(seven.iter().map(Vec::len).collect::<Vec<_>>(), [3, 3, 1]);
    assert_eq!(plan(2, 30, 1_000_000_000).unwrap().len(), 10);
    assert!(plan(3, 30, 1_000_000_000).is_err());
    assert!(plan(1, 1, 1_000_000_000).is_err());
    assert!(plan(2, 1, 1).is_err());
    assert!(plan(2, 2, u64::MAX).is_err());
}
