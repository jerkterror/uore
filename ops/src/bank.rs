//! Bank snapshots. A missing account is meaningful only inside a complete response.
use crate::calls::vault;
use anchor_lang::{AccountDeserialize, Space};
use anchor_spl::token::spl_token;
use anyhow::{bail, ensure, Context, Result};
use ore_api::{
    consts::*,
    state::{miner_pda, Board, Miner, Treasury},
};
use solana_sdk::{
    account::Account, clock::Clock, hash::hash, program_pack::Pack, pubkey::Pubkey, sysvar,
};
use std::collections::BTreeMap;
use steel::Discriminator;
use uore_epoch::{
    client::*, program_data, MiningEpoch, MiningReceipt, Protocol, CONFIG_HASH, ENTROPY,
    ENTROPY_SLOT, ID, LOADER, ORE_SLOT,
};

#[derive(Clone)]
pub struct Bank {
    pub slot: u64,
    // Set on authenticated RPC reads that include the local release policy.
    pub(crate) council_matches: Option<bool>,
    accounts: BTreeMap<Pubkey, Option<Account>>,
}

impl Bank {
    pub fn new(slot: u64, keys: &[Pubkey], values: Vec<Option<Account>>) -> Result<Self> {
        ensure!(
            keys.len() == values.len() && !keys.is_empty() && keys.len() <= 100,
            "incomplete snapshot"
        );
        let accounts = keys.iter().copied().zip(values).collect::<BTreeMap<_, _>>();
        ensure!(accounts.len() == keys.len(), "duplicate snapshot key");
        Ok(Self {
            slot,
            accounts,
            council_matches: None,
        })
    }

    pub fn maybe(&self, key: Pubkey) -> Result<Option<&Account>> {
        Ok(self
            .accounts
            .get(&key)
            .with_context(|| format!("missing response for {key}"))?
            .as_ref())
    }

    pub fn get(&self, key: Pubkey) -> Result<&Account> {
        self.maybe(key)?
            .with_context(|| format!("missing required account {key}"))
    }

    pub fn rent(&self) -> Result<solana_sdk::rent::Rent> {
        let a = self.get(sysvar::rent::id())?;
        ensure!(a.owner == sysvar::id() && !a.executable, "invalid rent");
        Ok(bincode::deserialize(&a.data)?)
    }

    pub fn uninitialized(&self, key: Pubkey) -> Result<bool> {
        Ok(self
            .maybe(key)?
            .is_none_or(|a| a.owner == Pubkey::default() && !a.executable && a.data.is_empty()))
    }

    /// No assumption about the rent schedule when the epoch opened.
    /// A missing user liability is a hard error, never an operating top-up.
    pub fn budget_reserve(&self, e: &MiningEpoch) -> Result<(u64, u64)> {
        let key = crate::calls::budget(e.id);
        ensure!(self.uninitialized(key)?, "wrong budget owner or data");
        let amount = self.get(key)?.lamports;
        e.check_custody(amount, 0)?;
        let owed = e
            .remaining
            .checked_sub(e.refunded)
            .context("invalid refunds")?;
        Ok((
            amount,
            amount
                .checked_sub(owed)
                .context("missing participant capital")?,
        ))
    }

    pub fn clock(&self) -> Result<Clock> {
        let acc = self.get(sysvar::clock::id())?;
        ensure!(acc.owner == sysvar::id(), "invalid clock");
        let clock: Clock = bincode::deserialize(&acc.data)?;
        ensure!(clock.slot == self.slot, "clock and snapshot disagree");
        Ok(clock)
    }

    pub fn local<T: AccountDeserialize + Space>(&self, key: Pubkey) -> Result<T> {
        let acc = self.get(key)?;
        ensure!(
            acc.owner == ID && !acc.executable && acc.data.len() == 8 + T::INIT_SPACE,
            "wrapper layout"
        );
        Ok(T::try_deserialize(&mut &acc.data[..])?)
    }

    pub fn protocol(&self) -> Result<Protocol> {
        self.local(pda(&[b"protocol"]))
    }

