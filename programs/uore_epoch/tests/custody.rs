use uore_epoch::{MiningEpoch, MiningReceipt, Protocol, HALT};

#[test]
fn custody_reconciles_cumulative_flows_before_and_after_late_refunds() {
    // Gross and recycled flows can each exceed the largest single balance.
    let deployed = u128::from(u64::MAX) + 1_000;
    let mut epoch = MiningEpoch {
        id: 4,
        committed: 100,
        remaining: 80,
        deployed,
        returned: deployed - 20,
        ..Default::default()
    };
    assert!(epoch.check_custody(90, 10).is_ok());
    assert!(epoch.check_custody(89, 10).is_err());
    assert!(epoch.check_custody(1_000, 10).is_ok());
    epoch.refunded = 79;
    assert!(epoch.check_custody(11, 10).is_ok());
    // A late checkpoint adds 15 lamports even after some refunds.
    epoch.returned += 15;
    assert!(epoch.check_custody(1_000, 10).is_err());
    epoch.remaining += 15;
    assert!(epoch.check_custody(26, 10).is_ok());
    assert!(epoch.check_custody(15, 0).is_err());
    epoch.refunded = 96;
    assert!(epoch.check_custody(1_000, 0).is_err());
    epoch.refunded = 95;
    epoch.returned = deployed + 1;
    assert!(epoch.check_custody(1_000, 0).is_err());
}

#[test]
fn partial_refunds_match_one_final_refund_for_unequal_receipts() {
    let mut p = Protocol {
        progress_at: 1_000,
        committed_through: 11,
        mining_epoch: 4,
        deployed_round: 4_500,
        gross: 400,
        ..Default::default()
    };
    let mut e = MiningEpoch {
        id: 4,
        committed: 1_000,
        deployed: 400,
        remaining: 600,
        ..Default::default()
    };
    assert!(p.recover(&mut e, 999 + HALT).is_err());
    p.recover(&mut e, 1_000 + HALT).unwrap();
    assert_eq!(
        (p.recovery_through, p.deployed_round, p.gross),
        (11, 4_500, 400)
    );
    assert!(e.recovering && !e.complete);
    assert!(p.recover(&mut e, 2_000 + HALT).is_err());
    let mut receipts = [7, 171, 822].map(|committed_sol| MiningReceipt {
        epoch_id: 4,
        committed_sol,
        ..Default::default()
    });
    for incoming in [0, 359] {
        e.remaining += incoming;
        e.returned += u128::from(incoming);
        for r in &mut receipts {
            let due = e.due(r, e.remaining, r.refunded_sol).unwrap();
            e.refunded += due;
            r.refunded_sol += due;
            assert_eq!(r.refunded_sol, e.due(r, e.remaining, 0).unwrap());
            assert_eq!(e.due(r, e.remaining, r.refunded_sol).unwrap(), 0);
            e.check_custody(10 + e.remaining - e.refunded, 10).unwrap();
        }
        assert!(e.remaining - e.refunded < receipts.len() as u64);
    }
}
