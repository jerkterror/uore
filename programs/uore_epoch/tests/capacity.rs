use ::uore_epoch::{client::*, *};
use anchor_lang::prelude::Pubkey;

#[test]
fn strict_capacity_has_no_hysteresis_or_small_supply_rounding() {
    for limit in [250_u16, 500] {
        let boundary = u64::from(limit);
        for _ in 0..100 {
            assert!(capacity_open(boundary, 10_001, limit).unwrap());
            assert!(!capacity_open(boundary, 10_000, limit).unwrap());
            assert!(!capacity_open(boundary, 9_999, limit).unwrap());
        }
        let largest = (u128::from(u64::MAX) * u128::from(limit) / 10_000) as u64;
        assert!(capacity_open(largest, u64::MAX, limit).unwrap());
        assert!(!capacity_open(largest + 1, u64::MAX, limit).unwrap());
        assert!(capacity_open(0, 1, limit).unwrap());
        assert!(!capacity_open(0, 0, limit).unwrap());
        assert!(capacity_open(1, 0, limit).is_err());
        assert!(capacity_open(2, 1, limit).is_err());
    }
    assert!(capacity_open(0, 1, 0).is_err());
    assert!(capacity_open(0, 1, 10_001).is_err());
}

#[test]
fn pilot_bounds_target_ids_and_never_truncates_a_signed_request() {
    let mut p = Protocol {
        genesis: 11,
        ..Default::default()
    };
    let owner = Pubkey::new_unique();
    let build =
        |board, first, count| commit_batches(&p, board, owner, first, count, MIN_COMMITMENT);
    assert_eq!(suggested_booking(&p, 11).unwrap(), Some((1, 7)));
    assert_eq!(
        build(11, 1, 30)
            .unwrap()
            .iter()
            .map(Vec::len)
            .sum::<usize>(),
        30
    );
    assert!(build(11, 1, 31).is_err());
    let near_end = p.genesis + 96 * LENGTH;
    let last = p.genesis + LAST_PILOT_EPOCH * LENGTH;
    assert_eq!(suggested_booking(&p, near_end).unwrap(), Some((97, 4)));
    assert!(build(near_end, 97, 4).is_ok());
    assert!(build(near_end, 97, 7).is_err());
    assert_eq!(suggested_booking(&p, last - 1).unwrap(), Some((100, 1)));
    assert_eq!(suggested_booking(&p, last).unwrap(), None);
    assert!(build(last, 101, 1).is_err());
    p.recovery_through = 30;
    assert_eq!(suggested_booking(&p, 11).unwrap(), None);
    assert_eq!(
        suggested_booking(&p, p.genesis + LENGTH).unwrap(),
        Some((31, 1))
    );
}

fn booked(id: u64) -> MiningEpoch {
    MiningEpoch {
        id,
        committed: MIN_COMMITMENT,
        remaining: MIN_COMMITMENT,
        due_at: 100,
        ..Default::default()
    }
}

#[test]
fn historical_skip_can_only_release_itself() {
    for active in [0, 8] {
        let mut p = Protocol {
            mining_epoch: active,
            last_completed_epoch: 7,
            committed_through: 30,
            progress_at: HALT + 95,
            ..Default::default()
        };
        let mut old = booked(4);
        p.recover(&mut old, HALT + 100).unwrap();
        assert!(old.complete && old.rebate_finalized && old.recovering);
        assert_eq!(p.recovery_through, 0);
        assert!(p.future(9 * LENGTH, 15).is_ok());
        assert!(p.recover(&mut old, HALT + 101).is_err());
    }
}

#[test]
fn active_failure_beats_later_skipped_completion_and_future_due_date() {
    let mut p = Protocol {
        mining_epoch: 4,
        last_completed_epoch: 7,
        committed_through: 30,
        progress_at: 1_000,
        deployed_round: 4 * LENGTH + 200,
        locked: RESERVE,
        ..Default::default()
    };
    let mut later = booked(30);
    later.due_at = 10 * HALT;
    assert!(p.recover(&mut later, HALT + 999).is_err());
    assert!(p
        .record_commitment(
            &mut booked(12),
            9 * LENGTH,
            HALT + 1000,
            Pubkey::new_unique()
        )
        .is_err());
    p.recover(&mut later, HALT + 1_000).unwrap();
    assert_eq!(p.recovery_through, 30);
    assert_eq!(p.deployed_round, 4 * LENGTH + 200);
    assert!(later.complete && later.rebate_finalized);
    let mut active = booked(4);
    active.deployed = 1;
    p.recover(&mut active, HALT + 1_001).unwrap();
    assert!(active.recovering && !active.complete);
    assert_eq!(p.progress_at, 1_000);
}

#[test]
fn no_native_access_fallback_is_anchored_to_the_first_booking() {
    let mut p = Protocol {
        locked: RESERVE,
        ..Default::default()
    };
    let mut e = MiningEpoch {
        id: 3,
        ..Default::default()
    };
    let round = e.id * LENGTH - 12;
    p.record_commitment(&mut e, round, 100, Pubkey::new_unique())
        .unwrap();
    e.committed = MIN_COMMITMENT;
    let due = 100 + 12 * 144;
    p.record_commitment(&mut e, round, due + 100, Pubkey::new_unique())
        .unwrap();
    assert_eq!(e.due_at, due);
    assert!(p.recover(&mut e, due + HALT - 1).is_err());
    p.recover(&mut e, due + HALT).unwrap();
    assert!(e.complete);
    assert_eq!(p.recovery_through, 3);
    assert!(p.future(round, 3).is_err());
}