    pub fn epoch(&self, id: u64) -> Result<MiningEpoch> {
        let e: MiningEpoch = self.local(epoch(id))?;
        ensure!(e.id == id, "wrong epoch");
        Ok(e)
    }

    pub fn receipt(&self, id: u64, owner: Pubkey) -> Result<Option<MiningReceipt>> {
        let key = receipt(id, owner);
        if self.uninitialized(key)? {
            return Ok(None);
        }
        let r: MiningReceipt = self.local(key)?;
        ensure!(
            r.epoch_id == id && r.authority == owner && r.committed_sol > 0,
            "receipt identity"
        );
        Ok(Some(r))
    }

    pub fn native<T: bytemuck::Pod + Discriminator>(&self, key: Pubkey) -> Result<T> {
        let a = self.get(key)?;
        ensure!(
            a.owner == ore_api::ID
                && !a.executable
                && a.data.len() == 8 + size_of::<T>()
                && a.data[0] == T::discriminator(),
            "native identity or layout"
        );
        Ok(bytemuck::pod_read_unaligned(&a.data[8..]))
    }

    pub fn board(&self) -> Result<Board> {
        self.native(BOARD_ADDRESS)
    }

    pub fn miner(&self, p: &Protocol) -> Result<Option<Miner>> {
        let v = vault();
        let key = miner_pda(v.authority).0;
        let blank = match self.maybe(key)? {
            None => true,
            Some(a) => a.owner == Pubkey::default() && a.data.is_empty(),
        };
        if blank {
            ensure!(
                p.deployed_round == 0
                    && p.last_settled == 0
                    && p.locked == 0
                    && p.unrefined == 0
                    && p.recognized_refined == 0,
                "lost miner"
            );
            return Ok(None);
        }
        let m: Miner = self.native(key)?;
        ensure!(
            m.authority == v.authority
                && m.auto_return == 1
                && m.sol_returned == 0
                && m.round_id == p.last_settled.max(p.deployed_round),
            "unexpected miner"
        );
        if p.deployed_round == 0 || m.checkpoint_id != p.deployed_round {
            ensure!(
                m.checkpoint_id == p.last_settled && m.ore_unrefined == p.unrefined,
                "unreconciled position"
            );
        }
        Ok(Some(m))
    }

    pub fn treasury(&self) -> Result<Treasury> {
        self.native(TREASURY_ADDRESS)
    }

    pub fn supply(&self) -> Result<u64> {
        let v = vault();
        let acc = self.get(v.mint)?;
        ensure!(acc.owner == spl_token::ID, "token program");
        let m = spl_token::state::Mint::unpack(&acc.data)?;
        ensure!(
            m.decimals == TOKEN_DECIMALS
                && m.freeze_authority.is_none()
                && m.mint_authority == Some(v.issuer).into(),
            "invalid mint"
        );
        Ok(m.supply)
    }

    fn version(&self, program: Pubkey, slot: u64) -> Result<()> {
        let a = self.get(program_data(program))?;
        ensure!(
            a.owner == LOADER
                && a.data.len() > 45
                && a.data[..4] == 3u32.to_le_bytes()
                && a.data[4..12] == slot.to_le_bytes(),
            "unreviewed native deployment {program}"
        );
        Ok(())
    }

    pub fn ore_version(&self) -> Result<()> {
        self.version(ore_api::ID, ORE_SLOT)
    }

    pub fn mining_version(&self) -> Result<()> {
        ensure!(
            self.council_matches != Some(false),
            "review council or upgrade authority before new exposure"
        );
        self.ore_version()?;
        self.version(ENTROPY, ENTROPY_SLOT)?;
        let cfg = self.get(CONFIG_ADDRESS)?;
        if cfg.owner != ore_api::ID || hash(&cfg.data).to_bytes() != CONFIG_HASH {
            bail!("unreviewed mining config")
        }
        Ok(())
    }
}

pub trait Read {
    /// Exactly one coherent confirmed bank, at least min_slot. Never fill holes with nulls.
    fn accounts(&mut self, keys: &[Pubkey], min_slot: u64) -> Result<Bank>;
}
