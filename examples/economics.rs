//! Reproducible sensitivity analysis. No wallet, clock, network or prices.
//! cargo run --locked --example economics > target/economics.csv
use bytemuck::Zeroable;
use ore_api::{
    consts::ONE_ORE,
    state::{Miner, Treasury},
};
use solana_program::clock::Clock;
use steel::Numeric;
use uore::{accounting::Snapshot, continuous::admission};

const OUTSIDE: u64 = 113_400 * ONE_ORE;
const HORIZON: u64 = 500_000;
const PERIOD: u64 = 100_000;
const AWARD: u64 = 174_500_000; // 0.001745 ORE per round, smoothed
const STEP: u64 = 5_000;

#[derive(Clone, Copy)]
struct Scenario {
    name: &'static str,
    // External fee flow per 100,000 rounds, as bps of outside principal.
    fee_bps: u64,
    last_award: u64,
    award_interval: u64,
    exit_bps: u16,
}

const BASE: Scenario = Scenario {
    name: "steady",
    fee_bps: 800,
    last_award: HORIZON,
    award_interval: 1,
    exit_bps: 0,
};

fn whole(raw: u64) -> f64 {
    raw as f64 / ONE_ORE as f64
}

fn simulate(c: Scenario, mut emit: impl FnMut(u64, Snapshot, f64, u64)) {
    let mut t = Treasury {
        total_unrefined: OUTSIDE,
        ..Treasury::zeroed()
    };
    let mut m = Miner::zeroed();
    let mut s = 0u64;
    let mut paid = 0;
    let mut total_won = 0;
    let mut removed = 0;
    let mut issued = 0;
    let mut burned = 0;
    let fee = (u128::from(OUTSIDE) * u128::from(c.fee_bps) / (10_000 * u128::from(PERIOD))) as u64;
    for n in 1..=HORIZON {
        // Other miners replace claimed principal. Their fee flow stays fixed,
        // so a larger uORE position competes for the same distributions.
        t.total_refined += fee;
        t.rewards_factor += Numeric::from_fraction(fee, t.total_unrefined);
        if c.exit_bps > 0 && n.is_multiple_of(25_000) {
            let q = Snapshot::read(n, &m, &t, s)
                .unwrap()
                .quote(c.exit_bps)
                .unwrap();
            let (out, tax) = m.claim_ore(&Clock::default(), &mut t, u64::from(c.exit_bps));
            assert_eq!((out, tax), (q.ore_out, q.fee));
            s -= q.shares_in;
            burned += q.shares_in;
            removed += q.unrefined;
            paid += out;
        }
        let old = m.ore_unrefined;
        let win = if n <= c.last_award && n.is_multiple_of(c.award_interval) {
            AWARD * c.award_interval
        } else {
            0
        };
        // Simulate ORE's checkpoint, including rounds with no award.
        m.update_rewards(&t);
        m.ore_unrefined += win;
        m.lifetime_rewards_ore += win;
        t.total_unrefined += win;
        total_won += win;
        let q = admission(n, old, &m, &t, s).unwrap();
        if s > 0 {
            let lhs = u128::from(q.after.backing) * u128::from(s);
            let rhs = u128::from(q.old_backing) * u128::from(q.after.supply);
            assert!(lhs >= rhs && lhs - rhs < u128::from(q.old_backing));
        }
        if win == 0 {
            assert_eq!(q.issued, 0);
        }
        issued += q.issued;
        s = q.after.supply;
        assert_eq!(issued - burned, s);
        assert_eq!(total_won - removed, m.ore_unrefined);
        assert_eq!(t.total_unrefined, OUTSIDE + m.ore_unrefined);
        if n.is_multiple_of(STEP) || (n == c.award_interval) {
            let (out, _) = {
                let mut x = m;
                let mut y = t;
                x.claim_ore(&Clock::default(), &mut y, 10_000)
            };
            assert_eq!(out, q.after.backing);
            let factor = t.rewards_factor.to_i80f48().to_bits() as f64 / (1u64 << 48) as f64;
            emit(n, q.after, factor, paid);
        }
    }
}

fn main() {
    println!("scenario,round,unrefined,refined,net_ore,shares,ore_per_share,fresh_reward_fraction,factor,exits_paid,minimum_shares");
    for c in [
        BASE,
        Scenario {
            name: "no_fees",
            fee_bps: 0,
            ..BASE
        },
        Scenario {
            name: "slow",
            fee_bps: 400,
            ..BASE
        },
        Scenario {
            name: "fast",
            fee_bps: 1600,
            ..BASE
        },
        Scenario {
            name: "stop",
            last_award: 100_000,
            ..BASE
        },
        Scenario {
            name: "exits",
            exit_bps: 1_000,
            ..BASE
        },
        Scenario {
            name: "bursts",
            award_interval: 100,
            ..BASE
        },
    ] {
        simulate(c, |n, q, factor, paid| {
            // A fresh standalone miner has 0.9 net ORE per unrefined ORE.
            let relative = 0.9 * whole(q.unrefined) / whole(q.backing);
            let rate = q.estimated_ore_per_share().unwrap();
            let min = q.quote(1).unwrap().shares_in;
            println!("{},{n},{:.11},{:.11},{:.11},{:.11},{rate:.12},{relative:.12},{factor:.14},{:.11},{:.11}",
                c.name,whole(q.unrefined),whole(q.refined),whole(q.backing),whole(q.supply),whole(paid),whole(min));
        });
    }
}
