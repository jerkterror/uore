//! Common transaction boundary. Simulate the exact message before any signature.
use crate::bank::Read;
use anyhow::{ensure, Result};
use solana_sdk::{
    compute_budget::ComputeBudgetInstruction as Budget, hash::Hash, instruction::Instruction,
    message::Message, pubkey::Pubkey, transaction::Transaction,
};
pub const WIRE_LIMIT: usize = 1232;
#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub slot: u64,
    pub hash: Hash,
    pub last_valid_height: u64,
}

pub enum Simulation {
    Success(u64),
    Rejected(String),
}

pub trait Preflight: Read {
    fn block(&mut self, floor: u64) -> Result<Block>;
    fn simulate(&mut self, tx: &Transaction, floor: u64) -> Result<Simulation>;
    fn fee(&mut self, msg: &Message, floor: u64) -> Result<u64>;
}

#[derive(Clone, Copy)]
pub struct Limits {
    pub max_cu: u32,
    pub micro_price: u64,
    pub max_fee: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_cu: 650_000,
            micro_price: 0,
            max_fee: 15_000,
        }
    }
}

pub struct Envelope {
    pub tx: Transaction,
    pub block: Block,
    pub bytes: usize,
    pub fee: u64,
    pub units: u64,
    pub limit: u32,
}

impl Envelope {
    /// Only exact signatures may change. Any added wallet instructions need a new preflight.
    pub fn verify_signed(&self, signed: &Transaction) -> Result<()> {
        ensure!(
            signed.message == self.tx.message
                && signed.signatures.len() == self.tx.signatures.len()
                && bincode::serialized_size(signed)? == self.bytes as u64,
            "wallet message changed"
        );
        signed.verify()?;
        Ok(())
    }
}

pub enum Fit {
    Ready(Envelope),
    Oversize,
    Rejected(String),
}

fn unsigned(
    calls: &[Instruction],
    payer: Pubkey,
    hash: Hash,
    units: u32,
    price: u64,
) -> Transaction {
    let mut ix = vec![
        Budget::set_compute_unit_limit(units),
        Budget::set_compute_unit_price(price),
    ];
    ix.extend_from_slice(calls);
    Transaction::new_unsigned(Message::new_with_blockhash(&ix, Some(&payer), &hash))
}

pub fn prepare(
    rpc: &mut impl Preflight,
    block: Block,
    payer: Pubkey,
    calls: &[Instruction],
    l: Limits,
) -> Result<Fit> {
    ensure!(
        (1..=1_400_000).contains(&l.max_cu)
            && !calls.is_empty()
            && calls.len() <= 12
            && calls.iter().map(|ix| ix.accounts.len()).sum::<usize>() < 220,
        "invalid transaction envelope"
    );
    let probe = unsigned(calls, payer, block.hash, l.max_cu, l.micro_price);
    let bytes = bincode::serialized_size(&probe)? as usize;
    if bytes > WIRE_LIMIT || probe.message.account_keys.len() > 64 {
        return Ok(Fit::Oversize);
    }
    let used = match rpc.simulate(&probe, block.slot)? {
        Simulation::Success(n) => n,
        Simulation::Rejected(s) => return Ok(Fit::Rejected(s)),
    };
    ensure!(used > 0 && used <= l.max_cu as u64, "invalid simulation CU");
    let limit = (used * 115).div_ceil(100) + 1_000;
    if limit > u64::from(l.max_cu) {
        return Ok(Fit::Oversize);
    }
    let limit = u32::try_from(limit)?;
    let tx = unsigned(calls, payer, block.hash, limit, l.micro_price);
    ensure!(
        bincode::serialized_size(&tx)? as usize == bytes,
        "wire size changed"
    );
    let units = match rpc.simulate(&tx, block.slot)? {
        Simulation::Success(n) => n,
        Simulation::Rejected(s) => return Ok(Fit::Rejected(s)),
    };
    if units == 0 || units > limit as u64 {
        return Ok(Fit::Rejected("compute budget changed".to_owned()));
    }
    let fee = rpc.fee(&tx.message, block.slot)?;
    let priority = (u128::from(limit) * u128::from(l.micro_price)).div_ceil(1_000_000);
    ensure!(
        fee > 0 && priority <= u128::from(fee),
        "invalid fee or impossible priority component"
    );
    // A valid but expensive pair may still permit a standalone checkpoint.
    // Never fall back on malformed or missing quotes.
    if fee > l.max_fee {
        return Ok(Fit::Rejected("fee exceeds limit".to_owned()));
    }
    Ok(Fit::Ready(Envelope {
        tx,
        block,
        bytes,
        fee,
        units,
        limit,
    }))
}
