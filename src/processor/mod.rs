mod active;
mod funding;
mod rounds;
mod settlement;

use borsh::{BorshDeserialize, BorshSerialize};
use solana_program::{
    account_info::AccountInfo,
    clock::Clock,
    entrypoint::ProgramResult,
    instruction::Instruction,
    program::{invoke, invoke_signed},
    program_error::ProgramError,
    pubkey::Pubkey,
    sysvar::Sysvar,
};

use crate::{
    instruction::{Action, Addresses},
    state::Vault,
    validation, Error,
};

struct Context<'a, 'info> {
    keys: Addresses,
    accounts: &'a [AccountInfo<'info>],
    slot: u64,
}

impl Context<'_, '_> {
    fn signed(&self, instruction: Instruction) -> ProgramResult {
        let k = &self.keys;
        invoke_signed(
            &instruction,
            self.accounts,
            &[&[b"signer", k.vault.as_ref(), &[k.bump]]],
        )
    }
}

fn write<T: BorshSerialize>(info: &AccountInfo, value: &T) -> ProgramResult {
    value.serialize(&mut &mut info.try_borrow_mut_data()?[..])?;
    Ok(())
}

pub fn process_instruction(
    program: &Pubkey,
    accounts: &[AccountInfo],
    data: &[u8],
) -> ProgramResult {
    let action = Action::try_from_slice(data).map_err(|_| ProgramError::InvalidInstructionData)?;
    let keys = Addresses::new(*program);
    validation::validate(accounts, &keys, action)?;
    let ctx = Context {
        keys,
        accounts,
        slot: Clock::get()?.slot,
    };
    if cfg!(feature = "continuous") {
        return ctx.continuous(action);
    }
    let state = &accounts[0];
    if action == Action::Initialize {
        return ctx.initialize();
    }
    if state.owner != program {
        return Err(ProgramError::IllegalOwner);
    }
    let mut vault = Vault::try_from_slice(&state.try_borrow_data()?)?;
    if vault.signer_bump != ctx.keys.bump {
        return Err(Error::InvalidAccount.into());
    }
    match action {
        Action::Initialize => return Err(ProgramError::InvalidInstructionData),
        Action::Subscribe { lamports } => ctx.subscribe(&mut vault, lamports)?,
        Action::Deploy { round } => ctx.deploy(&mut vault, round)?,
        Action::Settle => ctx.settle(&mut vault)?,
        Action::Collect => ctx.collect(&mut vault)?,
        Action::ClaimSol => ctx.claim_sol(&mut vault)?,
        Action::Sync => ctx.sync(&mut vault)?,
        Action::Redeem(request) => ctx.redeem(&mut vault, request)?,
        _ => return Err(Error::WrongBuild.into()),
    }
    write(state, &vault)
}
