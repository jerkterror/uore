//! Reread the original IDs before preparing each signature. No wallet keys or automatic sends.
use crate::{
    bank::Bank,
    calls::{self, vault},
    envelope::*,
};
use anchor_lang::Space;
use anchor_spl::token::spl_token;
use anyhow::{bail, ensure, Context, Result};
use ore_api::consts::{BOARD_ADDRESS, CONFIG_ADDRESS};
use solana_sdk::{instruction::Instruction, program_pack::Pack, pubkey, pubkey::Pubkey, sysvar};
use std::collections::BTreeSet;
use uore_epoch::{
    client::*, program_data, MiningEpoch, MiningReceipt, ENTROPY, LAST_PILOT_EPOCH, MAX_BOOKING,
    MIN_COMMITMENT, RESERVE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    OpenEpochs,
    Book {
        lamports: u64,
    },
    /// Explicitly allow the participant to pay for absent epoch records too.
    Enroll {
        lamports: u64,
    },
    Collect {
        destination: Pubkey,
        principal: bool,
        rewards: bool,
    },
    Refund,
    CloseReceipts,
    CloseEpochs,
}

pub struct Request<'a> {
    pub owner: Pubkey,
    pub payer: Pubkey,
    pub ids: &'a [u64],
    pub action: Intent,
    pub memo: Option<&'a str>,
    pub limits: Limits,
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: u64,
    pub commitment: u64,
    pub opens_epoch: bool,
    pub account_funding: u64,
    /// Observed account lamports released to the recorded owner, before fees.
    pub closure_return: u64,
    pub refund: u64,
    pub principal: u64,
    pub rewards: u64,
}

/// All open items in this read, including groups after the next signature.
/// Future fees are deliberately excluded. Accounts can be funded by third parties.
#[derive(Default, Debug)]
pub struct Funding {
    pub epochs: usize,
    pub openings: usize,
    pub commitment: u64,
    pub receipts: u64,
    pub shared: u64,
    pub debit_before_fees: u64,
}

impl Funding {
    fn quote(bank: &Bank, calls: &[(Item, Vec<Instruction>)]) -> Result<Self> {
        let receipt = bank.rent()?.minimum_balance(8 + MiningReceipt::INIT_SPACE);
        let mut f = Funding {
            epochs: calls.len(),
            openings: calls.iter().filter(|(e, _)| e.opens_epoch).count(),
            ..Default::default()
        };
        for (e, _) in calls {
            let individual = if e.commitment > 0 { receipt } else { 0 };
            let shared = e
                .account_funding
                .checked_sub(individual)
                .ok_or_else(|| anyhow::anyhow!("account funding"))?;
            f.commitment = sum(f.commitment, e.commitment)?;
            f.receipts = sum(f.receipts, individual)?;
            f.shared = sum(f.shared, shared)?;
        }
        f.debit_before_fees = sum(f.commitment, sum(f.receipts, f.shared)?)?;
        Ok(f)
    }
}

fn sum(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or_else(|| anyhow::anyhow!("funding exceeds lamport range"))
}

#[derive(Default)]
pub struct Next {
    pub pending_funding: Option<Funding>,
    pub deferred_closures: Vec<u64>,
    /// Epoch and external lamports needed to restore the system minimum.
    /// Advice only. No refund is shortened, and no extra transfer is built.
    pub deferred_refunds: Vec<(u64, u64)>,
    /// Left behind by the fixed-rent close instruction. A sub-minimum
    /// nonzero remainder also causes this epoch to be deferred.
    pub closure_residuals: Vec<(u64, u64)>,
    pub slot: u64,
    pub already_booked: Vec<u64>,
    pub existing_epochs: Vec<u64>,
    pub nothing_due: Vec<u64>,
    pub needs_expiry: Vec<u64>,
    /// Recovery affects other receipts. Expose eligibility without opening it.
    pub recovery_available: Vec<u64>,
    pub batch: Vec<Item>,
    pub remaining: Vec<u64>,
    pub envelope: Option<Envelope>,
}

impl Next {
    pub fn total_account_funding(&self) -> Result<u64> {
        self.batch.iter().try_fold(0u64, |total, e| {
            total
                .checked_add(e.account_funding)
                .ok_or_else(|| anyhow::anyhow!("account cost overflow"))
        })
    }

