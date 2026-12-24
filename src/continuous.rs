//! Accounting for the opt-in, single-miner experiment. All amounts are base units.
use borsh::{BorshDeserialize, BorshSerialize};
use ore_api::state::{Miner, Treasury};
use solana_program::{program_error::ProgramError, pubkey::Pubkey};

use crate::{accounting::Snapshot, state::Status, Error};

/// Time limit relative to the end of the round in which funding occurred.
pub const DEPLOY_GRACE: u64 = 1_200;
/// Rehearsal cap per batch, including miner rent and checkpoint top-ups.
pub const ROUND_CAP: u64 = 35_000_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, BorshDeserialize, BorshSerialize)]
pub struct Pool {
    pub signer_bump: u8,
    pub status: Status,
    pub settled_round: u64,
    /// Zero means there is no outstanding deployment.
    pub mining_round: u64,
    /// Only admitted balances. Its unrefined amount tracks claims during mining.
    pub last: Snapshot,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, BorshDeserialize, BorshSerialize)]
pub enum Phase {
    #[default]
    Funding,
    Mining,
    Checkpointed,
    Final,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, BorshDeserialize, BorshSerialize)]
pub struct Batch {
    pub round: u64,
    pub payer: Pubkey,
    pub deadline: u64,
    pub phase: Phase,
    pub contributions: u64,
    pub receipts: u32,
    pub spent: u64,
    pub returned_before: u64,
    pub returned: u64,
    pub refunds_paid: u64,
    pub won: u64,
    pub issued: u64,
    pub distributed: u64,
}

impl Batch {
    pub fn refunds(&self) -> Result<u64, ProgramError> {
        self.contributions
            .checked_sub(self.spent)
            .and_then(|v| v.checked_add(self.returned))
            .ok_or(ProgramError::ArithmeticOverflow)
    }
}

impl Pool {
    /// The miner may be mining the next round while its existing rewards
    /// remain claimable. Once ORE checkpoints, neither Sync nor Redeem may
    /// use its enlarged balances before the corresponding shares exist.
    pub fn check_live(&self, m: &Miner) -> Result<(), ProgramError> {
        if self.mining_round != 0 && m.checkpoint_id == self.mining_round {
            return Err(Error::FinalizeRequired.into());
        }
        let expected = if self.mining_round == 0 {
            self.settled_round
        } else {
            self.mining_round
        };
        if m.round_id != expected
            || m.checkpoint_id != self.settled_round
            || m.ore_unrefined != self.last.unrefined
            || m.sol_returned != 0
        {
            return Err(Error::InconsistentOre.into());
        }
        Ok(())
    }

    pub fn observe(&mut self, live: Snapshot) {
        self.status = if live.supply == 0 {
            if live.unrefined == 0 && live.refined == 0 {
                Status::Open
            } else {
                Status::Orphaned
            }
        } else if live.backing == 0 {
            Status::Impaired
        } else {
            Status::Active
        };
        self.last = live;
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
) -> Result<Admission, ProgramError> {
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
        // A direct SPL burn can strand the old miner. Never give it to the next batch.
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
