use ore_api::{
    consts::{TOKEN_DECIMALS, TREASURY_ADDRESS},
    sdk,
    state::{Board, Miner, Treasury},
};
use solana_program::{entrypoint::ProgramResult, msg, program_error::ProgramError};
use spl_token::instruction::{burn_checked, transfer_checked};

use super::{invoke, Context};
use crate::{
    accounting::{Redemption, Snapshot},
    continuous::Pool,
    state::{Status, Vault},
    validation::*,
    Error,
};

impl Context<'_, '_> {
    fn record_snapshot(&self, v: &mut Vault, snapshot: Snapshot) {
        let k = &self.keys;
        v.status = if snapshot.supply == 0 {
            Status::Orphaned
        } else if snapshot.backing == 0 {
            Status::Impaired
        } else {
            Status::Active
        };
        v.last = snapshot;
        msg!(
            "Synced vault={} slot={} unrefined={} refined={} backing={} supply={} status={:?}",
            k.vault,
            self.slot,
            snapshot.unrefined,
            snapshot.refined,
            snapshot.backing,
            snapshot.supply,
            v.status
        );
    }

    pub(super) fn sync(&self, v: &mut Vault) -> ProgramResult {
        if !matches!(v.status, Status::Active | Status::Impaired) {
            return Err(Error::WrongPhase.into());
        }
        let a = self.accounts;
        let supply = share_supply(&a[2], self.keys.signer, true)?;
        let current = snapshot(self.slot, &a[3], &a[4], &self.keys.signer, supply)?;
        self.record_snapshot(v, current);
        Ok(())
    }

    pub(super) fn redeem(&self, v: &mut Vault, request: Redemption) -> ProgramResult {
        if v.status != Status::Active {
            return Err(Error::WrongPhase.into());
        }
        let post = self.execute_exit(request, None)?;
        if post.supply == 0 {
            v.status = Status::Closed;
            v.last = post;
            msg!("Closed vault={} slot={}", self.keys.vault, self.slot);
        } else {
            self.record_snapshot(v, post);
        }
        Ok(())
    }

    pub(super) fn execute_exit(
        &self,
        request: Redemption,
        pool: Option<&Pool>,
    ) -> Result<Snapshot, ProgramError> {
        let a = self.accounts;
        let k = &self.keys;
        let [_, _, mint, owner, source, recipient, board, miner, ore_token, holding, treasury, treasury_ata, ..] =
            a
        else {
            return Err(ProgramError::NotEnoughAccountKeys);
        };
        ore::<Board>(board)?;
        ore_mint(ore_token)?;
        ore_balance(treasury_ata, &TREASURY_ADDRESS)?;
        let read_supply = || match pool {
            Some(_) => continuous_supply(mint, k.signer),
            None => share_supply(mint, k.signer, true),
        };
        let supply = read_supply()?;
        let (live, round) = if let Some(pool) = pool {
            let m = ore::<Miner>(miner)?;
            if m.authority != k.signer {
                return Err(Error::InvalidAccount.into());
            }
            pool.check_live(&m)?;
            (
                Snapshot::read(self.slot, &m, &ore::<Treasury>(treasury)?, supply)?,
                Some((m.round_id, m.checkpoint_id)),
            )
        } else {
            (
                snapshot(self.slot, miner, treasury, &k.signer, supply)?,
                None,
            )
        };
        let balance = token_balance(source, &k.mint, owner.key)?;
        let quote = live.check_burn(request, balance)?;
        let before = ore_balance(holding, &k.signer)?;
        let destination_before = ore_balance(recipient, owner.key)?;

        self.signed(sdk::claim_ore(k.signer, request.bps.into()))?;
        let paid = ore_balance(holding, &k.signer)?
            .checked_sub(before)
            .ok_or(Error::InconsistentOre)?;
        if paid == 0 || paid < request.min_ore_out {
            return Err(Error::Slippage.into());
        }
        if paid != quote.ore_out {
            return Err(Error::InconsistentOre.into());
        }
        invoke(
            &burn_checked(
                &spl_token::ID,
                source.key,
                &k.mint,
                owner.key,
                &[],
                quote.shares_in,
                TOKEN_DECIMALS,
            )?,
            a,
        )?;
        self.signed(transfer_checked(
            &spl_token::ID,
            holding.key,
            ore_token.key,
            recipient.key,
            &k.signer,
            &[],
            paid,
            TOKEN_DECIMALS,
        )?)?;

        let remaining = read_supply()?;
        if remaining != supply - quote.shares_in
            || token_balance(source, &k.mint, owner.key)? != balance - quote.shares_in
            || ore_balance(holding, &k.signer)? != before
            || ore_balance(recipient, owner.key)?.checked_sub(destination_before) != Some(paid)
        {
            return Err(Error::UnsettledExit.into());
        }
        // The fee itself can increase the remaining miner's factor in this CPI.
        let post = if let Some(ids) = round {
            let m = ore::<Miner>(miner)?;
            if m.authority != k.signer
                || (m.round_id, m.checkpoint_id) != ids
                || m.sol_returned != 0
            {
                return Err(Error::InconsistentOre.into());
            }
            Snapshot::read(self.slot, &m, &ore::<Treasury>(treasury)?, remaining)?
        } else {
            snapshot(self.slot, miner, treasury, &k.signer, remaining)?
        };
        if post.unrefined != live.unrefined - quote.unrefined
            || post.global_unrefined != live.global_unrefined - quote.unrefined
            || post.refined.checked_sub(post.pending) != Some(live.refined - quote.refined)
        {
            return Err(Error::InconsistentOre.into());
        }
        if remaining == 0 && (post.unrefined != 0 || post.refined != 0) {
            return Err(Error::UnsettledExit.into());
        }
        msg!(
            "Redeemed vault={} slot={} owner={} shares={} ore={} pre={} post={}",
            k.vault,
            self.slot,
            owner.key,
            quote.shares_in,
            paid,
            supply,
            remaining
        );
        Ok(post)
    }
}
