//! Read-only positions and bounded transaction construction for a wallet.
use super::*;
use anchor_lang::{InstructionData, ToAccountMetas};
use solana_program::instruction::Instruction;

pub fn pda(seeds: &[&[u8]]) -> Pubkey {
    Pubkey::find_program_address(seeds, &ID).0
}

pub fn epoch(id: u64) -> Pubkey {
    pda(&[b"epoch", &id.to_le_bytes()])
}

pub fn receipt(id: u64, owner: Pubkey) -> Pubkey {
    pda(&[b"receipt", &id.to_le_bytes(), owner.as_ref()])
}

#[derive(Default, Debug)]
pub struct Positions {
    /// Lamports due now, excluding unresolved deployments and earlier refunds.
    pub refundable_sol: u64,
    pub refund_epochs: Vec<u64>,
    /// Opening recovery can freeze other commitments. Require a separate action.
    pub recoverable_epochs: Vec<u64>,
    pub available_principal: u64,
    pub claimable_mining_rewards: u64,
    pub active_weight: u64,
    pub collected_on_open_receipts: u128,
    pub next_expiry: Option<i64>,
    pub final_expiry: Option<i64>,
    pub needs_finalization: Vec<u64>,
}

/// Supply each open wallet receipt once, from the same bank as the protocol.
pub fn summary(
    p: &Protocol,
    owner: Pubkey,
    now: i64,
    rows: &[(&MiningEpoch, &MiningReceipt)],
) -> Result<Positions> {
    let mut out = Positions::default();
    let mut seen = std::collections::BTreeSet::new();
    for &(e, r) in rows {
        require!(r.authority == owner && seen.insert(e.id), Fault::Phase);
        if e.complete || e.recovering {
            let due = e.due(r, e.remaining, r.refunded_sol)?;
            if due != 0 {
                out.refundable_sol = add(out.refundable_sol, due)?;
                out.refund_epochs.push(e.id);
            }
        } else if e.committed > 0 && (e.id <= p.recovery_through || p.stalled(e, now)?) {
            out.recoverable_epochs.push(e.id);
        }
        out.available_principal = add(
            out.available_principal,
            e.due(r, e.principal, r.collected_principal_shares)?,
        )?;
        out.collected_on_open_receipts = out
            .collected_on_open_receipts
            .checked_add(r.collected_rebate_shares as u128)
            .ok_or(error!(Fault::Math))?;
        if e.complete && !e.rebate_finalized {
            if now >= e.expires {
                out.needs_finalization.push(e.id);
                continue;
            }
            out.active_weight = add(
                out.active_weight,
                portion(e.weight, r.committed_sol, e.committed)?,
            )?;
            out.next_expiry = Some(out.next_expiry.unwrap_or(e.expires).min(e.expires));
            out.final_expiry = Some(out.final_expiry.unwrap_or(e.expires).max(e.expires));
        }
        let due = e.due(r, e.rewards(p, now)?, r.collected_rebate_shares)?;
        out.claimable_mining_rewards = add(out.claimable_mining_rewards, due)?;
    }
    Ok(out)
}

/// Open recovery separately from payment. Reread the epoch before requesting a refund.
pub fn recover_instruction(id: u64) -> Instruction {
    Instruction {
        program_id: ID,
        accounts: accounts::Recover {
            protocol: pda(&[b"protocol"]),
            epoch: epoch(id),
        }
        .to_account_metas(None),
        data: instruction::RecoverUnspentCapital {}.data(),
    }
}

/// Anyone can pay the fee. The receipt and destination use the same beneficiary.
pub fn refund_instruction(id: u64, beneficiary: Pubkey) -> Instruction {
    Instruction {
        program_id: ID,
        accounts: accounts::Refund {
            authority: beneficiary,
            epoch: epoch(id),
            budget: pda(&[b"epoch_sol", &id.to_le_bytes()]),
            receipt: receipt(id, beneficiary),
            system_program: solana_system_interface::program::ID,
        }
        .to_account_metas(None),
        data: instruction::ClaimSolRefund {}.data(),
    }
}

#[derive(Copy, Clone)]
pub enum Action {
    CollectPrincipal,
    CollectMiningRewards,
    CollectAll,
}

/// Upper bounds only. Final wallet envelopes and simulation may require smaller groups.
pub const COLLECTION_GROUP: usize = 7;
pub const BOOKING_GROUP: usize = 4;
pub fn batches(
    owner: Pubkey,
    destination: Pubkey,
    ids: &[u64],
    action: Action,
) -> Vec<Vec<Instruction>> {
    ids.chunks(COLLECTION_GROUP)
        .map(|chunk| {
            chunk
                .iter()
                .map(|&id| {
                    let keys = accounts::Collect {
                        authority: owner,
                        protocol: pda(&[b"protocol"]),
                        epoch: epoch(id),
                        receipt: receipt(id, owner),
                        mint: pda(&[b"mint"]),
                        destination,
                        principal_authority: pda(&[b"principal_authority"]),
                        rebate_authority: pda(&[b"rebate_authority"]),
                        principal: pda(&[b"principal"]),
                        rebates: pda(&[b"rebates"]),
                        token_program: token::ID,
                    };
                    Instruction {
                        program_id: ID,
                        accounts: keys.to_account_metas(None),
                        data: instruction::Collect {
                            principal: !matches!(action, Action::CollectMiningRewards),
                            rewards: !matches!(action, Action::CollectPrincipal),
                        }
                        .data(),
                    }
                })
                .collect()
        })
        .collect()
}

