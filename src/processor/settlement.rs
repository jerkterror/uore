use borsh::BorshDeserialize;
use ore_api::{
    consts::TOKEN_DECIMALS,
    state::{Miner, Treasury},
};
use solana_program::{
    entrypoint::ProgramResult, msg, program_error::ProgramError, rent::Rent, sysvar::Sysvar,
};
use solana_system_interface::{instruction as system, program::ID as SYSTEM};
use spl_token_2022::{
    instruction::{self as token, AuthorityType},
    ID as SHARES,
};

use super::Context;
use crate::{
    accounting::{allocation, Snapshot},
    state::*,
    validation::{ore, share_balance, share_mint},
    Error,
};

impl Context<'_, '_> {
    pub(super) fn settle(&self, v: &mut Vault) -> ProgramResult {
        if !v.can_settle(self.slot) {
            return Err(Error::WrongPhase.into());
        }
        let a = self.accounts;
        let k = &self.keys;
        share_mint(&a[2], k.signer, false)?;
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
        v.refund_pool = a[1]
            .lamports()
            .checked_sub(Rent::get()?.minimum_balance(0))
            .ok_or(ProgramError::InsufficientFunds)?;
        let supply = snapshot.backing;
        if supply > 0 {
            self.signed(token::mint_to_checked(
                &SHARES,
                &k.mint,
                a[6].key,
                &k.signer,
                &[],
                supply,
                TOKEN_DECIMALS,
            )?)?;
        }
        self.signed(token::set_authority(
            &SHARES,
            &k.mint,
            None,
            AuthorityType::MintTokens,
            &k.signer,
            &[],
        )?)?;
        if share_mint(&a[2], k.signer, true)? != (supply, 1.0)
            || share_balance(&a[6], &k.mint, &k.signer)? != supply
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

    pub(super) fn collect(&self, v: &Vault) -> ProgramResult {
        if v.status == Status::Open {
            return Err(Error::WrongPhase.into());
        }
        let a = self.accounts;
        let k = &self.keys;
        let owner = &a[3];
        let info = &a[4];
        if info.owner != &k.program {
            return Err(ProgramError::IllegalOwner);
        }
        let r = Receipt::try_from_slice(&info.try_borrow_data()?)?;
        let payout = |pool| allocation(r.start, r.end, v.contributions, pool);
        let shares = payout(v.initial_supply)?;
        let lamports = payout(v.refund_pool)?;
        if shares > 0 {
            share_balance(&a[6], &k.mint, owner.key)?;
            self.signed(token::transfer_checked(
                &SHARES,
                a[5].key,
                &k.mint,
                a[6].key,
                &k.signer,
                &[],
                shares,
                TOKEN_DECIMALS,
            )?)?;
        }
        if lamports > 0 {
            self.signed(system::transfer(&k.signer, owner.key, lamports))?;
        }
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
