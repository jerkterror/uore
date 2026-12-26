use ore_api::{
    consts::TOKEN_DECIMALS,
    state::{Miner, Treasury},
};
use solana_program::{
    account_info::AccountInfo, entrypoint::ProgramResult, program_error::ProgramError,
    program_option::COption, program_pack::Pack, pubkey::Pubkey,
};
use spl_token::state::{Account, Mint};
use steel::AccountDeserialize;

use crate::{
    accounting::Snapshot,
    instruction::{Action, Addresses},
    Error,
};

pub fn validate(accounts: &[AccountInfo], keys: &Addresses, action: Action) -> ProgramResult {
    let expected = keys.instruction(action, accounts.get(3).map(|a| *a.key))?;
    if accounts.len() != expected.accounts.len() {
        return Err(ProgramError::NotEnoughAccountKeys);
    }
    for (i, (a, meta)) in accounts.iter().zip(expected.accounts).enumerate() {
        if *a.key != meta.pubkey
            || (meta.is_writable && !a.is_writable)
            || accounts[..i].iter().any(|previous| previous.key == a.key)
        {
            return Err(Error::InvalidAccount.into());
        }
        if meta.is_signer && !a.is_signer {
            return Err(ProgramError::MissingRequiredSignature);
        }
        if [
            solana_system_interface::program::ID,
            ore_api::ID,
            spl_token::ID,
            spl_associated_token_account_client::program::ID,
        ]
        .contains(a.key)
            && !a.executable
        {
            return Err(ProgramError::IncorrectProgramId);
        }
    }
    if accounts[1].owner != &solana_system_interface::program::ID || !accounts[1].data_is_empty() {
        return Err(Error::InvalidAccount.into());
    }
    Ok(())
}

/// Check the length before calling Steel, whose decoder indexes the header.
pub fn ore<T: AccountDeserialize + Copy>(info: &AccountInfo) -> Result<T, ProgramError> {
    if info.owner != &ore_api::ID || info.data_len() != 8 + size_of::<T>() {
        return Err(ProgramError::InvalidAccountData);
    }
    T::try_from_bytes(&info.try_borrow_data()?).copied()
}

pub fn snapshot(
    slot: u64,
    miner: &AccountInfo,
    treasury: &AccountInfo,
    signer: &Pubkey,
    supply: u64,
) -> Result<Snapshot, ProgramError> {
    let m = ore::<Miner>(miner)?;
    if &m.authority != signer || m.checkpoint_id != m.round_id || m.sol_returned != 0 {
        return Err(Error::InconsistentOre.into());
    }
    Snapshot::read(slot, &m, &ore::<Treasury>(treasury)?, supply)
}

fn checked_mint(info: &AccountInfo) -> Result<Mint, ProgramError> {
    if info.owner != &spl_token::ID || info.data_len() != Mint::LEN {
        return Err(Error::InvalidAccount.into());
    }
    let mint = Mint::unpack(&info.try_borrow_data()?)?;
    if mint.decimals != TOKEN_DECIMALS {
        return Err(Error::InvalidAccount.into());
    }
    Ok(mint)
}

/// The share mint has a single issuance window and no freeze authority.
pub fn share_supply(info: &AccountInfo, signer: Pubkey, issued: bool) -> Result<u64, ProgramError> {
    let supply = checked_supply(
        info,
        if issued {
            COption::None
        } else {
            COption::Some(signer)
        },
    )?;
    if !issued && supply != 0 {
        return Err(Error::InvalidAccount.into());
    }
    Ok(supply)
}

pub fn continuous_supply(info: &AccountInfo, issuer: Pubkey) -> Result<u64, ProgramError> {
    checked_supply(info, COption::Some(issuer))
}

fn checked_supply(
    info: &AccountInfo,
    expected_authority: COption<Pubkey>,
) -> Result<u64, ProgramError> {
    let mint = checked_mint(info)?;
    if mint.freeze_authority.is_some() || mint.mint_authority != expected_authority {
        return Err(Error::InvalidAccount.into());
    }
    Ok(mint.supply)
}

pub fn token_balance(
    info: &AccountInfo,
    mint: &Pubkey,
    owner: &Pubkey,
) -> Result<u64, ProgramError> {
    if info.owner != &spl_token::ID || info.data_len() != Account::LEN {
        return Err(Error::InvalidAccount.into());
    }
    let account = Account::unpack(&info.try_borrow_data()?)?;
    if &account.owner != owner || &account.mint != mint {
        return Err(Error::InvalidAccount.into());
    }
    Ok(account.amount)
}

pub fn ore_mint(info: &AccountInfo) -> ProgramResult {
    checked_mint(info).map(|_| ())
}

pub fn ore_balance(info: &AccountInfo, owner: &Pubkey) -> Result<u64, ProgramError> {
    token_balance(info, &ore_api::consts::MINT_ADDRESS, owner)
}