/// Suggested first epoch and count. Display these before signing. Explicit
/// requests outside the window are rejected in full by commit_batches.
pub fn suggested_booking(p: &Protocol, board_round: u64) -> Result<Option<(u64, u8)>> {
    let current = p.number(board_round)?;
    let end = add(current, u64::from(MAX_BOOKING))?.min(LAST_PILOT_EPOCH);
    let first = add(current.max(p.recovery_through), 1)?;
    if first > end {
        return Ok(None);
    }
    let count = (end - first + 1).min(u64::from(DEFAULT_BOOKING));
    Ok(Some((
        first,
        u8::try_from(count).map_err(|_| error!(Fault::Math))?,
    )))
}

/// Equal-sized commitments to consecutive, already initialized future epochs.
/// A wallet can reread receipts between transactions if enrollment changes.
pub fn commit_batches(
    p: &Protocol,
    board_round: u64,
    authority: Pubkey,
    first: u64,
    count: u8,
    per_epoch: u64,
) -> Result<Vec<Vec<Instruction>>> {
    require!((1..=MAX_BOOKING).contains(&count), Fault::Phase);
    require!(per_epoch >= MIN_COMMITMENT, Fault::Budget);
    per_epoch
        .checked_mul(count as u64)
        .ok_or(error!(Fault::Math))?;
    let last = add(first, u64::from(count) - 1)?;
    p.future(board_round, first)?;
    p.future(board_round, last)?;
    let mut instructions = Vec::with_capacity(count as usize);
    for id in first..=last {
        let keys = accounts::Commit {
            ore_data: program_data(ore_api::ID),
            entropy_data: program_data(ENTROPY),
            config: CONFIG_ADDRESS,
            miner: miner_pda(pda(&[b"miner_authority"])).0,
            treasury: TREASURY_ADDRESS,
            authority,
            protocol: pda(&[b"protocol"]),
            board: BOARD_ADDRESS,
            epoch: epoch(id),
            budget: pda(&[b"epoch_sol", &id.to_le_bytes()]),
            receipt: receipt(id, authority),
            system_program: solana_system_interface::program::ID,
        };
        instructions.push(Instruction {
            program_id: ID,
            accounts: keys.to_account_metas(None),
            data: instruction::CommitSol { amount: per_epoch }.data(),
        });
    }
    Ok(instructions
        .chunks(BOOKING_GROUP)
        .map(<[Instruction]>::to_vec)
        .collect())
}

/// Legacy display hint only. Sync means inspect the funding preview. Use the keeper
/// executor to decide whether a paid transaction is warranted. Missing RPC data
/// must be retried. Only a confirmed closed native round is represented by None.
#[derive(Debug, PartialEq, Eq)]
pub enum Maintenance {
    Checkpoint {
        round: u64,
        deadline: u64,
        forfeited: bool,
    },
    Settle(u64),
    Expire(u64),
    Sync,
}

pub fn maintenance(
    p: &Protocol,
    clock: &Clock,
    board: u64,
    checkpoint: u64,
    native: Option<&ore_api::state::Round>,
) -> Result<Maintenance> {
    let id = p.deployed_round;
    if id != 0 && checkpoint != id && board > id {
        let (deadline, forfeited) = if let Some(r) = native {
            require!(r.id == id, Fault::Native);
            // Reset can extend the provisional deployment deadline.
            (r.closes_at, clock.slot >= r.closes_at)
        } else {
            (p.checkpoint_deadline, true)
        };
        return Ok(Maintenance::Checkpoint {
            round: id,
            deadline,
            forfeited,
        });
    }
    if p.head != 0 && clock.unix_timestamp >= p.head_expiry {
        return Ok(Maintenance::Expire(p.head));
    }
    if id != 0 && checkpoint == id {
        return Ok(Maintenance::Settle(id));
    }
    Ok(Maintenance::Sync)
}

/// Can be submitted by any fee payer, including when there are no mining epochs.
pub fn sync_instruction() -> Instruction {
    let authority = pda(&[b"miner_authority"]);
    let keys = accounts::Vault {
        ore_data: program_data(ore_api::ID),
        protocol: pda(&[b"protocol"]),
        authority,
        miner: miner_pda(authority).0,
        treasury: TREASURY_ADDRESS,
        issuer: pda(&[b"mint_authority"]),
        mint: pda(&[b"mint"]),
        rebates: pda(&[b"rebates"]),
        token_program: token::ID,
    };
    Instruction {
        program_id: ID,
        accounts: keys.to_account_metas(None),
        data: instruction::SyncRewards {}.data(),
    }
}
