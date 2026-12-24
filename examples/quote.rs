//! Offline accounting from one slot's raw account fields. No RPC or keypair.
use bytemuck::Zeroable;
use ore_api::state::{Miner, Treasury};
use steel::Numeric;
use uore::accounting::Snapshot;

fn factor(bits: &str) -> Result<Numeric, std::num::ParseIntError> {
    Ok(bytemuck::cast(bits.parse::<i128>()?.to_le_bytes()))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [slot, unrefined, refined, seen, global_u, global_r, current, supply, held, bps] =
        args.as_slice()
    else {
        return Err("expected slot miner_u miner_r miner_factor_bits treasury_u treasury_r treasury_factor_bits supply held bps".into());
    };
    let miner = Miner {
        ore_unrefined: unrefined.parse()?,
        ore_refined: refined.parse()?,
        rewards_factor: factor(seen)?,
        ..Miner::zeroed()
    };
    let treasury = Treasury {
        total_unrefined: global_u.parse()?,
        total_refined: global_r.parse()?,
        rewards_factor: factor(current)?,
        ..Treasury::zeroed()
    };
    let s = Snapshot::read(slot.parse()?, &miner, &treasury, supply.parse()?)?;
    let held = held.parse()?;
    println!(
        "slot={} unrefined={} refined={} pending={} backing={} raw_supply={}",
        s.slot, s.unrefined, s.refined, s.pending, s.backing, s.supply
    );
    let Some(rate) = s.estimated_ore_per_share() else {
        return Err("no positive backing or supply, settlement unavailable".into());
    };
    println!(
        "raw_held={held} estimated_ore={} estimated_ore_per_share={rate:.12}",
        s.entitlement(held)?
    );
    let q = s.quote(bps.parse()?)?;
    println!(
        "bps={bps} raw_cost={} fee={} expected_ore={}",
        q.shares_in, q.fee, q.ore_out
    );
    if held < q.shares_in {
        return Err("insufficient raw shares for this exit".into());
    }
    Ok(())
}
