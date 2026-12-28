//! Net backing, share issuance and redemption quotes in integer ORE and share units.
use ore_api::{
    consts::DENOMINATOR_BPS,
    state::{Miner, Treasury},
};
use solana_program::program_error::ProgramError;

/// Preserve the custom error codes used by the on-chain pricing checks.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InconsistentOre = 2,
    Unavailable,
    PartialFinalBurn,
    ZeroOutput,
    Expired,
    Slippage,
}

impl From<Error> for ProgramError {
    fn from(error: Error) -> Self {
        Self::Custom(error as u32)
    }
}

type Result<T> = std::result::Result<T, ProgramError>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Snapshot {
    pub slot: u64,
    pub unrefined: u64,
    /// Includes realizable pending rewards.
    pub refined: u64,
    pub pending: u64,
    pub global_unrefined: u64,
    pub backing: u64,
    pub supply: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Redemption {
    pub bps: u16,
    pub max_shares_in: u64,
    pub min_ore_out: u64,
    pub expiry_slot: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Quote {
    pub shares_in: u64,
    pub unrefined: u64,
    pub refined: u64,
    pub fee: u64,
    pub ore_out: u64,
}

fn fee(claim: u64, global: u64) -> Result<u64> {
    if claim > global {
        return Err(Error::InconsistentOre.into());
    }
    Ok(if claim > 0 && claim < global {
        (claim / 10).max(1)
    } else {
        0
    })
}

fn floor(a: u64, b: u64, divisor: u64) -> Result<u64> {
    // Products of two u64s fit in u128.
    let n = (u128::from(a) * u128::from(b))
        .checked_div(u128::from(divisor))
        .ok_or(ProgramError::InvalidArgument)?;
    u64::try_from(n).map_err(|_| ProgramError::ArithmeticOverflow)
}

impl Snapshot {
    pub fn read(slot: u64, miner: &Miner, treasury: &Treasury, supply: u64) -> Result<Self> {
        let current = treasury.rewards_factor.to_i80f48().to_bits();
        let seen = miner.rewards_factor.to_i80f48().to_bits();
        if seen < 0 || current < seen {
            return Err(Error::InconsistentOre.into());
        }
        // Steel Numeric is signed I80F48. Multiplication by an integer leaves
        // exactly 48 fractional bits, which ORE discards once per update.
        let unrefined = miner.ore_unrefined;
        let accrued = (current - seen)
            .checked_mul(i128::from(unrefined))
            .ok_or(ProgramError::ArithmeticOverflow)?;
        let pending = u64::try_from(accrued >> 48).map_err(|_| ProgramError::ArithmeticOverflow)?;
        let refined = miner
            .ore_refined
            .checked_add(pending)
            .ok_or(ProgramError::ArithmeticOverflow)?;
        if refined > treasury.total_refined {
            return Err(Error::InconsistentOre.into());
        }
        let global_unrefined = treasury.total_unrefined;
        let backing = (unrefined - fee(unrefined, global_unrefined)?)
            .checked_add(refined)
            .ok_or(ProgramError::ArithmeticOverflow)?;
        Ok(Self {
            slot,
            unrefined,
            refined,
            pending,
            global_unrefined,
            backing,
            supply,
        })
    }

    pub fn entitlement(&self, shares: u64) -> Result<u64> {
        if shares > self.supply {
            return Err(ProgramError::InvalidArgument);
        }
        floor(shares, self.backing, self.supply)
    }

    /// Approximate net ORE per whole liquORE for clients. Settlement uses integer amounts.
    #[cfg(not(target_os = "solana"))]
    pub fn estimated_ore_per_share(&self) -> Option<f64> {
        if self.supply == 0 || self.backing == 0 {
            return None;
        }
        Some(self.backing as f64 / self.supply as f64)
    }

    pub fn quote(&self, bps: u16) -> Result<Quote> {
        let bps = u64::from(bps);
        if !(1..=DENOMINATOR_BPS).contains(&bps) {
            return Err(ProgramError::InvalidArgument);
        }
        if self.supply == 0 || self.backing == 0 {
            return Err(Error::Unavailable.into());
        }
        let shares_in = (u128::from(self.supply) * u128::from(bps))
            .div_ceil(u128::from(DENOMINATOR_BPS)) as u64;
        if bps < DENOMINATOR_BPS && shares_in == self.supply {
            return Err(Error::PartialFinalBurn.into());
        }
        // The pinned ORE implementation itself multiplies in u64.
        let portion = |n: u64| {
            n.checked_mul(bps)
                .map(|v| v / DENOMINATOR_BPS)
                .ok_or(ProgramError::ArithmeticOverflow)
        };
        let unrefined = portion(self.unrefined)?;
        let refined = portion(self.refined)?;
        let fee = fee(unrefined, self.global_unrefined)?;
        let ore_out = refined
            .checked_add(unrefined)
            .ok_or(ProgramError::ArithmeticOverflow)?
            - fee;
        if ore_out == 0 {
            return Err(Error::ZeroOutput.into());
        }
        Ok(Quote {
            shares_in,
            unrefined,
            refined,
            fee,
            ore_out,
        })
    }

    /// Check the burn before claiming. The program enforces minimum output on the measured transfer.
    pub fn check_burn(&self, request: Redemption, balance: u64) -> Result<Quote> {
        if self.slot > request.expiry_slot {
            return Err(Error::Expired.into());
        }
        let quote = self.quote(request.bps)?;
        if quote.shares_in > request.max_shares_in {
            return Err(Error::Slippage.into());
        }
        if quote.shares_in > balance {
            return Err(ProgramError::InsufficientFunds);
        }
        Ok(quote)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Admission {
    pub won: u64,
    pub old_backing: u64,
    pub issued: u64,
    pub after: Snapshot,
}

/// The checkpoint credited the old position's pending rewards *before* adding
/// the win. Revalue the old position alone with the same live treasury factor.
/// Exclude the win from both the miner and global unrefined balances so the
/// full-exit fee exception is evaluated consistently on both sides.
pub fn admission(
    slot: u64,
    remaining_u: u64,
    miner: &Miner,
    treasury: &Treasury,
    supply: u64,
) -> Result<Admission> {
    let won = miner
        .ore_unrefined
        .checked_sub(remaining_u)
        .ok_or(Error::InconsistentOre)?;
    let mut after = Snapshot::read(slot, miner, treasury, supply)?;
    let mut old_miner = *miner;
    old_miner.ore_unrefined = remaining_u;
    let mut old_treasury = *treasury;
    old_treasury.total_unrefined = treasury
        .total_unrefined
        .checked_sub(won)
        .ok_or(Error::InconsistentOre)?;
    let old = Snapshot::read(slot, &old_miner, &old_treasury, supply)?;
    let added = after
        .backing
        .checked_sub(old.backing)
        .ok_or(Error::InconsistentOre)?;
    let issued = if supply == 0 {
        // A direct SPL burn can strand the old miner. Never give it to the next epoch.
        if old.unrefined != 0 || old.refined != 0 {
            return Err(Error::Unavailable.into());
        }
        added
    } else if won == 0 {
        0
    } else {
        let raw = (u128::from(added) * u128::from(supply))
            .checked_div(u128::from(old.backing))
            .ok_or(Error::Unavailable)?;
        u64::try_from(raw).map_err(|_| ProgramError::ArithmeticOverflow)?
    };
    // Keep the floor even for a result below one raw share. Rounding up
    // dilutes holders, and refusing to settle would block existing exits.
    after.supply = supply
        .checked_add(issued)
        .ok_or(ProgramError::ArithmeticOverflow)?;
    Ok(Admission {
        won,
        old_backing: old.backing,
        issued,
        after,
    })
}
