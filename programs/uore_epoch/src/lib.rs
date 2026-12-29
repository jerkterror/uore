//! Pooled ORE mining, share issuance, funded mining rewards and redemption.
use anchor_lang::prelude::*;
declare_id!("ARusD1bDr3TwcYe3Z8Mif3AQYiah3gLvUNCH6znUxX72");

use anchor_spl::{
    associated_token::AssociatedToken,
    token::{self, Mint, Token, TokenAccount},
};
use liquore_accounting::{Redemption, Snapshot};
use ore_api::{
    consts::{
        BOARD_ADDRESS, CHECKPOINT_FEE, CONFIG_ADDRESS, MINT_ADDRESS, MIN_DEPLOY_LAMPORTS,
        TOKEN_DECIMALS, TREASURY_ADDRESS,
    },
    sdk,
    state::{automation_pda, miner_pda, round_pda, Board, Miner, Treasury},
};
use solana_program::program::{invoke, invoke_signed};
use solana_system_interface::instruction as system;
mod compat;
pub use compat::*;
mod initialization;
pub use initialization::*;
mod math;
pub use math::*;
mod native;
pub use native::*;
mod positions;
pub use positions::*;

#[error_code]
pub enum Fault {
    #[msg("Invalid transition or round")]
    Phase,
    #[msg("Checked quantity outside supported bounds")]
    Math,
    #[msg("Native account or measured result does not match")]
    Native,
    #[msg("Process overdue mining days first")]
    Expired,
    #[msg("Incorrect rebate queue entry")]
    Queue,
    #[msg("Outstanding obligations")]
    Outstanding,
    #[msg("Insufficient operating reserve or mining budget")]
    Budget,
    #[msg("Unresolved mining exposure")]
    Pending,
    #[msg("Insufficient output or unsupported price")]
    Price,
    #[msg("Unreviewed native version or configuration")]
    Version,
    #[msg("Bootstrap reserve is not funded")]
    Bootstrap,
    #[msg("Emergency recovery is unavailable or already active")]
    Recovery,
    #[msg("New mining paused at the ownership limit")]
    Capacity,
    #[msg("Target mining day is outside the pilot")]
    PilotClosed,
    #[msg("Incorrect upgrade custody or initialization policy")]
    Governance,
}

#[program]
pub mod uore_epoch {
    use super::*;
    pub fn initialize(ctx: Context<Initialize>) -> Result<()> {
        ctx.accounts.setup()
    }

    pub fn initialize_epoch(ctx: Context<CreateEpoch>, id: u64) -> Result<()> {
        let a = ctx.accounts;
        a.protocol.future(read::<Board>(&a.board)?.round_id, id)?;
        invoke(
            &system::transfer(a.payer.key, a.budget.key, Rent::get()?.minimum_balance(0)),
            &[
                a.payer.to_account_info(),
                a.budget.to_account_info(),
                a.system_program.to_account_info(),
            ],
        )?;
        a.epoch.id = id;
        a.epoch.payer = a.payer.key();
        Ok(())
    }

    pub fn commit_sol(ctx: Context<Commit>, amount: u64) -> Result<()> {
        ctx.accounts.commit(amount)
    }

    pub fn deploy_round(ctx: Context<Deploy>) -> Result<()> {
        ctx.accounts.deploy()
    }

    pub fn checkpoint_round(ctx: Context<Checkpoint>) -> Result<()> {
        ctx.accounts.checkpoint()
    }

    pub fn settle_round(ctx: Context<Settle>) -> Result<()> {
        ctx.accounts.settle()
    }

    pub fn sync_rewards(ctx: Context<Vault>) -> Result<()> {
        ctx.accounts.sync(false)
    }

    pub fn mark_epoch_due(ctx: Context<MarkDue>) -> Result<()> {
        let a = ctx.accounts;
        checked_version(&a.ore_data, ore_api::ID, ORE_SLOT)?;
        let e = &mut a.epoch;
        require!(
            e.committed > 0
                && e.deployed == 0
                && !e.complete
                && a.protocol.number(read::<Board>(&a.board)?.round_id)? >= e.id,
            Fault::Phase
        );
        e.due_at = e.due_at.min(Clock::get()?.unix_timestamp);
        Ok(())
    }

    pub fn recover_unspent_capital(ctx: Context<Recover>) -> Result<()> {
        ctx.accounts
            .protocol
            .recover(&mut ctx.accounts.epoch, Clock::get()?.unix_timestamp)
    }

    pub fn finalize_epoch(ctx: Context<Finalize>) -> Result<()> {
        ctx.accounts.finalize()
    }

    pub fn finalize_rebate(ctx: Context<Expire>) -> Result<()> {
        ctx.accounts
            .protocol
            .expire(&mut ctx.accounts.epoch, Clock::get()?.unix_timestamp)
    }

    pub fn collect(ctx: Context<Collect>, principal: bool, rewards: bool) -> Result<()> {
        ctx.accounts.collect(principal, rewards)
    }

    pub fn claim_sol_refund(ctx: Context<Refund>) -> Result<()> {
        ctx.accounts.refund()
    }

    pub fn close_receipt(ctx: Context<CloseReceipt>) -> Result<()> {
        ctx.accounts.finish()
    }

    pub fn close_epoch(ctx: Context<CloseEpoch>) -> Result<()> {
        let e = &ctx.accounts.epoch;
        // Keep SOL dust where it belongs, even after every receipt closes.
        require!(
            e.complete && e.rebate_finalized && e.outstanding == 0 && e.remaining == e.refunded,
            Fault::Outstanding
        );
        let a = &ctx.accounts;
        pay_budget(
            &a.budget,
            &a.payer,
            &a.system_program,
            e.id,
            Rent::get()?.minimum_balance(0),
        )
    }

    pub fn redeem(
        ctx: Context<Redeem>,
        bps: u16,
        max_burn: u64,
        min_output: u64,
        expiry_slot: u64,
    ) -> Result<()> {
        ctx.accounts.redeem(Redemption {
            bps,
            max_shares_in: max_burn,
            min_ore_out: min_output,
            expiry_slot,
        })
    }
}

#[cfg(not(target_os = "solana"))]
pub mod client;
