use bytemuck::Zeroable;
use ore_api::state::{Miner, Treasury};
use solana_program::{clock::Clock, program_error::ProgramError};
use steel::Numeric;
use uore::{
    accounting::{allocation, Redemption, Snapshot},
    Error,
};

fn position(u: u64, r: u64, global: u64) -> (Miner, Treasury) {
    (
        Miner {
            ore_unrefined: u,
            ore_refined: r,
            lifetime_rewards_ore: u.saturating_add(r),
            ..Miner::zeroed()
        },
        Treasury {
            total_unrefined: global,
            total_refined: r,
            ..Treasury::zeroed()
        },
    )
}

// Deterministic test inputs without relying on a random source or time.
fn samples(mut state: u64) -> impl FnMut() -> u64 {
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    }
}

#[test]
fn compare_with_ore_after_pending_rewards_and_checkpoint() {
    let mut next = samples(12345);
    for _ in 0..10_000 {
        let u = next() % 1_000_000_000_000;
        let r = next() % 1_000_000_000_000;
        let (mut miner, mut treasury) = position(u, r, u + next() % 1_000_000_000_000);
        treasury.total_refined += 2_000_000_000_000;
        miner.rewards_factor = Numeric::from_fraction(next() % 10_000, 97);
        treasury.rewards_factor =
            miner.rewards_factor + Numeric::from_fraction(next() % 10_000, 10_000);
        let supply = next().max(10_000);
        let live = Snapshot::read(50, &miner, &treasury, supply).unwrap();
        let bps = (next() % 10_000 + 1) as u16;
        let q = live.quote(bps).unwrap();
        miner.update_rewards(&treasury);
        assert_eq!(live.refined, miner.ore_refined);
        let after = Snapshot::read(51, &miner, &treasury, supply).unwrap();
        assert_eq!(after.pending, 0);
        assert_eq!(after.backing, live.backing);
        assert_eq!(after.quote(bps).unwrap(), q);
        let (out, fee) = miner.claim_ore(&Clock::default(), &mut treasury, bps.into());
        assert_eq!((q.ore_out, q.fee), (out, fee));
        let product = u128::from(supply) * u128::from(bps);
        assert!((u128::from(q.shares_in - 1) * 10_000) < product);
        assert!(u128::from(q.shares_in) * 10_000 >= product);
    }
}

#[test]
fn transfers_and_allocations_conserve_units() {
    let mut next = samples(419);
    for _ in 0..2_000 {
        let pool = next();
        let mut boundaries = vec![0u64];
        for _ in 0..64 {
            boundaries.push(boundaries.last().unwrap() + 1 + next() % 1_000_000_000);
        }
        let total = *boundaries.last().unwrap();
        let allocated: u64 = boundaries
            .windows(2)
            .rev()
            .map(|w| allocation(w[0], w[1], total, pool).unwrap())
            .sum();
        assert_eq!(allocated, pool);
        let snapshot = Snapshot {
            backing: pool,
            supply: total,
            ..Snapshot::default()
        };
        for _ in 0..32 {
            let transferred = next() % total;
            let a = snapshot.entitlement(transferred).unwrap();
            let b = snapshot.entitlement(total - transferred).unwrap();
            assert!(pool - (a + b) <= 1);
        }
    }
    assert_eq!(
        allocation(0, u64::MAX, u64::MAX, u64::MAX).unwrap(),
        u64::MAX
    );
    for (a, b, c) in [(0, 0, 0), (1, 1, 2), (0, 2, 1), (2, 1, 3)] {
        assert!(allocation(a, b, c, 1).is_err());
    }
}

#[test]
fn fee_boundaries_and_rounding() {
    let (m, t) = position(100_000, 10_000, 100_000);
    let s = Snapshot::read(0, &m, &t, 100_001).unwrap();
    assert_eq!(s.backing, 110_000);
    let small = s.quote(1).unwrap();
    assert_eq!((small.shares_in, small.fee, small.ore_out), (11, 1, 10));
    assert_eq!(s.quote(9_999).unwrap().fee, 9_999);
    assert_eq!(s.quote(10_000).unwrap().fee, 0);
    assert_eq!(s.quote(10_000).unwrap().ore_out, s.backing);
    assert!(s.quote(0).is_err());
    assert!(s.quote(10_001).is_err());
    let (m, t) = position(10_000, 0, 20_000);
    let tiny = Snapshot::read(0, &m, &t, 2).unwrap();
    assert_eq!(tiny.quote(1), Err(Error::ZeroOutput.into()));
    assert_eq!(tiny.quote(2).unwrap().ore_out, 1);
    assert_eq!(tiny.quote(9_999), Err(Error::PartialFinalBurn.into()));
    assert_eq!(tiny.quote(10_000).unwrap().shares_in, 2);
}