    pub fn total_commitment(&self) -> Result<u64> {
        self.batch.iter().try_fold(0u64, |total, e| {
            total
                .checked_add(e.commitment)
                .ok_or_else(|| anyhow::anyhow!("commitment overflow"))
        })
    }
}

impl Request<'_> {
    fn keys(&self) -> Result<Vec<Pubkey>> {
        ensure!(
            !self.ids.is_empty()
                && self.ids.len() <= usize::from(MAX_BOOKING)
                && self
                    .ids
                    .iter()
                    .all(|&id| (1..=LAST_PILOT_EPOCH).contains(&id))
                && self.ids.iter().collect::<BTreeSet<_>>().len() == self.ids.len(),
            "require 1–30 distinct pilot IDs"
        );
        ensure!(self.memo.is_none_or(|s| s.len() <= 512), "memo too long");
        let v = vault();
        let mut keys = vec![v.protocol, sysvar::clock::id()];
        match self.action {
            Intent::OpenEpochs => {
                keys.extend([BOARD_ADDRESS, v.ore_data, sysvar::rent::id()]);
            }
            Intent::Book { lamports } | Intent::Enroll { lamports } => {
                ensure!(
                    lamports >= MIN_COMMITMENT
                        && lamports.checked_mul(self.ids.len() as u64).is_some(),
                    "invalid commitment"
                );
                ensure!(
                    self.ids.windows(2).all(|id| id[1] == id[0] + 1),
                    "booking IDs must be consecutive"
                );
                keys.extend([
                    BOARD_ADDRESS,
                    v.ore_data,
                    sysvar::rent::id(),
                    program_data(ENTROPY),
                    CONFIG_ADDRESS,
                ]);
            }
            Intent::Collect {
                destination,
                principal,
                rewards,
            } => {
                ensure!(principal || rewards, "no collection selected");
                keys.push(destination);
            }
            Intent::CloseEpochs | Intent::Refund => keys.push(sysvar::rent::id()),
            Intent::CloseReceipts => {}
        }
        for &id in self.ids {
            let other = if self.action == Intent::CloseEpochs {
                calls::budget(id)
            } else {
                receipt(id, self.owner)
            };
            keys.extend([epoch(id), other]);
            if self.action == Intent::Refund {
                keys.push(calls::budget(id));
            }
        }
        Ok(keys)
    }

    fn calls(&self, bank: &Bank, next: &mut Next) -> Result<Vec<(Item, Vec<Instruction>)>> {
        let clock = bank.clock()?;
        let p = bank.protocol()?;
        let mut calls = vec![];
        if let Intent::Collect { destination, .. } = self.action {
            let a = bank.get(destination)?;
            let token = spl_token::state::Account::unpack(&a.data)?;
            ensure!(
                a.owner == spl_token::ID
                    && token.owner == self.owner
                    && token.mint == vault().mint
                    && !token.is_frozen(),
                "wrong collection destination"
            );
        }
        let open_cost = || -> Result<u64> {
            let rent = bank.rent()?;
            rent.minimum_balance(8 + MiningEpoch::INIT_SPACE)
                .checked_add(rent.minimum_balance(0))
                .ok_or_else(|| anyhow::anyhow!("epoch rent"))
        };
        for &id in self.ids {
            if self.action == Intent::OpenEpochs {
                bank.ore_version()?;
                if !bank.uninitialized(epoch(id))? {
                    bank.epoch(id)?;
                    next.existing_epochs.push(id);
                    continue;
                }
                p.future(bank.board()?.round_id, id)?;
                calls.push((
                    Item {
                        id,
                        opens_epoch: true,
                        account_funding: open_cost()?,
                        ..Default::default()
                    },
                    vec![crate::calls::create_epoch(id, self.owner)],
                ));
                continue;
            }
            if self.action == Intent::CloseEpochs {
                if bank.uninitialized(epoch(id))? {
                    next.nothing_due.push(id);
                    continue;
                }
                let e = bank.epoch(id)?;
                ensure!(e.payer == self.owner, "wrong original epoch payer for {id}");
                let floor = bank.rent()?.minimum_balance(0);
                if !e.complete
                    || !e.rebate_finalized
                    || e.outstanding != 0
                    || e.remaining != e.refunded
                    || !bank.uninitialized(calls::budget(id))?
                    || bank
                        .maybe(calls::budget(id))?
                        .is_none_or(|a| a.lamports < floor)
                {
                    next.deferred_closures.push(id);
                    continue;
                }
                let (held, _) = bank.budget_reserve(&e)?;
                let residual = held.checked_sub(floor).context("epoch rent")?;
                if residual > 0 {
                    next.closure_residuals.push((id, residual));
                    if residual < floor {
                        next.deferred_closures.push(id);
                        continue;
                    }
                }
                calls.push((
                    Item {
                        id,
                        closure_return: sum(bank.get(epoch(id))?.lamports, floor)?,
                        ..Default::default()
                    },
                    vec![calls::close_epoch(id, self.owner)],
                ));
                continue;
            }
            let r = bank.receipt(id, self.owner)?;
            if self.action == Intent::CloseReceipts && r.is_none() {
                next.nothing_due.push(id);
                continue;
            }
            let opens_epoch =
                matches!(self.action, Intent::Enroll { .. }) && bank.uninitialized(epoch(id))?;
            let mut group = vec![];
            let e = if opens_epoch {
                ensure!(r.is_none(), "orphaned receipt");
                group.push(crate::calls::create_epoch(id, self.owner));
                MiningEpoch {
                    id,
                    ..Default::default()
                }
            } else {
                bank.epoch(id)?
            };
            let mut item = Item {
                id,
                opens_epoch,
                account_funding: if opens_epoch { open_cost()? } else { 0 },
                ..Default::default()
            };
            let call = match self.action {
                Intent::OpenEpochs | Intent::CloseEpochs => unreachable!(),
                Intent::Book { lamports } | Intent::Enroll { lamports } => {
                    if let Some(r) = r {
                        ensure!(
                            r.committed_sol == lamports,
                            "conflicting receipt for epoch {id}"
                        );
                        next.already_booked.push(id);
                        continue;
                    }
                    bank.mining_version()?;
                    let round = bank.board()?.round_id;
                    ensure!(
                        p.locked == RESERVE || self.owner == p.bootstrap,
                        "bootstrap incomplete"
                    );
                    ensure!(
                        !e.complete
                            && !e.recovering
                            && (e.committed == 0 || !p.stalled(&e, clock.unix_timestamp)?),
                        "epoch inactive"
                    );
                    item.commitment = lamports;
                    item.account_funding = item
                        .account_funding
                        .checked_add(bank.rent()?.minimum_balance(8 + MiningReceipt::INIT_SPACE))
                        .ok_or_else(|| anyhow::anyhow!("receipt rent"))?;
                    commit_batches(&p, round, self.owner, id, 1, lamports)?
                        .remove(0)
                        .remove(0)
                }
                Intent::Collect {
                    destination,
                    principal,
                    rewards,
                } => {
                    let r = r.ok_or_else(|| anyhow::anyhow!("missing receipt {id}"))?;
                    let expired =
                        e.complete && !e.rebate_finalized && clock.unix_timestamp >= e.expires;
                    if principal {
                        item.principal = e.due(&r, e.principal, r.collected_principal_shares)?;
                    }
                    if rewards && expired {
                        next.needs_expiry.push(id)
                    }
                    if rewards && !expired {
                        item.rewards = e.due(
                            &r,
                            e.rewards(&p, clock.unix_timestamp)?,
                            r.collected_rebate_shares,
                        )?;
                    }
                    let action = match (item.principal > 0, item.rewards > 0) {
                        (true, true) => Action::CollectAll,
                        (true, false) => Action::CollectPrincipal,
                        (false, true) => Action::CollectMiningRewards,
                        (false, false) => {
                            if !(rewards && expired) {
                                next.nothing_due.push(id)
                            }
                            continue;
                        }
                    };
                    batches(self.owner, destination, &[id], action)
                        .remove(0)
                        .remove(0)
                }
                Intent::CloseReceipts => {
                    let r = r.ok_or_else(|| anyhow::anyhow!("missing receipt {id}"))?;
                    if !e.complete
                        || !e.rebate_finalized
                        || e.outstanding == 0
                        || e.due(&r, e.remaining, r.refunded_sol)? != 0
                        || e.due(&r, e.principal, r.collected_principal_shares)? != 0
                        || e.due(
                            &r,
                            e.rewards(&p, clock.unix_timestamp)?,
                            r.collected_rebate_shares,
                        )? != 0
                    {
                        next.deferred_closures.push(id);
                        continue;
                    }
                    item.closure_return = bank.get(receipt(id, self.owner))?.lamports;
                    calls::close_receipt(id, self.owner)
                }
                Intent::Refund => {
                    let r = r.ok_or_else(|| anyhow::anyhow!("missing receipt {id}"))?;
                    if e.complete || e.recovering {
                        item.refund = e.due(&r, e.remaining, r.refunded_sol)?;
                    } else if e.committed > 0
                        && (id <= p.recovery_through || p.stalled(&e, clock.unix_timestamp)?)
                    {
                        next.recovery_available.push(id);
                        continue;
                    }
                    if item.refund == 0 {
                        next.nothing_due.push(id);
                        continue;
                    }
                    let (held, reserve) = bank.budget_reserve(&e)?;
                    let floor = bank.rent()?.minimum_balance(0);
                    let after = held.checked_sub(item.refund).context("refund balance")?;
                    if after != 0 && after < floor {
                        // Report the amount for the entire budget, not just
                        // the first claimant who notices the changed floor.
                        next.deferred_refunds
                            .push((id, floor.checked_sub(reserve).context("reserve gap")?));
                        continue;
                    }
                    refund_instruction(id, self.owner)
                }
            };
            group.push(call);
            calls.push((item, group));
        }
        Ok(calls)
    }

    /// Returns at most one message, so an interrupted booking is resumable with
    /// the identical intent and a new confirmed bank. Never shift missed IDs.
    pub fn next(&self, rpc: &mut impl Preflight, min_slot: u64) -> Result<Next> {
        let keys = self.keys()?;
        let bank = rpc.accounts(&keys, min_slot)?;
        ensure!(bank.slot >= min_slot, "stale wallet snapshot");
        let mut next = Next {
            slot: bank.slot,
            ..Default::default()
        };
        let calls = self.calls(&bank, &mut next)?;
        if matches!(
            self.action,
            Intent::OpenEpochs | Intent::Book { .. } | Intent::Enroll { .. }
        ) {
            next.pending_funding = Some(Funding::quote(&bank, &calls)?);
        }
        if calls.is_empty() {
            return Ok(next);
        }
        let block = rpc.block(bank.slot)?;
        ensure!(block.slot >= bank.slot, "stale wallet blockhash");
        let max = if matches!(
            self.action,
            Intent::Book { .. } | Intent::Enroll { .. } | Intent::OpenEpochs
        ) {
            BOOKING_GROUP
        } else {
            COLLECTION_GROUP
        };
        for count in (1..=calls.len().min(max)).rev() {
            let mut group: Vec<_> = calls[..count]
                .iter()
                .flat_map(|(_, c)| c.iter().cloned())
                .collect();
            if let Some(memo) = self.memo {
                group.push(Instruction {
                    program_id: pubkey!("MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr"),
                    data: memo.as_bytes().to_vec(),
                    accounts: vec![],
                })
            }
            match prepare(rpc, block, self.payer, &group, self.limits)? {
                Fit::Ready(envelope) => {
                    next.batch = calls[..count].iter().map(|(x, _)| x.clone()).collect();
                    next.remaining = calls[count..].iter().map(|(x, _)| x.id).collect();
                    next.envelope = Some(envelope);
                    return Ok(next);
                }
                Fit::Rejected(reason) if count == 1 => bail!("wallet preflight failed: {reason}"),
                _ => {}
            }
        }
        bail!("one receipt exceeds wallet budget")
    }
}

