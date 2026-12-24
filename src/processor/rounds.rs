//! One miner, sequential deployments. Each batch account escrows only its
//! subscribers' SOL. Uncollected shares already participate in live supply.
use borsh::BorshDeserialize;
use ore_api::{
    consts::TOKEN_DECIMALS,
    state::{Board, Config, Miner, Round, Treasury},
};
use solana_program::{
    account_info::AccountInfo, entrypoint::ProgramResult, msg, program::invoke_signed,
    program_error::ProgramError,
};
use solana_system_interface::{instruction as system, program::ID as SYSTEM};
use spl_token::instruction as token;

use super::{invoke, write, Context};
use crate::{
    accounting::{allocation, provisional_allocation, Snapshot},
    continuous::{admission, Batch, Phase, Pool, DEPLOY_GRACE, ROUND_CAP},
    instruction::Action,
    state::{Receipt, Status, FUNDING_END, HARD_CAP, MAX_SUBSCRIBERS, MINIMUM, MIN_SUBSCRIPTION},
    validation::{continuous_supply, ore, token_balance},
    Error,
};

fn move_sol(from: &AccountInfo, to: &AccountInfo, amount: u64) -> ProgramResult {
    let debit = from
        .lamports()
        .checked_sub(amount)
        .ok_or(ProgramError::InsufficientFunds)?;
    let credit = to
        .lamports()
        .checked_add(amount)
        .ok_or(ProgramError::ArithmeticOverflow)?;
    **from.try_borrow_mut_lamports()? = debit;
    **to.try_borrow_mut_lamports()? = credit;
    Ok(())
}

fn close(info: &AccountInfo, to: &AccountInfo) -> ProgramResult {
    move_sol(info, to, info.lamports())?;
    info.resize(0)?;
    info.assign(&SYSTEM);
    Ok(())
}

impl Context<'_, '_> {
    fn load<T: BorshDeserialize>(&self, idx: usize) -> Result<T, ProgramError> {
        let info = &self.accounts[idx];
        if info.owner != &self.keys.program {
            return Err(ProgramError::IllegalOwner);
        }
        Ok(T::try_from_slice(&info.try_borrow_data()?)?)
    }

    fn batch(&self, idx: usize, round: u64) -> Result<Batch, ProgramError> {
        let batch: Batch = self.load(idx)?;
        if batch.round != round {
            return Err(Error::InvalidAccount.into());
        }
        Ok(batch)
    }

    pub(super) fn continuous(&self, action: Action) -> ProgramResult {
        use Action::*;
        let a = self.accounts;
        let k = &self.keys;
        if action == InitializePool {
            // This prototype must never initialize at production slots.
            if self.slot >= FUNDING_END {
                return Err(Error::WrongPhase.into());
            }
            return self.initialize_accounts(
                &Pool {
                    signer_bump: k.bump,
                    ..Pool::default()
                },
                k.issuer,
            );
        }
        let mut pool: Pool = self.load(0)?;
        if pool.signer_bump != k.bump {
            return Err(Error::InvalidAccount.into());
        }
        match action {
            FundRound { round, lamports } => self.fund(&pool, round, lamports)?,
            MineRound { round } => self.start_round(&mut pool, round)?,
            ExpireRound { round } => {
                let mut b = self.batch(3, round)?;
                let board = ore::<Board>(&a[4])?;
                let missed = board.round_id > round
                    || (board.round_id == round && self.slot >= board.end_slot);
                if b.phase != Phase::Funding || !(missed || self.slot >= b.deadline) {
                    return Err(Error::WrongPhase.into());
                }
                b.phase = Phase::Final;
                write(&a[3], &b)?;
            }
            RecordCheckpoint { round } | FinalizeRound { round } => {
                let mut b = self.batch(3, round)?;
                if pool.mining_round != round
                    || !matches!(b.phase, Phase::Mining | Phase::Checkpointed)
                {
                    return Err(Error::WrongPhase.into());
                }
                let m = ore::<Miner>(&a[4])?;
                if m.authority != k.signer
                    || m.round_id != round
                    || m.checkpoint_id != round
                    || m.sol_returned != 0
                    || m.auto_return != 1
                    || !a[5].data_is_empty()
                {
                    return Err(Error::PendingRound.into());
                }
                if b.phase == Phase::Mining {
                    b.won = m
                        .ore_unrefined
                        .checked_sub(pool.last.unrefined)
                        .ok_or(Error::InconsistentOre)?;
                    b.returned = m
                        .lifetime_returned_sol
                        .checked_sub(b.returned_before)
                        .filter(|&n| n <= b.spent)
                        .ok_or(Error::InconsistentOre)?;
                    if b.returned > 0 {
                        self.signed(system::transfer(&k.signer, a[3].key, b.returned))?;
                    }
                    b.phase = Phase::Checkpointed;
                    msg!(
                        "Checkpoint round={} new_u={} returned={}",
                        round,
                        b.won,
                        b.returned
                    );
                }
                if matches!(action, FinalizeRound { .. }) {
                    self.issue(&mut pool, &mut b, &m)?;
                }
                write(&a[3], &b)?;
            }
            ClaimRoundSol { round } | CollectRound { round } => {
                self.payout(round, matches!(action, CollectRound { .. }))?
            }
            CloseRound { round } => {
                let b = self.batch(4, round)?;
                if b.phase != Phase::Final
                    || b.receipts != 0
                    || b.payer != *a[3].key
                    || b.distributed != b.issued
                    || b.refunds_paid != b.refunds()?
                {
                    return Err(Error::WrongPhase.into());
                }
                close(&a[4], &a[3])?;
            }
            Sync => {
                let m = ore::<Miner>(&a[3])?;
                if m.authority != k.signer {
                    return Err(Error::InvalidAccount.into());
                }
                pool.check_live(&m)?;
                let supply = continuous_supply(&a[2], k.issuer)?;
                pool.observe(Snapshot::read(
                    self.slot,
                    &m,
                    &ore::<Treasury>(&a[4])?,
                    supply,
                )?);
                msg!(
                    "Sync round={} backing={} supply={}",
                    pool.settled_round,
                    pool.last.backing,
                    supply
                );
            }
            Redeem(request) => {
                if pool.status != Status::Active {
                    return Err(Error::WrongPhase.into());
                }
                let after = self.execute_exit(request, Some(&pool))?;
                pool.observe(after);
            }
            _ => return Err(Error::WrongBuild.into()),
        }
        write(&a[0], &pool)
    }

