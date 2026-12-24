use ore_api::{
    consts::TOKEN_DECIMALS,
    state::{Board, Config, Miner, Round, Treasury},
};
use solana_program::{
    entrypoint::ProgramResult, msg, program::invoke_signed, program_error::ProgramError,
    pubkey::Pubkey, rent::Rent, sysvar::Sysvar,
};
use solana_system_interface::{instruction as system, program::ID as SYSTEM};
use spl_associated_token_account_client::instruction::create_associated_token_account_idempotent;
use spl_token_2022::{
    extension::{scaled_ui_amount::instruction as scaled, ExtensionType},
    instruction::initialize_mint2,
    state::Mint,
    ID as SHARES,
};

use super::{invoke, write, Context};
use crate::{
    state::*,
    validation::{ore, ore_balance, ore_mint, share_balance, share_mint},
    Error,
};

impl Context<'_, '_> {
    /// Top up, allocate and assign separately so a pre-funded PDA still works.
    fn create(&self, index: usize, owner: &Pubkey, seeds: &[&[u8]], size: usize) -> ProgramResult {
        let info = &self.accounts[index];
        let payer = self.accounts[3].key;
        let (address, bump) = Pubkey::find_program_address(seeds, &self.keys.program);
        if *info.key != address || info.owner != &SYSTEM || !info.data_is_empty() {
            return Err(ProgramError::AccountAlreadyInitialized);
        }
        let top_up = Rent::get()?
            .minimum_balance(size)
            .saturating_sub(info.lamports());
        if top_up > 0 {
            invoke(&system::transfer(payer, info.key, top_up), self.accounts)?;
        }
        let bump = [bump];
        let mut seeds = seeds.to_vec();
        seeds.push(&bump);
        invoke_signed(
            &system::allocate(info.key, size as u64),
            self.accounts,
            &[&seeds],
        )?;
        invoke_signed(&system::assign(info.key, owner), self.accounts, &[&seeds])
    }

    pub(super) fn initialize(&self) -> ProgramResult {
        let a = self.accounts;
        let k = &self.keys;
        if self.slot >= FUNDING_END {
            return Err(Error::WrongPhase.into());
        }
        ore_mint(&a[6])?;
        ore::<Board>(&a[7])?;
        ore::<Treasury>(&a[8])?;
        let vault = Vault {
            signer_bump: k.bump,
            ..Vault::default()
        };
        self.create(0, &k.program, &[b"vault"], borsh::object_length(&vault)?)?;
        let size =
            ExtensionType::try_calculate_account_len::<Mint>(&[ExtensionType::ScaledUiAmount])?;
        self.create(2, &SHARES, &[b"mint"], size)?;
        invoke(
            &scaled::initialize(&SHARES, &k.mint, Some(k.signer), 1.0)?,
            a,
        )?;
        invoke(
            &initialize_mint2(&SHARES, &k.mint, &k.signer, None, TOKEN_DECIMALS)?,
            a,
        )?;
        let rent = Rent::get()?
            .minimum_balance(0)
            .saturating_sub(a[1].lamports());
        if rent > 0 {
            invoke(&system::transfer(a[3].key, &k.signer, rent), a)?;
        }
        for (mint, token) in [
            (k.mint, SHARES),
            (ore_api::consts::MINT_ADDRESS, spl_token::ID),
        ] {
            invoke(
                &create_associated_token_account_idempotent(a[3].key, &k.signer, &mint, &token),
                a,
            )?;
        }
        share_mint(&a[2], k.signer, false)?;
        share_balance(&a[4], &k.mint, &k.signer)?;
        ore_balance(&a[5], &k.signer)?;
        write(&a[0], &vault)
    }

    pub(super) fn subscribe(&self, v: &mut Vault, lamports: u64) -> ProgramResult {
        if v.status != Status::Open || !(FUNDING_START..FUNDING_END).contains(&self.slot) {
            return Err(Error::WrongPhase.into());
        }
        let end = v
            .contributions
            .checked_add(lamports)
            .ok_or(ProgramError::ArithmeticOverflow)?;
        if lamports < MIN_SUBSCRIPTION || end > HARD_CAP || v.subscribers >= MAX_SUBSCRIBERS {
            return Err(Error::FundingLimit.into());
        }
        let a = self.accounts;
        let owner = a[3].key;
        share_mint(&a[2], self.keys.signer, false)?;
        let receipt = Receipt {
            start: v.contributions,
            end,
        };
        self.create(
            4,
            &self.keys.program,
            &[b"receipt", owner.as_ref()],
            borsh::object_length(&receipt)?,
        )?;
        write(&a[4], &receipt)?;
        invoke(&system::transfer(owner, &self.keys.signer, lamports), a)?;
        v.contributions = end;
        v.subscribers += 1;
        msg!(
            "Subscribed vault={} slot={} owner={} lamports={}",
            self.keys.vault,
            self.slot,
            owner,
            lamports
        );
        Ok(())
    }

    pub(super) fn deploy(&self, v: &mut Vault, round: u64) -> ProgramResult {
        if !v.can_deploy(self.slot, round) {
            return Err(Error::WrongPhase.into());
        }
        let a = self.accounts;
        let [_, signer, _, automation, board, config, miner, round_info, treasury, _, _] = a else {
            return Err(ProgramError::NotEnoughAccountKeys);
        };
        let board = ore::<Board>(board)?;
        if board.round_id != round
            || board.end_slot == u64::MAX
            || !(board.start_slot..board.end_slot).contains(&self.slot)
            || ore::<Round>(round_info)?.id != round
            || !automation.data_is_empty()
        {
            return Err(Error::InvalidAccount.into());
        }
        ore::<Config>(config)?;
        ore::<Treasury>(treasury)?;
        if v.last_round == 0 {
            if !miner.data_is_empty() {
                return Err(Error::InvalidAccount.into());
            }
        } else {
            let m = ore::<Miner>(miner)?;
            if m.authority != self.keys.signer
                || m.round_id != v.last_round
                || m.checkpoint_id != v.last_round
            {
                return Err(Error::PendingRound.into());
            }
        }
        let before = signer.lamports();
        self.signed(self.keys.deploy(round))?;
        let debit = before
            .checked_sub(signer.lamports())
            .ok_or(Error::SpendLimit)?;
        v.spent = v
            .spent
            .checked_add(debit)
            .ok_or(ProgramError::ArithmeticOverflow)?;
        // Enforce the actual debit including rent and checkpoint top-ups.
        if v.spent > SPEND_CAP || v.spent > v.contributions || debit == 0 {
            return Err(Error::SpendLimit.into());
        }
        let m = ore::<Miner>(miner)?;
        if m.authority != self.keys.signer
            || m.round_id != round
            || m.auto_return != 1
            || m.sol != SQUARES.map(|selected| if selected { LAMPORTS_PER_SQUARE } else { 0 })
        {
            return Err(Error::InconsistentOre.into());
        }
        v.last_round = round;
        msg!(
            "Deployed vault={} slot={} round={} lamports={}",
            self.keys.vault,
            self.slot,
            round,
            debit
        );
        Ok(())
    }
}
