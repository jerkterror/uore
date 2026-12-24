use ore_api::{
    consts::TOKEN_DECIMALS,
    state::{Miner, Treasury},
};
use solana_program::{
    account_info::AccountInfo, entrypoint::ProgramResult, program_error::ProgramError,
    program_option::COption, program_pack::Pack, pubkey::Pubkey,
};
use spl_token_2022::{
    extension::{
        scaled_ui_amount::ScaledUiAmountConfig, BaseStateWithExtensions, ExtensionType,
        StateWithExtensions,
    },
    state::{Account, Mint},
};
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
            spl_token_2022::ID,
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

pub fn share_mint(
    info: &AccountInfo,
    signer: Pubkey,
    issued: bool,
) -> Result<(u64, f64), ProgramError> {
    let data = info.try_borrow_data()?;
    let mint = StateWithExtensions::<Mint>::unpack(&data)?;
    let expected_authority = if issued {
        COption::None
    } else {
        COption::Some(signer)
    };
    if info.owner != &spl_token_2022::ID
        || mint.base.decimals != TOKEN_DECIMALS
        || mint.base.freeze_authority.is_some()
        || mint.base.mint_authority != expected_authority
        || (!issued && mint.base.supply != 0)
        || mint.get_extension_types()? != [ExtensionType::ScaledUiAmount]
    {
        return Err(Error::InvalidAccount.into());
    }
    let config = mint.get_extension::<ScaledUiAmountConfig>()?;
    let scale = f64::from(config.multiplier);
    if Option::<Pubkey>::from(config.authority) != Some(signer)
        || !scale.is_normal()
        || scale <= 0.0
        || scale != f64::from(config.new_multiplier)
        || i64::from(config.new_multiplier_effective_timestamp) != 0
    {
        return Err(Error::InvalidAccount.into());
    }
    Ok((mint.base.supply, scale))
}

pub fn share_balance(
    info: &AccountInfo,
    mint: &Pubkey,
    owner: &Pubkey,
) -> Result<u64, ProgramError> {
    let data = info.try_borrow_data()?;
    let account = StateWithExtensions::<Account>::unpack(&data)?;
    if info.owner != &spl_token_2022::ID
        || &account.base.owner != owner
        || &account.base.mint != mint
        || account
            .get_extension_types()?
            .iter()
            .any(|t| *t != ExtensionType::ImmutableOwner)
    {
        return Err(Error::InvalidAccount.into());
    }
    Ok(account.base.amount)
}

pub fn ore_mint(info: &AccountInfo) -> ProgramResult {
    if info.owner != &spl_token::ID
        || spl_token::state::Mint::unpack(&info.try_borrow_data()?)?.decimals != TOKEN_DECIMALS
    {
        return Err(Error::InvalidAccount.into());
    }
    Ok(())
}

pub fn ore_balance(info: &AccountInfo, owner: &Pubkey) -> Result<u64, ProgramError> {
    let a = spl_token::state::Account::unpack(&info.try_borrow_data()?)?;
    if info.owner != &spl_token::ID || &a.owner != owner || a.mint != ore_api::consts::MINT_ADDRESS
    {
        return Err(Error::InvalidAccount.into());
    }
    Ok(a.amount)
}
