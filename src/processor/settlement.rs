use borsh::BorshDeserialize;
use ore_api::{
    consts::TOKEN_DECIMALS,
    state::{Miner, Treasury},
};
use solana_program::{
    entrypoint::ProgramResult, msg, program_error::ProgramError, rent::Rent, sysvar::Sysvar,
};
use solana_system_interface::{instruction as system, program::ID as SYSTEM};
use spl_token::instruction::{self as token, AuthorityType};

use super::{write, Context};
use crate::{
    accounting::{allocation, provisional_allocation, Snapshot},
    state::*,
    validation::{ore, share_supply, token_balance},
    Error,
};

impl Context<'_, '_> {
    // After the last possible deployment the signer can only receive more
    // SOL or pay receipts. Add payouts back to recover the gross pool.
    fn gross_pool(&self, v: &Vault) -> Result<u64, ProgramError> {
        self.accounts[1]
            .lamports()
            .checked_sub(Rent::get()?.minimum_balance(0))
            .ok_or(ProgramError::InsufficientFunds)?
            .checked_add(v.refunds_paid)
            .ok_or(ProgramError::ArithmeticOverflow)
    }

    pub(super) fn settle(&self, v: &mut Vault) -> ProgramResult {
        if !v.can_settle(self.slot) {
            return Err(Error::WrongPhase.into());
        }
        let a = self.accounts;
        let k = &self.keys;
        share_supply(&a[2], k.signer, false)?;
        if !a[3].data_is_empty() {
            return Err(Error::PendingRound.into());
        }
        let mut snapshot = if v.last_round == 0 {
            if !a[4].data_is_empty() {
                return Err(Error::InvalidAccount.into());
            }
            Snapshot {
                slot: self.slot,
                ..Snapshot::default()
            }
        } else {
            let miner = ore::<Miner>(&a[4])?;
            if miner.authority != k.signer
                || miner.round_id != v.last_round
                || miner.checkpoint_id != v.last_round
                || miner.sol_returned != 0
            {
                return Err(Error::PendingRound.into());
            }
            Snapshot::read(self.slot, &miner, &ore::<Treasury>(&a[5])?, 0)?
        };
        v.refund_pool = self.gross_pool(v)?;
        let supply = snapshot.backing;
        if supply > 0 {
            self.signed(token::mint_to_checked(
                &spl_token::ID,
                &k.mint,
                a[6].key,
                &k.signer,
                &[],
                supply,
                TOKEN_DECIMALS,
            )?)?;
        }
        self.signed(token::set_authority(
            &spl_token::ID,
            &k.mint,
            None,
            AuthorityType::MintTokens,
            &k.signer,
            &[],
        )?)?;
        if share_supply(&a[2], k.signer, true)? != supply
            || token_balance(&a[6], &k.mint, &k.signer)? != supply
        {
            return Err(Error::InvalidAccount.into());
        }
        snapshot.supply = supply;
        v.last = snapshot;
        v.initial_supply = supply;
        v.status = if supply == 0 {
            Status::Closed
        } else {
            Status::Active
        };
        msg!(
            "Settled vault={} slot={} supply={} lamports={}",
            k.vault,
            self.slot,
            supply,
            v.refund_pool
        );
        if supply == 0 {
            msg!("Closed vault={} slot={}", k.vault, self.slot);
        }
        Ok(())
    }

    fn receipt(&self) -> Result<Receipt, ProgramError> {
        let info = &self.accounts[4];
        if info.owner != &self.keys.program {
            return Err(ProgramError::IllegalOwner);
        }
        Ok(Receipt::try_from_slice(&info.try_borrow_data()?)?)
    }

    fn pay_sol(&self, v: &mut Vault, r: &mut Receipt) -> Result<u64, ProgramError> {
        let (pool, due) = if v.status == Status::Open {
            if !v.can_settle(self.slot) {
                return Err(Error::WrongPhase.into());
            }
            let pool = self.gross_pool(v)?;
            (
                pool,
                provisional_allocation(r.start, r.end, v.contributions, pool)?,
            )
        } else {
            (
                v.refund_pool,
                allocation(r.start, r.end, v.contributions, v.refund_pool)?,
            )
        };
        let amount = due
            .checked_sub(r.sol_paid)
            .ok_or(ProgramError::InvalidAccountData)?;
        if amount > 0 {
            v.refunds_paid = v
                .refunds_paid
                .checked_add(amount)
                .filter(|&paid| paid <= pool)
                .ok_or(ProgramError::InsufficientFunds)?;
            r.sol_paid = due;
            self.signed(system::transfer(
                &self.keys.signer,
                self.accounts[3].key,
                amount,
            ))?;
        }
        Ok(amount)
    }

    pub(super) fn claim_sol(&self, v: &mut Vault) -> ProgramResult {
        let mut r = self.receipt()?;
        let lamports = self.pay_sol(v, &mut r)?;
        if lamports == 0 {
            return Err(Error::NothingDue.into());
        }
        write(&self.accounts[4], &r)?;
        msg!(
            "Claimed SOL vault={} slot={} owner={} lamports={} receipt_paid={}",
            self.keys.vault,
            self.slot,
            self.accounts[3].key,
            lamports,
            r.sol_paid
        );
        Ok(())
    }

    pub(super) fn collect(&self, v: &mut Vault) -> ProgramResult {
        if v.status == Status::Open {
            return Err(Error::WrongPhase.into());
        }
        let a = self.accounts;
        let k = &self.keys;
        let owner = &a[3];
        let info = &a[4];
        let mut r = self.receipt()?;
        let shares = allocation(r.start, r.end, v.contributions, v.initial_supply)?;
        if shares > 0 {
            token_balance(&a[6], &k.mint, owner.key)?;
            self.signed(token::transfer_checked(
                &spl_token::ID,
                a[5].key,
                &k.mint,
                a[6].key,
                &k.signer,
                &[],
                shares,
                TOKEN_DECIMALS,
            )?)?;
        }
        let lamports = self.pay_sol(v, &mut r)?;
        // Return receipt rent. No new receipts can be created after funding.
        let total = owner
            .lamports()
            .checked_add(info.lamports())
            .ok_or(ProgramError::ArithmeticOverflow)?;
        **owner.try_borrow_mut_lamports()? = total;
        **info.try_borrow_mut_lamports()? = 0;
        info.resize(0)?;
        info.assign(&SYSTEM);
        msg!(
            "Collected vault={} slot={} owner={} shares={} lamports={}",
            k.vault,
            self.slot,
            owner.key,
            shares,
            lamports
        );
        Ok(())
    }
}
