//! Permissionless maintenance from a coherent bank. Never combine a new
//! deployment with required work. No recovery freeze is generated here.
use crate::{
    bank::{Bank, Read},
    calls,
};
use anyhow::{ensure, Context, Result};
use liquore_accounting::Snapshot;
use ore_api::{
    consts::*,
    state::{round_pda, Round},
};
use serde::{Deserialize, Serialize};
use solana_sdk::{instruction::Instruction, pubkey::Pubkey, sysvar};
use std::collections::BTreeSet;
use uore_epoch::{
    capacity_open,
    client::{epoch, sync_instruction},
    first_reserve, plan, program_data, Protocol, CAPACITY_BPS, ENTROPY, LAST_PILOT_EPOCH, LENGTH,
};

pub const EXPIRY_GROUP: usize = 10;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Work {
    Pair {
        round: u64,
        epoch: u64,
    },
    Checkpoint(u64),
    Settle {
        round: u64,
        epoch: u64,
    },
    Expire(Vec<u64>),
    Finish {
        epoch: u64,
        tail: Option<u64>,
    },
    MarkDue {
        epoch: u64,
        before: i64,
    },
    Sync {
        factor: u128,
        recognized: u64,
        cutoff: u64,
    },
    Deploy {
        round: u64,
        epoch: u64,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Idle(&'static str),
    Blocked(&'static str),
    Act(Work),
}

#[derive(Debug)]
pub struct Observation {
    pub slot: u64,
    pub now: i64,
    pub decision: Decision,
    pub pending_round: Option<u64>,
    pub deadline: Option<u64>,
    pub live_deadline: bool,
    pub next_expiry: Option<i64>,
    pub epoch_lamports: Option<u64>,
    pub budget_gap: Option<(u64, u64)>,
    pub operating_gap: Option<u64>,
    pub uncredited: bool,
    pub payer_balance: u64,
    pub council_matches: Option<bool>,
}

impl Work {
    pub fn calls(&self, payer: Pubkey) -> Vec<Instruction> {
        match *self {
            Self::Pair { round, epoch } => {
                vec![calls::checkpoint(round, payer), calls::settle(epoch)]
            }
            Self::Checkpoint(id) => vec![calls::checkpoint(id, payer)],
            Self::Settle { epoch, .. } => vec![calls::settle(epoch)],
            Self::Expire(ref ids) => ids.iter().copied().map(calls::expire).collect(),
            Self::Finish { epoch, tail } => vec![calls::finish(epoch, tail)],
            Self::MarkDue { epoch: id, .. } => vec![calls::mark_due(id)],
            Self::Sync { .. } => vec![sync_instruction()],
            Self::Deploy { round, epoch } => vec![calls::deploy(epoch, round)],
        }
    }

    pub fn fallback(&self) -> Option<Work> {
        match self {
            Self::Pair { round, .. } => Some(Self::Checkpoint(*round)),
            Self::Expire(ids) if ids.len() > 1 => Some(Self::Expire(vec![ids[0]])),
            _ => None,
        }
    }

    /// One uncredited round gets one attempt budget, including split fallbacks.
    pub fn same_obligation(&self, other: &Work) -> bool {
        match (self, other) {
            (
                Self::Pair { round: a, .. } | Self::Checkpoint(a),
                Self::Pair { round: b, .. } | Self::Checkpoint(b),
            ) => a == b,
            (Self::Expire(a), Self::Expire(b)) => a.first() == b.first(),
            _ => self == other,
        }
    }

    pub fn completion(&self) -> bool {
        matches!(
            self,
            Self::Pair { .. }
                | Self::Checkpoint(_)
                | Self::Settle { .. }
                | Self::Expire(_)
                | Self::Finish { .. }
        )
    }

    /// Verify the effect, even if an RPC lost the response or another caller
    /// delivered it. A signature alone never proves native credit.
    pub fn observed(&self, rpc: &mut impl Read, floor: u64) -> Result<(bool, u64)> {
        let v = calls::vault();
        let mut keys = vec![v.protocol];
        match *self {
            Self::Checkpoint(_) => keys.push(v.miner),
            Self::MarkDue { epoch: id, .. } | Self::Finish { epoch: id, .. } => {
                keys.push(epoch(id))
            }
            _ => {}
        }
        let b = rpc.accounts(&keys, floor)?;
        ensure!(b.slot >= floor, "stale confirmation");
        let p = b.protocol()?;
        let done = match *self {
            Self::Pair { round, .. } | Self::Settle { round, .. } => p.last_settled >= round,
            Self::Checkpoint(id) => {
                p.last_settled >= id
                    || (p.deployed_round == id
                        && b.miner(&p)?.is_some_and(|m| m.checkpoint_id == id))
            }
            Self::Deploy { round, .. } => p.deployed_round == round || p.last_settled >= round,
            Self::Expire(ref ids) => p.head == 0 || p.head > *ids.last().context("empty expiry")?,
            // The payer can close a fully paid epoch before we observe it.
            // A plain system balance is not an epoch or proof of completion.
            Self::Finish { epoch: id, .. } | Self::MarkDue { epoch: id, .. }
                if b.uninitialized(epoch(id))? =>
            {
                p.last_completed_epoch >= id || p.recovery_through >= id
            }
            Self::Finish { epoch: id, .. } => b.epoch(id)?.complete,
            Self::MarkDue { epoch: id, before } => {
                let e = b.epoch(id)?;
                e.due_at < before || e.deployed > 0 || e.complete
            }
            Self::Sync {
                factor,
                recognized,
                cutoff,
            } => {
                p.factor != factor
                    || p.recognized_refined != recognized
                    || p.cutoff_weight != cutoff
            }
        };
        Ok((done, b.slot))
    }
}

fn due_heads(b: &Bank, p: &Protocol, now: i64) -> Result<Vec<u64>> {
    let (mut id, mut expiry) = (p.head, p.head_expiry);
    let mut ids = vec![];
    while id != 0 && now >= expiry && ids.len() < EXPIRY_GROUP {
        let e = b.epoch(id)?;
        ensure!(
            e.complete
                && !e.rebate_finalized
                && e.expires == expiry
                && (e.next == 0 || e.next > id && e.next_expiry >= e.expires),
            "unverified rebate head"
        );
        ids.push(id);
        (id, expiry) = (e.next, e.next_expiry);
    }
    Ok(ids)
}

fn sync_work(b: &Bank, p: &Protocol, now: i64) -> Result<Option<Work>> {
    if p.active_weight == 0 && p.cutoff_weight == 0 {
        return Ok(None);
    }
    let Some(m) = b.miner(p)? else {
        return Ok(None);
    };
    let t = b.treasury()?;
    let supply = b.supply()?;
    let s = Snapshot::read(b.slot, &m, &t, supply)?;
    let factor = u128::try_from(t.rewards_factor.to_i80f48().to_bits())?;
    // Reuse the same integer rounding as the program. Pure factor changes
    // producing no claim and no cutoff do not justify a paid transaction.
    let mut preview = p.clone();
    let n = preview.fund(now, factor, s.refined, s.backing, supply, false)?;
    Ok((n > 0 || p.cutoff_weight != 0).then_some(Work::Sync {
        factor: p.factor,
        recognized: p.recognized_refined,
        cutoff: p.cutoff_weight,
    }))
}

/// Scan at most the 100 pilot epoch addresses for skipped work. The discovery
/// pass selects keys only. Every decision is made from the last confirmed bank.
pub fn observe(rpc: &mut impl Read, payer: Pubkey, min_slot: u64) -> Result<Observation> {
    observe_until(rpc, payer, min_slot, u64::MAX)
}

/// A local operator cutoff affects this payer only. Required settlement,
/// synchronization, finalization and readiness checks stay available.
pub(crate) fn observe_until(
    rpc: &mut impl Read,
    payer: Pubkey,
    min_slot: u64,
    deploy_before_slot: u64,
) -> Result<Observation> {
    let v = calls::vault();
    let seed = rpc.accounts(
        &[v.protocol, BOARD_ADDRESS, v.ore_data, sysvar::clock::id()],
        min_slot,
    )?;
    ensure!(seed.slot >= min_slot, "stale discovery");
    let p = seed.protocol()?;
    let now = seed.clock()?.unix_timestamp;
    let board_id = if seed.ore_version().is_ok() {
        seed.board().ok().map(|board| board.round_id)
    } else {
        None
    };
    let live = board_id.map(|id| p.number(id)).transpose()?;
    let mut keys = BTreeSet::from([
        v.protocol,
        BOARD_ADDRESS,
        v.ore_data,
        v.miner,
        v.treasury,
        v.authority,
        v.mint,
        sysvar::rent::id(),
        sysvar::clock::id(),
        payer,
        CONFIG_ADDRESS,
        program_data(ENTROPY),
    ]);
    if p.deployed_round != 0 {
        keys.insert(round_pda(p.deployed_round).0);
    }
    if p.mining_epoch != 0 {
        keys.insert(epoch(p.mining_epoch));
    }
    if let Some(id) = live.filter(|id| (1..=LAST_PILOT_EPOCH).contains(id)) {
        keys.extend([epoch(id), calls::budget(id)]);
    }
    let mut floor = seed.slot;
    let mut skipped = None;
    if p.head != 0 {
        keys.insert(epoch(p.head));
    }
    // Pending credit is the highest priority. Avoid an epoch scan on that path.
    if (p.head != 0 && now >= p.head_expiry)
        || (p.deployed_round == 0 && live.is_some_and(|i| i > 1) && p.committed_through > 0)
    {
        let limit = p.committed_through.max(p.tail);
        ensure!(limit <= LAST_PILOT_EPOCH, "invalid pilot cursor");
        if limit > 0 {
            let index: Vec<_> = (1..=limit).map(epoch).collect();
            let list = rpc.accounts(&index, floor)?;
            floor = list.slot;
            for id in due_heads(&list, &p, now)? {
                keys.insert(epoch(id));
            }
            if p.deployed_round == 0 {
                for id in 1..=limit {
                    if !list.uninitialized(epoch(id))? {
                        let e = list.epoch(id)?;
                        if e.committed > 0
                            && e.deployed == 0
                            && !e.complete
                            && live.is_some_and(|current| id < current)
                        {
                            skipped = Some(id);
                            keys.insert(epoch(id));
                            break;
                        }
                    }
                }
            }
        }
    }
    let b = rpc.accounts(&keys.into_iter().collect::<Vec<_>>(), floor)?;
    ensure!(b.slot >= floor, "stale final bank");
    let fresh = b.protocol()?;
    ensure!(
        (p.head, p.mining_epoch, p.deployed_round)
            == (fresh.head, fresh.mining_epoch, fresh.deployed_round),
        "work changed, reread"
    );
    let p = fresh;
    let now = b.clock()?.unix_timestamp;
    let mut out = Observation {
        slot: b.slot,
        now,
        decision: Decision::Idle("no funded work"),
        pending_round: (p.deployed_round != 0).then_some(p.deployed_round),
        deadline: (p.deployed_round != 0).then_some(p.checkpoint_deadline),
        live_deadline: false,
        next_expiry: (p.head != 0).then_some(p.head_expiry),
        epoch_lamports: None,
        budget_gap: None,
        operating_gap: None,
        uncredited: false,
        payer_balance: b.get(payer)?.lamports,
        council_matches: b.council_matches,
    };
    let expired = due_heads(&b, &p, now)?;
    let act = |decision| {
        out.decision = decision;
        out
    };
    use Decision::{Act, Blocked, Idle};
    if b.ore_version().is_err() {
        return Ok(act(if expired.is_empty() {
            Blocked("unreviewed ORE deployment")
        } else {
            Act(Work::Expire(expired))
        }));
    }
    let id = p.deployed_round;
    let board = b.board().ok();
    ensure!(
        board.as_ref().map(|v| v.round_id) == board_id,
        "board changed, reread"
    );
    let m = b.miner(&p)?;
    let credited = id != 0 && m.as_ref().is_some_and(|m| m.checkpoint_id == id);
    if id != 0 && !credited && board_id.is_some_and(|r| r > id) {
        let key = round_pda(id).0;
        let deadline = if b.maybe(key)?.is_some() {
            let round: Round = b.native(key)?;
            ensure!(round.id == id, "wrong round");
            round.closes_at
        } else {
            // A null result is not proof of permanent closure. Require the
            // recorded deadline too and let the wrapper verify the native CPI.
            ensure!(
                b.slot >= p.checkpoint_deadline,
                "round missing before deadline"
            );
            p.checkpoint_deadline
        };
        let urgent = deadline.saturating_sub(b.slot) <= TWELVE_HOURS_SLOTS;
        let mut result = act(Act(if urgent || !expired.is_empty() {
            Work::Checkpoint(id)
        } else {
            Work::Pair {
                round: id,
                epoch: p.mining_epoch,
            }
        }));
        result.deadline = Some(deadline);
        result.live_deadline = b.maybe(key)?.is_some();
        result.uncredited = true;
        return Ok(result);
    }
    if !expired.is_empty() {
        return Ok(act(Act(Work::Expire(expired))));
    }
    if credited {
        return Ok(act(Act(Work::Settle {
            round: id,
            epoch: p.mining_epoch,
        })));
    }
    let Some(board) = board else {
        return Ok(act(Blocked("board unavailable")));
    };
    let current = p.number(board.round_id)?;
    if id == 0 && p.mining_epoch != 0 {
        let e = b.epoch(p.mining_epoch)?;
        if !e.complete && (current > e.id || e.recovering) {
            return Ok(act(Act(Work::Finish {
                epoch: e.id,
                tail: (e.weight > 0 && p.tail > 0).then_some(p.tail),
            })));
        }
    }
    if let Some(ended) = skipped {
        let e = b.epoch(ended)?;
        if !e.complete && current > e.id && e.committed > 0 && e.deployed == 0 {
            return Ok(act(Act(Work::Finish {
                epoch: e.id,
                tail: None,
            })));
        }
    }
    let sync = sync_work(&b, &p, now)?;
    if id != 0 {
        let mut result = act(sync.map(Act).unwrap_or(Idle("waiting for native result")));
        result.deadline = Some(p.checkpoint_deadline);
        result.uncredited = true;
        return Ok(result);
    }
    if !(1..=LAST_PILOT_EPOCH).contains(&current) || b.uninitialized(epoch(current))? {
        return Ok(act(sync.map(Act).unwrap_or(Idle("no active commitment"))));
    }
    let e = b.epoch(current)?;
    let mut budget_gap = None;
    let mut operating_gap = None;
    let decision =
        if e.committed == 0 || e.complete || e.recovering || current <= p.recovery_through {
            Idle("no eligible commitment")
        } else if e.deployed == 0 && e.due_at > now {
            Act(Work::MarkDue {
                epoch: e.id,
                before: e.due_at,
            })
        } else if p.stalled(&e, now)? {
            Blocked("review emergency eligibility")
        } else if b.council_matches == Some(false) {
            Blocked("review council or upgrade authority")
        } else if b.mining_version().is_err() {
            Blocked("mining compatibility")
        } else if b.slot >= deploy_before_slot {
            Idle("completion only")
        } else if !capacity_open(p.unrefined, b.treasury()?.total_unrefined, CAPACITY_BPS)? {
            Idle("at capacity")
        } else if board.end_slot == u64::MAX
            || !(board.start_slot..board.end_slot).contains(&b.slot)
            || board.round_id <= p.last_settled
        {
            Idle("board closed")
        } else {
            let rent = b.rent()?;
            let reserve = match m {
                None => first_reserve(&rent)?,
                Some(m) => rent
                    .minimum_balance(0)
                    .checked_add(if m.checkpoint_fee == 0 {
                        CHECKPOINT_FEE
                    } else {
                        0
                    })
                    .context("reserve overflow")?,
            };
            let (_, held) = b.budget_reserve(&e)?;
            let floor = rent.minimum_balance(0);
            if held < floor {
                budget_gap = Some((current, floor - held));
            }
            let operating = b.get(v.authority)?.lamports;
            if operating < reserve {
                operating_gap = Some(reserve - operating);
            }
            let n = LENGTH - (board.round_id - p.genesis) % LENGTH;
            let gross = plan(e.remaining, n)?.min(e.target);
            if operating_gap.is_some() {
                Blocked("operating reserve low")
            } else if budget_gap.is_some() {
                Blocked("epoch rent reserve low")
            } else if gross > e.remaining || gross / 25 < MIN_DEPLOY_LAMPORTS {
                Idle("remaining budget too small")
            } else {
                Act(Work::Deploy {
                    round: board.round_id,
                    epoch: current,
                })
            }
        };
    let mut result = act(match (decision, sync) {
        (Decision::Idle(_) | Decision::Blocked(_), Some(work)) => Act(work),
        (decision, _) => decision,
    });
    result.epoch_lamports = Some(e.committed);
    result.budget_gap = budget_gap;
    result.operating_gap = operating_gap;
    Ok(result)
}