/// Opt-in simulation for exactly one existing recovery instruction. Its effect
/// can extend through every funded epoch at execution. Never attach to a refund.
pub struct RecoveryPreview {
    pub slot: u64,
    pub disabled_through_before: u64,
    pub disabled_through_if_now: u64,
    pub pending_round: Option<u64>,
    pub envelope: Envelope,
}

pub fn preview_recovery(
    rpc: &mut impl Preflight,
    payer: Pubkey,
    id: u64,
    min_slot: u64,
) -> Result<RecoveryPreview> {
    ensure!((1..=LAST_PILOT_EPOCH).contains(&id), "invalid recovery ID");
    let bank = rpc.accounts(
        &[vault().protocol, epoch(id), sysvar::clock::id()],
        min_slot,
    )?;
    ensure!(bank.slot >= min_slot, "stale recovery snapshot");
    let mut protocol = bank.protocol()?;
    let mut epoch = bank.epoch(id)?;
    let disabled_through_before = protocol.recovery_through;
    protocol.recover(&mut epoch, bank.clock()?.unix_timestamp)?;
    let block = rpc.block(bank.slot)?;
    ensure!(block.slot >= bank.slot, "stale recovery blockhash");
    let envelope = match prepare(
        rpc,
        block,
        payer,
        &[recover_instruction(id)],
        Limits::default(),
    )? {
        Fit::Ready(env) => env,
        Fit::Rejected(why) => bail!("recovery rejected {why}"),
        Fit::Oversize => bail!("recovery exceeds limits"),
    };
    Ok(RecoveryPreview {
        slot: bank.slot,
        disabled_through_before,
        disabled_through_if_now: protocol.recovery_through,
        pending_round: (protocol.deployed_round != 0).then_some(protocol.deployed_round),
        envelope,
    })
}

