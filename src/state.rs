use borsh::{BorshDeserialize, BorshSerialize};

use crate::accounting::Snapshot;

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
    pub contributions: u64,
    pub subscribers: u32,
    pub spent: u64,
    pub last_round: u64,
    pub refund_pool: u64,
    pub initial_supply: u64,
    pub last: Snapshot,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, BorshDeserialize, BorshSerialize)]
pub struct Receipt {
    pub start: u64,
    pub end: u64,
}

impl Vault {
    pub fn can_deploy(&self, slot: u64, round: u64) -> bool {
        self.status == Status::Open
            && self.contributions >= MINIMUM
            && (FUNDING_END..MINING_END).contains(&slot)
            && round > self.last_round
    }

    pub fn can_settle(&self, slot: u64) -> bool {
        self.status == Status::Open
            && slot >= FUNDING_END
            && (self.contributions < MINIMUM || slot >= MINING_END)
    }
}
