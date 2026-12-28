//! Bounded, crash-resumable executor. The journal is local bookkeeping, never
//! a source of mining amounts, destination accounts, or instruction data.
use crate::{
    envelope::*,
    keeper::{observe_until, Decision, Observation, Work},
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use solana_sdk::{
    signature::{Keypair, Signature, Signer},
    transaction::Transaction,
};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use uore_epoch::ID;

pub trait Submit: Preflight {
    fn submit(&mut self, tx: &Transaction, min_slot: u64) -> Result<Signature>;
    fn status(&mut self, id: &Signature, min_slot: u64) -> Result<Status>;
    fn finalized_height(&mut self, min_slot: u64) -> Result<u64>;
}

#[derive(Clone, Copy, Debug)]
pub enum Status {
    Confirmed(u64),
    Failed(u64),
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub daily_fees: u64,
    pub protected_fees: u64,
    pub max_fee: u64,
    pub max_cu: u32,
    pub micro_price: u64,
    pub max_attempts: u8,
    pub standby_seconds: u32,
    pub minimum_balance: u64,
    /// Explicit opt-in. Zero or omitted keeps this operator on completion work.
    #[serde(default)]
    pub deploy_before_slot: u64,
}

impl Policy {
    pub fn check(self) -> Result<()> {
        ensure!(
            self.daily_fees > self.protected_fees
                && self.protected_fees >= self.max_fee
                && self.max_fee > 0
                && self.max_attempts > 0
                && self.max_attempts <= 8
                && self.max_cu > 0
                && self.max_cu <= 1_400_000
                && self.standby_seconds <= 120,
            "invalid keeper policy"
        );
        Ok(())
    }

    fn limits(self) -> Limits {
        Limits {
            max_fee: self.max_fee,
            micro_price: self.micro_price,
            max_cu: self.max_cu,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Attempt {
    work: Work,
    signature: String,
    preflight_slot: u64,
    valid_through: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    identity: String,
    pub floor: u64,
    day: i64,
    pub reserved: u64,
    pending: Option<Attempt>,
    last: Option<Work>,
    attempts: u8,
    first_seen: i64,
}

impl Journal {
    fn blank(identity: String) -> Self {
        Self {
            identity,
            floor: 0,
            day: 0,
            reserved: 0,
            pending: None,
            last: None,
            attempts: 0,
            first_seen: 0,
        }
    }

    pub fn pending(&self) -> Option<&Work> {
        self.pending.as_ref().map(|a| &a.work)
    }
}

#[derive(Debug)]
pub enum Outcome {
    Quiet(&'static str),
    Blocked(&'static str),
    Standby(Work),
    Waiting(Work),
    Observed(Work),
    Failed(Work),
    Submitted(Work, Signature),
    Simulated(Work),
}

// A duplicate descriptor (including one inherited during process creation)
// can outlive a runner. Release the lock on the open file description before
// closing our descriptor. Never unlock a failed acquisition.
struct Lease(File);
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub struct Runner {
    pub policy: Policy,
    pub journal: Journal,
    path: PathBuf,
    _lock: Lease,
    pub observation: Option<Observation>,
    pub last_fee: Option<u64>,
}

impl Runner {
    pub fn open(dir: &Path, genesis: &str, payer: &Keypair, policy: Policy) -> Result<Self> {
        policy.check()?;
        ensure!(!genesis.is_empty(), "missing genesis");
        fs::create_dir_all(dir)?;
        let path = dir.join("attempts.json");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(dir.join("lease"))?;
        lock.try_lock().context("keeper journal in use")?;
        let lock = Lease(lock);
        let identity = format!("{}:{}:{}", genesis, ID, payer.pubkey());
        let journal: Journal = match fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Journal::blank(identity.clone()),
            Err(e) => return Err(e.into()),
        };
        ensure!(journal.identity == identity, "journal identity changed");
        Ok(Self {
            policy,
            journal,
            path,
            _lock: lock,
            observation: None,
            last_fee: None,
        })
    }

    fn save(&self) -> Result<()> {
        let tmp = self.path.with_extension("tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&serde_json::to_vec(&self.journal)?)?;
        file.sync_all()?;
        fs::rename(&tmp, &self.path)?;
        File::open(self.path.parent().context("journal parent")?)?.sync_all()?;
        Ok(())
    }

    fn confirm(&mut self, rpc: &mut impl Submit, prior: Attempt) -> Result<Outcome> {
        let floor = self.journal.floor.max(prior.preflight_slot);
        let work = prior.work;
        let (done, slot) = work.observed(rpc, floor)?;
        self.journal.floor = slot;
        let resolved = if done {
            true
        } else {
            let status = rpc.status(&prior.signature.parse()?, slot)?;
            match status {
                Status::Confirmed(at) => {
                    let (ok, s) = work.observed(rpc, slot.max(at))?;
                    self.journal.floor = s;
                    ensure!(
                        ok,
                        "confirmed signature without the expected state transition"
                    );
                    true
                }
                Status::Failed(at) => {
                    self.journal.floor = slot.max(at);
                    false
                }
                Status::Unknown => {
                    if rpc.finalized_height(prior.preflight_slot)? <= prior.valid_through {
                        return Ok(Outcome::Waiting(work));
                    }
                    false
                }
            }
        };
        self.journal.pending = None;
        if resolved {
            self.journal.last = None;
            self.journal.attempts = 0;
        }
        self.save()?;
        Ok(if resolved {
            Outcome::Observed(work)
        } else {
            Outcome::Failed(work)
        })
    }

    /// At most one send. Always use a new observation after a prior attempt.
    /// On a transport error call tick again with a healthy independent endpoint.
    pub fn tick(
        &mut self,
        rpc: &mut impl Submit,
        payer: &Keypair,
        execute: bool,
    ) -> Result<Outcome> {
        ensure!(
            self.journal
                .identity
                .ends_with(&format!(":{}", payer.pubkey())),
            "wrong operator key"
        );
        self.observation = None;
        self.last_fee = None;
        if let Some(prior) = self.journal.pending.clone() {
            return self.confirm(rpc, prior);
        }
        self.observation = Some(observe_until(
            rpc,
            payer.pubkey(),
            self.journal.floor,
            self.policy.deploy_before_slot,
        )?);
        let o = self.observation.as_ref().context("observation")?;
        self.journal.floor = o.slot;
        let mut work = match &o.decision {
            Decision::Act(w) => w.clone(),
            Decision::Idle(s) => return Ok(Outcome::Quiet(s)),
            Decision::Blocked(s) => return Ok(Outcome::Blocked(s)),
        };
        let day = o.now.div_euclid(86_400);
        ensure!(day >= self.journal.day, "clock moved backwards");
        if day > self.journal.day {
            self.journal.day = day;
            self.journal.reserved = 0;
        }
        let first = !self
            .journal
            .last
            .as_ref()
            .is_some_and(|last| work.same_obligation(last));
        if first {
            self.journal.first_seen = o.now;
            self.journal.last = Some(work.clone());
            self.journal.attempts = 0;
        } else if self.journal.attempts > 0 {
            // Protect native credit alone after any failed pair. Preserve the
            // same round's fee counter and the standby's original grace period.
            if let Work::Pair { round, .. } = work {
                work = Work::Checkpoint(round)
            }
        }
        let near = o.deadline.is_some_and(|s| s.saturating_sub(o.slot) < 1_000)
            || o.next_expiry.is_some_and(|s| s.saturating_sub(o.now) < 180);
        if !near
            && o.now.saturating_sub(self.journal.first_seen)
                < i64::from(self.policy.standby_seconds)
        {
            // A supervisor may restart us after a single poll. Persist the
            // initial observation once, so the grace period can finish.
            if execute && first {
                self.save()?;
            }
            return Ok(Outcome::Standby(work));
        }
        if self.journal.attempts >= self.policy.max_attempts {
            return Ok(Outcome::Blocked("attempt limit reached"));
        }
        let block = rpc.block(o.slot)?;
        ensure!(block.slot >= o.slot, "stale blockhash");
        if matches!(work, Work::Deploy { .. }) && block.slot >= self.policy.deploy_before_slot {
            return Ok(Outcome::Quiet("completion only"));
        }
        let prepared = loop {
            match prepare(
                rpc,
                block,
                payer.pubkey(),
                &work.calls(payer.pubkey()),
                self.policy.limits(),
            )? {
                Fit::Ready(env) => break env,
                fit => {
                    if let Some(next) = work.fallback() {
                        work = next;
                        continue;
                    }
                    match fit {
                        Fit::Rejected(reason) => bail!("preflight rejected {work:?}: {reason}"),
                        _ => bail!("transaction exceeds budget for {work:?}"),
                    }
                }
            }
        };
        self.last_fee = Some(prepared.fee);
        if !execute {
            return Ok(Outcome::Simulated(work));
        }
        // Reserve the configured per-action maximum. A lost response cannot make
        // capacity available twice or transfer the final completion budget to deployment.
        let reserve = if work.completion() {
            0
        } else {
            self.policy.protected_fees
        };
        let next = self
            .journal
            .reserved
            .checked_add(self.policy.max_fee)
            .context("fee total")?;
        ensure!(
            next <= self.policy.daily_fees - reserve
                && o.payer_balance
                    >= self
                        .policy
                        .minimum_balance
                        .checked_add(self.policy.max_fee)
                        .and_then(|n| n.checked_add(reserve))
                        .context("balance threshold")?,
            "fee guard, protect completion budget"
        );
        let mut tx = prepared.tx.clone();
        ensure!(
            tx.signatures.len() == 1 && tx.message.account_keys[0] == payer.pubkey(),
            "unexpected keeper signer"
        );
        tx.try_sign(&[payer], block.hash)?;
        prepared.verify_signed(&tx)?;
        let sig = tx.signatures[0];
        self.journal.floor = block.slot;
        self.journal.reserved = next;
        self.journal.attempts += 1;
        self.journal.pending = Some(Attempt {
            work: work.clone(),
            signature: sig.to_string(),
            preflight_slot: block.slot,
            valid_through: block.last_valid_height,
        });
        // Keep the requested action as retry identity, even after a simulation fallback.
        self.save()?;
        let accepted = rpc.submit(&tx, block.slot)?;
        ensure!(
            accepted == sig,
            "unexpected signature, reconcile before retry"
        );
        Ok(Outcome::Submitted(work, sig))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_lifetime_is_the_runner_lifetime() {
        let root = tempfile::tempdir().unwrap();
        let key = Keypair::new();
        let open = || {
            Runner::open(
                root.path(),
                "test",
                &key,
                Policy {
                    daily_fees: 1_000_000,
                    protected_fees: 20_000,
                    max_fee: 7_000,
                    max_cu: 500_000,
                    micro_price: 0,
                    max_attempts: 2,
                    standby_seconds: 8,
                    minimum_balance: 10_000,
                    deploy_before_slot: 0,
                },
            )
        };
        let first = open().unwrap();
        let inherited = first._lock.0.try_clone().unwrap();
        assert!(open().is_err());
        drop(first);
        let second = open().expect("idle handle must not delay takeover");
        drop(inherited);
        assert!(open().is_err());
        drop(second);
        assert!(open().is_ok());
    }
}