#[test]
fn reject_inconsistent_and_overflowing_inputs() {
    let (mut m, mut t) = position(10, 10, 9);
    assert!(Snapshot::read(0, &m, &t, 1).is_err());
    t.total_unrefined = 10;
    m.rewards_factor = Numeric::ONE;
    assert!(Snapshot::read(0, &m, &t, 1).is_err());
    t.rewards_factor = Numeric::from_u64(u64::MAX);
    assert!(Snapshot::read(0, &m, &t, 1).is_err());
    let (m, t) = position(u64::MAX, 1, u64::MAX);
    assert_eq!(
        Snapshot::read(0, &m, &t, 1),
        Err(ProgramError::ArithmeticOverflow)
    );
    let (m, t) = position(u64::MAX, 0, u64::MAX);
    let snapshot = Snapshot::read(0, &m, &t, u64::MAX).unwrap();
    assert_eq!(snapshot.entitlement(u64::MAX).unwrap(), u64::MAX);
    assert_eq!(
        snapshot.quote(10_000),
        Err(ProgramError::ArithmeticOverflow)
    );
    assert!(Snapshot::default().entitlement(0).is_err());
    assert!(Snapshot::default().estimated_ore_per_share().is_none());
    let (m, t) = position(1, 0, 2);
    let impaired = Snapshot::read(0, &m, &t, 10).unwrap();
    assert_eq!(impaired.estimated_ore_per_share(), None);
    assert_eq!(impaired.quote(10_000), Err(Error::Unavailable.into()));
}

#[test]
fn user_limits_and_expiry() {
    let (m, t) = position(1_000, 400, 2_000);
    let s = Snapshot::read(50, &m, &t, 900).unwrap();
    let mut request = Redemption {
        bps: 1_000,
        max_shares_in: 90,
        min_ore_out: 130,
        expiry_slot: 50,
    };
    assert_eq!(s.check_burn(request, 90).unwrap().ore_out, 130);
    assert_eq!(
        s.check_burn(request, 89),
        Err(ProgramError::InsufficientFunds)
    );
    request.max_shares_in -= 1;
    assert_eq!(s.check_burn(request, 90), Err(Error::Slippage.into()));
    request.expiry_slot -= 1;
    assert_eq!(s.check_burn(request, 90), Err(Error::Expired.into()));
}

#[test]
fn repeated_minimum_claims_track_fee_redistribution() {
    let (mut m, mut t) = position(100_000_000, 0, 200_000_000);
    let mut supply = 90_000_000;
    let mut paid = 0;
    let mut fees = 0;
    for slot in 1..=1_000 {
        let s = Snapshot::read(slot, &m, &t, supply).unwrap();
        let q = s.quote(1).unwrap();
        let (out, fee) = m.claim_ore(&Clock::default(), &mut t, 1);
        assert_eq!(q.ore_out, out);
        paid += out;
        fees += fee;
        supply -= q.shares_in;
        assert_eq!(paid + t.total_refined + t.total_unrefined, 200_000_000);
    }
    let final_state = Snapshot::read(1_001, &m, &t, supply).unwrap();
    assert!(final_state.refined > 0 && final_state.refined < fees);
    assert_eq!(
        m.claim_ore(&Clock::default(), &mut t, 10_000).0,
        final_state.backing
    );
}

#[test]
fn interim_sol_cannot_exceed_a_later_final_allocation() {
    use uore::accounting::provisional_allocation;
    // Final cumulative floors can drop from one to zero as the pool grows.
    assert_eq!(allocation(2, 3, 5, 2).unwrap(), 1);
    assert_eq!(allocation(2, 3, 5, 3).unwrap(), 0);
    assert_eq!(provisional_allocation(2, 3, 5, 2).unwrap(), 0);
    let mut next = samples(8521);
    for _ in 0..10_000 {
        let total = next().max(1);
        let start = next() % total;
        let end = start + 1 + next() % (total - start);
        let first = next();
        let second = first.saturating_add(next());
        let a = provisional_allocation(start, end, total, first).unwrap();
        let b = provisional_allocation(start, end, total, second).unwrap();
        let final_amount = allocation(start, end, total, second).unwrap();
        assert!(a <= b && b <= final_amount && final_amount - b <= 1);
    }
}
