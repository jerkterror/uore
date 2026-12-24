use ore_api::{
    consts::TOKEN_DECIMALS,
    state::{Board, Config, Miner, Round, Treasury},
};
use solana_program::program_pack::Pack;
use solana_program::{
    entrypoint::ProgramResult, msg, program::invoke_signed, program_error::ProgramError,
    pubkey::Pubkey, rent::Rent, sysvar::Sysvar,
};
use solana_system_interface::{instruction as system, program::ID as SYSTEM};
use spl_associated_token_account_client::instruction::create_associated_token_account_idempotent;
use spl_token::{instruction::initialize_mint2, state::Mint};

use super::{invoke, write, Context};
use crate::{
    state::*,
    validation::{ore, ore_balance, ore_mint, share_supply, token_balance},
    Error,
};

impl Context<'_, '_> {
    /// Top up, allocate and assign separately so a pre-funded PDA still works.
    pub(super) fn create(
        &self,
        index: usize,
        owner: &Pubkey,
        seeds: &[&[u8]],
        size: usize,
    ) -> ProgramResult {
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
        let terms = Terms::new(self.slot)?;
        terms.check_sponsor(a[3].key)?;
        if self.slot >= terms.funding_end {
            return Err(Error::WrongPhase.into());
        }
        let vault = Vault {
            signer_bump: self.keys.bump,
            terms,
            ..Vault::default()
        };
        self.initialize_accounts(&vault, self.keys.signer)
    }

    pub(super) fn initialize_accounts<T: borsh::BorshSerialize>(
        &self,
        vault: &T,
        authority: Pubkey,
    ) -> ProgramResult {
        let a = self.accounts;
        let k = &self.keys;
        ore_mint(&a[6])?;
        ore::<Board>(&a[7])?;
        ore::<Treasury>(&a[8])?;
        self.create(0, &k.program, &[b"vault"], borsh::object_length(vault)?)?;
        self.create(2, &spl_token::ID, &[b"mint"], Mint::LEN)?;
        invoke(
            &initialize_mint2(&spl_token::ID, &k.mint, &authority, None, TOKEN_DECIMALS)?,
            a,
        )?;
        let rent = Rent::get()?
            .minimum_balance(0)
            .saturating_sub(a[1].lamports());
        if rent > 0 {
            invoke(&system::transfer(a[3].key, &k.signer, rent), a)?;
        }
        for mint in [k.mint, ore_api::consts::MINT_ADDRESS] {
            invoke(
                &create_associated_token_account_idempotent(
                    a[3].key,
                    &k.signer,
                    &mint,
                    &spl_token::ID,
                ),
                a,
            )?;
        }
        share_supply(&a[2], authority, false)?;
        token_balance(&a[4], &k.mint, &k.signer)?;
        ore_balance(&a[5], &k.signer)?;
        write(&a[0], vault)
    }

    pub(super) fn subscribe(&self, v: &mut Vault, lamports: u64) -> ProgramResult {
        if v.status != Status::Open
            || !(v.terms.funding_start..v.terms.funding_end).contains(&self.slot)
        {
            return Err(Error::WrongPhase.into());
        }
        v.terms.check_sponsor(self.accounts[3].key)?;
        if v.terms.sponsor.is_some() && (lamports != MINIMUM || v.subscribers != 0) {
            return Err(Error::FundingLimit.into());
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
        share_supply(&a[2], self.keys.signer, false)?;
        let receipt = Receipt {
            start: v.contributions,
            end,
            sol_paid: 0,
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
        let [_, _, _, automation, board, config, miner, round_info, treasury, _, _] = a else {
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
        let debit = self.mine(round)?;
        v.spent = v
            .spent
            .checked_add(debit)
            .ok_or(ProgramError::ArithmeticOverflow)?;
        if v.spent > v.terms.spend_cap() || v.spent > v.contributions {
            return Err(Error::SpendLimit.into());
        }
        v.last_round = round;
        Ok(())
    }

    pub(super) fn mine(&self, round: u64) -> Result<u64, ProgramError> {
        let signer = &self.accounts[1];
        let before = signer.lamports();
        self.signed(self.keys.deploy(round))?;
        let debit = before
            .checked_sub(signer.lamports())
            .ok_or(Error::SpendLimit)?;
        if debit == 0 {
            return Err(Error::SpendLimit.into());
        }
        let m = ore::<Miner>(&self.accounts[6])?;
        if m.authority != self.keys.signer
            || m.round_id != round
            || m.auto_return != 1
            || m.sol != SQUARES.map(|selected| if selected { LAMPORTS_PER_SQUARE } else { 0 })
        {
            return Err(Error::InconsistentOre.into());
        }
        msg!(
            "Deployed vault={} slot={} round={} lamports={}",
            self.keys.vault,
            self.slot,
            round,
            debit
        );
        Ok(debit)
    }
}
