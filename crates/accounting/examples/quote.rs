//! Offline pricing at one accounting boundary. Inputs use the supply after any
//! required reward funding. The actual transfer and burn limits apply on chain.
use bytemuck::Zeroable;
use liquore_accounting::Snapshot;
use ore_api::{
    consts::{ONE_ORE, TOKEN_DECIMALS},
    state::{Miner, Treasury},
};
use steel::Numeric;

fn factor(bits: &str) -> Result<Numeric, std::num::ParseIntError> {
    Ok(bytemuck::cast(bits.parse::<i128>()?.to_le_bytes()))
}

fn units(raw: u64) -> String {
    let whole = raw / ONE_ORE;
    let fraction = raw % ONE_ORE;
    let digits = TOKEN_DECIMALS as usize;
    format!("{whole}.{fraction:0digits$}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (slot, miner, treasury, supply, held, bps) = match args.as_slice() {
        [] => {
            println!("Example from the technical guide (illustrative amounts)");
            let miner = Miner {
                ore_unrefined: 1_000 * ONE_ORE,
                ore_refined: 225 * ONE_ORE,
                ..Miner::zeroed()
            };
            let treasury = Treasury {
                total_unrefined: 100_000 * ONE_ORE,
                total_refined: 500 * ONE_ORE,
                ..Treasury::zeroed()
            };
            (42, miner, treasury, 1_000 * ONE_ORE, 5 * ONE_ORE, 50)
        }
        [slot, u, r, seen, global_u, global_r, current, supply, held, bps] => {
            let miner = Miner {
                ore_unrefined: u.parse()?,
                ore_refined: r.parse()?,
                rewards_factor: factor(seen)?,
                ..Miner::zeroed()
            };
            let treasury = Treasury {
                total_unrefined: global_u.parse()?,
                total_refined: global_r.parse()?,
                rewards_factor: factor(current)?,
                ..Treasury::zeroed()
            };
            (slot.parse()?, miner, treasury, supply.parse()?, held.parse()?, bps.parse()?)
        }
        _ => return Err("expected no arguments or slot miner_u miner_r miner_factor_bits treasury_u treasury_r treasury_factor_bits supply held bps".into()),
    };
    let s = Snapshot::read(slot, &miner, &treasury, supply)?;
    let rate = s
        .estimated_ore_per_share()
        .ok_or("no positive backing or supply")?;
    let q = s.quote(bps)?;
    if held > supply || held < q.shares_in {
        return Err("invalid or insufficient share balance".into());
    }
    println!(
        "Pool          {} unrefined + {} refined ORE",
        units(s.unrefined),
        units(s.refined)
    );
    println!(
        "Net backing   {} ORE for {} shares",
        units(s.backing),
        units(supply)
    );
    println!("Rate          {rate:.11} ORE per liquORE");
    println!("Claim         {bps} bps of the pool");
    println!("Burn          {} liquORE", units(q.shares_in));
    println!("Native fee    {} ORE", units(q.fee));
    println!("Receive       {} ORE", units(q.ore_out));
    Ok(())
}