    fn fund(&self, pool: &Pool, round: u64, lamports: u64) -> ProgramResult {
        let a = self.accounts;
        let k = &self.keys;
        let board = ore::<Board>(&a[6])?;
        if !matches!(pool.status, Status::Open | Status::Active)
            || board.round_id.checked_add(1) != Some(round)
            || board.end_slot == u64::MAX
            || !(board.start_slot..board.end_slot).contains(&self.slot)
        {
            return Err(Error::WrongPhase.into());
        }
        if continuous_supply(&a[2], k.issuer)? == 0 && pool.last.supply != 0 {
            return Err(Error::Unavailable.into());
        }
        let owner = a[3].key;
        let id = round.to_le_bytes();
        let mut b = if a[5].data_is_empty() {
            let batch = Batch {
                round,
                payer: *owner,
                deadline: board
                    .end_slot
                    .checked_add(DEPLOY_GRACE)
                    .ok_or(ProgramError::ArithmeticOverflow)?,
                ..Batch::default()
            };
            self.create(
                5,
                &k.program,
                &[b"batch", &id],
                borsh::object_length(&batch)?,
            )?;
            batch
        } else {
            self.batch(5, round)?
        };
        let end = b
            .contributions
            .checked_add(lamports)
            .ok_or(ProgramError::ArithmeticOverflow)?;
        if b.phase != Phase::Funding
            || self.slot >= b.deadline
            || b.receipts >= MAX_SUBSCRIBERS
            || end > HARD_CAP
            || lamports < MIN_SUBSCRIPTION
        {
            return Err(Error::FundingLimit.into());
        }
        let r = Receipt {
            start: b.contributions,
            end,
            sol_paid: 0,
        };
        self.create(
            4,
            &k.program,
            &[b"subscription", &id, owner.as_ref()],
            borsh::object_length(&r)?,
        )?;
        invoke(&system::transfer(owner, a[5].key, lamports), a)?;
        b.contributions = end;
        b.receipts += 1;
        write(&a[4], &r)?;
        msg!(
            "Funded round={} owner={} lamports={}",
            round,
            owner,
            lamports
        );
        write(&a[5], &b)
    }

    fn start_round(&self, pool: &mut Pool, round: u64) -> ProgramResult {
        let a = &self.accounts;
        let k = &self.keys;
        let mut b = self.batch(11, round)?;
        let board = ore::<Board>(&a[4])?;
        if pool.mining_round != 0
            || round <= pool.settled_round
            || b.phase != Phase::Funding
            || b.contributions < MINIMUM
            || self.slot >= b.deadline
            || board.round_id != round
            || board.end_slot == u64::MAX
            || !(board.start_slot..board.end_slot).contains(&self.slot)
            || ore::<Round>(&a[7])?.id != round
            || !a[3].data_is_empty()
        {
            return Err(Error::WrongPhase.into());
        }
        ore::<Config>(&a[5])?;
        let treasury = ore::<Treasury>(&a[8])?;
        let supply = continuous_supply(&a[2], k.issuer)?;
        if pool.settled_round == 0 {
            if !a[6].data_is_empty() || supply != 0 {
                return Err(Error::InvalidAccount.into());
            }
        } else {
            let miner = ore::<Miner>(&a[6])?;
            if miner.authority != k.signer {
                return Err(Error::InvalidAccount.into());
            }
            pool.check_live(&miner)?;
            pool.observe(Snapshot::read(self.slot, &miner, &treasury, supply)?);
            if !matches!(pool.status, Status::Open | Status::Active) {
                return Err(Error::Unavailable.into());
            }
            b.returned_before = miner.lifetime_returned_sol;
        }
        // Both sides of a direct lamport move must be synchronized before
        // calling ORE, which sees only the signer. First reserve everything
        // above the cap with a System transfer touching both accounts.
        let before = a[1].lamports();
        move_sol(&a[11], &a[1], b.contributions)?;
        self.signed(system::transfer(
            &k.signer,
            a[11].key,
            b.contributions - ROUND_CAP,
        ))?;
        b.spent = self.mine(round)?;
        let unused = ROUND_CAP.checked_sub(b.spent).ok_or(Error::SpendLimit)?;
        if unused > 0 {
            self.signed(system::transfer(&k.signer, a[11].key, unused))?;
        }
        if a[1].lamports() != before {
            return Err(Error::SpendLimit.into());
        }
        let miner = ore::<Miner>(&a[6])?;
        if miner.checkpoint_id != pool.settled_round
            || miner.ore_unrefined != pool.last.unrefined
            || miner.lifetime_returned_sol != b.returned_before
        {
            return Err(Error::InconsistentOre.into());
        }
        b.phase = Phase::Mining;
        pool.mining_round = round;
        write(&a[11], &b)
    }

