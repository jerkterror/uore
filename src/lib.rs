//! Local uORE prototypes. Continuous issuance requires a separate program ID.
pub mod accounting;
pub mod continuous;
pub mod instruction;
mod processor;
pub mod state;
mod validation;

use solana_program::program_error::ProgramError;

#[cfg(all(target_os = "solana", feature = "continuous", feature = "pilot"))]
compile_error!("continuous and pilot are separate program builds");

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
    FinalizeRequired,
    WrongBuild,
}

impl From<Error> for ProgramError {
    fn from(error: Error) -> Self {
        Self::Custom(error as u32)
    }
}