/// One quote for one holder. No receipts, no automatic retries and no
/// tolerance chosen by the client. A worse price requires a fresh decision.
pub struct Exit {
    pub slot: u64,
    pub source: Pubkey,
    pub destination: Pubkey,
    pub quote: liquore_accounting::Quote,
    pub funded: u64,
    pub envelope: Envelope,
}

pub fn preview_redemption(
    rpc: &mut impl Preflight,
    holder: Pubkey,
    bps: u16,
    expiry_slot: u64,
    min_slot: u64,
) -> Result<Exit> {
    use liquore_accounting::{Redemption, Snapshot};
    use ore_api::consts::MINT_ADDRESS;
    use spl_associated_token_account_client::address::get_associated_token_address as ata;
    let v = vault();
    let source = ata(&holder, &v.mint);
    let destination = ata(&holder, &MINT_ADDRESS);
    let b = rpc.accounts(
        &[
            v.ore_data,
            v.protocol,
            v.miner,
            v.treasury,
            v.mint,
            sysvar::clock::id(),
            source,
            destination,
        ],
        min_slot,
    )?;
    ensure!(
        b.slot >= min_slot && b.slot <= expiry_slot,
        "stale or expired redemption"
    );
    b.ore_version()?;
    let mut p = b.protocol()?;
    let now = b.clock()?.unix_timestamp;
    p.ready(now)?;
    let m = b.miner(&p)?.context("empty miner")?;
    ensure!(
        m.checkpoint_id == p.last_settled && m.ore_unrefined == p.unrefined,
        "settle credited mining first"
    );
    let t = b.treasury()?;
    let mut s = Snapshot::read(b.slot, &m, &t, b.supply()?)?;
    ensure!(
        s.backing > 0
            && s.supply > 0
            && s.backing <= uore_epoch::MAX_BACKING
            && s.supply >= p.locked,
        "invalid supply or backing"
    );
    // This mandatory sync occurs in the redeem instruction before computing
    // the burn. Preview it on a copy and bind its effect to both price limits.
    let factor = u128::try_from(t.rewards_factor.to_i80f48().to_bits())?;
    let funded = p.fund(now, factor, s.refined, s.backing, s.supply, true)?;
    s.supply = sum(s.supply, funded)?;
    let quote = s.quote(bps)?;
    for (key, mint) in [(source, v.mint), (destination, MINT_ADDRESS)] {
        let a = b.get(key)?;
        let token = spl_token::state::Account::unpack(&a.data)?;
        ensure!(
            a.owner == spl_token::ID
                && token.mint == mint
                && token.owner == holder
                && !token.is_frozen(),
            "invalid holder account"
        );
        if key == source {
            ensure!(
                quote.shares_in <= token.amount && quote.shares_in <= s.supply - p.locked,
                "insufficient liquid shares"
            );
        }
    }
    let block = rpc.block(b.slot)?;
    ensure!(
        block.slot >= b.slot && block.slot <= expiry_slot,
        "stale or expired redemption blockhash"
    );
    let ix = calls::redemption(
        holder,
        Redemption {
            bps,
            max_shares_in: quote.shares_in,
            min_ore_out: quote.ore_out,
            expiry_slot,
        },
    );
    let envelope = match prepare(rpc, block, holder, &[ix], Limits::default())? {
        Fit::Ready(env) => env,
        Fit::Rejected(reason) => bail!("redemption rejected {reason}"),
        Fit::Oversize => bail!("redemption exceeds limits"),
    };
    Ok(Exit {
        slot: b.slot,
        source,
        destination,
        quote,
        funded,
        envelope,
    })
}