    fn issue(&self, pool: &mut Pool, b: &mut Batch, m: &Miner) -> ProgramResult {
        let a = &self.accounts;
        let k = &self.keys;
        let supply = continuous_supply(&a[2], k.issuer)?;
        let result = admission(
            self.slot,
            pool.last.unrefined,
            m,
            &ore::<Treasury>(&a[7])?,
            supply,
        )?;
        if result.won != b.won {
            return Err(Error::InconsistentOre.into());
        }
        let before = token_balance(&a[8], &k.mint, &k.signer)?;
        if result.issued == 0 && result.won != 0 {
            msg!("Below minimum issuance round={} won={}", b.round, b.won);
        }
        if result.issued > 0 {
            // This is the issuer's only signing site. Keep its authority
            // out of every ORE CPI and pass only these accounts to SPL.
            let mint = token::mint_to_checked(
                &spl_token::ID,
                &k.mint,
                &k.shares(k.signer),
                &k.issuer,
                &[],
                result.issued,
                TOKEN_DECIMALS,
            )?;
            invoke_signed(
                &mint,
                &[a[2].clone(), a[8].clone(), a[10].clone(), a[9].clone()],
                &[&[b"issuer", k.mint.as_ref(), &[k.issuer_bump]]],
            )?;
        }
        if continuous_supply(&a[2], k.issuer)? != result.after.supply
            || token_balance(&a[8], &k.mint, &k.signer)?.checked_sub(before) != Some(result.issued)
        {
            return Err(Error::InvalidAccount.into());
        }
        pool.observe(result.after);
        pool.settled_round = b.round;
        pool.mining_round = 0;
        b.issued = result.issued;
        b.phase = Phase::Final;
        msg!(
            "Finalized round={} old={} backing={} issued={} supply={}",
            b.round,
            result.old_backing,
            pool.last.backing,
            b.issued,
            pool.last.supply
        );
        Ok(())
    }

    fn payout(&self, round: u64, collect: bool) -> ProgramResult {
        let a = &self.accounts;
        let k = &self.keys;
        let mut b = self.batch(5, round)?;
        let mut r: Receipt = self.load(4)?;
        if b.phase == Phase::Funding || (collect && b.phase != Phase::Final) {
            return Err(Error::WrongPhase.into());
        }
        let pool = b.refunds()?;
        let total = if b.phase == Phase::Mining {
            provisional_allocation(r.start, r.end, b.contributions, pool)?
        } else {
            allocation(r.start, r.end, b.contributions, pool)?
        };
        let due = total
            .checked_sub(r.sol_paid)
            .ok_or(ProgramError::InvalidAccountData)?;
        if due > 0 {
            b.refunds_paid = b
                .refunds_paid
                .checked_add(due)
                .filter(|&n| n <= pool)
                .ok_or(ProgramError::InsufficientFunds)?;
            move_sol(&a[5], &a[3], due)?;
            r.sol_paid = total;
        }
        let mut shares = 0;
        if collect {
            shares = allocation(r.start, r.end, b.contributions, b.issued)?;
            if shares > 0 {
                token_balance(&a[7], &k.mint, a[3].key)?;
                self.signed(token::transfer_checked(
                    &spl_token::ID,
                    a[6].key,
                    &k.mint,
                    a[7].key,
                    &k.signer,
                    &[],
                    shares,
                    TOKEN_DECIMALS,
                )?)?;
            }
            b.distributed = b
                .distributed
                .checked_add(shares)
                .filter(|&n| n <= b.issued)
                .ok_or(ProgramError::InvalidAccountData)?;
            b.receipts = b
                .receipts
                .checked_sub(1)
                .ok_or(ProgramError::InvalidAccountData)?;
            close(&a[4], &a[3])?;
        } else {
            if due == 0 {
                return Err(Error::NothingDue.into());
            }
            write(&a[4], &r)?;
        }
        msg!(
            "Round payout round={} owner={} lamports={} shares={}",
            round,
            a[3].key,
            due,
            shares
        );
        write(&a[5], &b)
    }
}
