use borsh::{BorshDeserialize, BorshSerialize};
use solana_program::{program_error::ProgramError, pubkey::Pubkey};

use crate::{accounting::Snapshot, Error};

// Local test fixture. These absolute slots deliberately preclude a live launch.
pub const FUNDING_START: u64 = 1;
pub const FUNDING_END: u64 = 100;
pub const MINING_END: u64 = 500;
pub const MINIMUM: u64 = 100_000_000;
pub const HARD_CAP: u64 = 1_000_000_000;
pub const MIN_SUBSCRIPTION: u64 = 10_000_000;
pub const MAX_SUBSCRIBERS: u32 = 64;
pub const SPEND_CAP: u64 = 90_000_000; // Includes miner rent and checkpoint fees.
pub const LAMPORTS_PER_SQUARE: u64 = 1_000_000;
pub const SQUARES: [bool; 25] = [true; 25];

pub const PILOT_FUNDING_SLOTS: u64 = 300;
pub const PILOT_MINING_SLOTS: u64 = 600;
pub const PILOT_SPEND_CAP: u64 = 35_000_000;

/// Fixed at initialization. No instruction can change the deadlines or sponsor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, BorshDeserialize, BorshSerialize)]
pub struct Terms {
    pub sponsor: Option<Pubkey>,
    pub funding_start: u64,
    pub funding_end: u64,
    pub mining_end: u64,
}

impl Terms {
    pub fn new(slot: u64) -> Result<Self, ProgramError> {
        if !cfg!(feature = "pilot") {
            return Ok(Self {
                sponsor: None,
                funding_start: FUNDING_START,
                funding_end: FUNDING_END,
                mining_end: MINING_END,
            });
        }
        // A pilot build without a designated public key cannot initialize.
        const SPONSOR: Option<Pubkey> = match option_env!("UORE_PILOT_SPONSOR") {
            Some(key) => Some(Pubkey::from_str_const(key)),
            None => None,
        };
        let sponsor = SPONSOR.ok_or(Error::SponsorRequired)?;
        let funding_end = slot
            .checked_add(PILOT_FUNDING_SLOTS)
            .ok_or(ProgramError::ArithmeticOverflow)?;
        let mining_end = funding_end
            .checked_add(PILOT_MINING_SLOTS)
            .ok_or(ProgramError::ArithmeticOverflow)?;
        Ok(Self {
            sponsor: Some(sponsor),
            funding_start: slot,
            funding_end,
            mining_end,
        })
    }

    pub fn check_sponsor(&self, wallet: &Pubkey) -> Result<(), ProgramError> {
        if self.sponsor.is_some_and(|s| s != *wallet) {
            return Err(Error::SponsorRequired.into());
        }
        Ok(())
    }

    pub fn spend_cap(&self) -> u64 {
        if self.sponsor.is_some() {
            PILOT_SPEND_CAP
        } else {
            SPEND_CAP
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, BorshDeserialize, BorshSerialize)]
pub enum Status {
    #[default]
    Open,
    Active,
    Impaired,
    Closed,
    Orphaned,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, BorshDeserialize, BorshSerialize)]
pub struct Vault {
    pub status: Status,
    pub signer_bump: u8,
    pub terms: Terms,
    pub contributions: u64,
    pub subscribers: u32,
    pub spent: u64,
    pub last_round: u64,
    /// Final distributable SOL, including withdrawals before settlement.
    pub refund_pool: u64,
    /// Cumulative SOL returned to receipt holders, excluding receipt rent.
    pub refunds_paid: u64,
    pub initial_supply: u64,
    pub last: Snapshot,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, BorshDeserialize, BorshSerialize)]
pub struct Receipt {
    pub start: u64,
    pub end: u64,
    pub sol_paid: u64,
}

impl Vault {
    pub fn can_deploy(&self, slot: u64, round: u64) -> bool {
        self.status == Status::Open
            && self.contributions >= MINIMUM
            && (self.terms.funding_end..self.terms.mining_end).contains(&slot)
            && (self.terms.sponsor.is_none() || self.last_round == 0)
            && round > self.last_round
    }

    pub fn can_settle(&self, slot: u64) -> bool {
        self.status == Status::Open
            && slot >= self.terms.funding_end
            && (self.contributions < MINIMUM || slot >= self.terms.mining_end)
    }
}
