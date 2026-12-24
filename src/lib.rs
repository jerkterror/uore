//! Single-series uORE local prototype.
pub mod accounting;
pub mod instruction;
mod processor;
pub mod state;
mod validation;

use solana_program::program_error::ProgramError;

#[cfg(not(feature = "no-entrypoint"))]
solana_program::entrypoint!(process_instruction);
pub use processor::process_instruction;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    WrongPhase = 1,
    InconsistentOre,
    Unavailable,
    PartialFinalBurn,
    ZeroOutput,
    Expired,
    Slippage,
    FundingLimit,
    SpendLimit,
    PendingRound,
    InvalidAccount,
    UnsettledExit,
    NothingDue,
    SponsorRequired,
}

impl From<Error> for ProgramError {
    fn from(error: Error) -> Self {
        Self::Custom(error as u32)
    }
}
