//! All financial quantities are integer base units. Index products split into whole and fractional parts.
use super::*;

/// Native ORE round IDs per mining day. Fixed for the lifetime of a pool.
pub const LENGTH: u64 = 1_100;
/// Maximum fraction of newly recognized refining income allocated to rewards.
pub const REWARD_CAP_BPS: u16 = 1_500;
// Local candidates. No instruction can change these for an existing binary.
pub const CAPACITY_BPS: u16 = if cfg!(feature = "capacity-five") {
    500
} else {
    250
};
pub const LAST_PILOT_EPOCH: u64 = 100;
pub const MAX_BOOKING: u8 = 30;
pub const DEFAULT_BOOKING: u8 = 7;

pub fn capacity_open(vault: u64, global: u64, limit: u16) -> Result<bool> {
    require!((1..=10_000).contains(&limit), Fault::Math);
    require!(vault <= global, Fault::Native);
    if global == 0 {
        return Ok(false);
    }
    let lhs = u128::from(vault)
        .checked_mul(10_000)
        .ok_or(error!(Fault::Math))?;
    let rhs = u128::from(global)
        .checked_mul(u128::from(limit))
        .ok_or(error!(Fault::Math))?;
    Ok(lhs < rhs)
}

pub const RESERVE: u64 = ore_api::consts::ONE_ORE;
pub const MAX_BACKING: u64 = 3_000_000 * RESERVE;
// Provisional local floor. A native-minimum-sized deployment can lose most
// of its output to per-round share rounding after a large independent burn.
pub const MIN_COMMITMENT: u64 = 10_000_000;
// Reviewed native configuration. This estimate starts a fallback recovery
// clock only. Native IDs remain authoritative for all mining windows.
const ROUND_SECONDS: i64 = 144;
pub const TERM: i64 = 180 * 86_400;
pub const HALT: i64 = 14 * 86_400;
pub const FACTOR: u128 = 1 << 48;
pub const UNIT: u128 = 1_000_000_000_000_000_000;

pub fn narrow(n: u128) -> Result<u64> {
    u64::try_from(n).map_err(|_| error!(Fault::Math))
}

pub fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b).ok_or(error!(Fault::Math))
}

pub fn sub(a: u64, b: u64) -> Result<u64> {
    a.checked_sub(b).ok_or(error!(Fault::Math))
}

pub fn portion(pool: u64, amount: u64, total: u64) -> Result<u64> {
    require!(total > 0 && amount <= total, Fault::Math);
    narrow(pool as u128 * amount as u128 / total as u128)
}

pub fn plan(budget: u64, n: u64) -> Result<u64> {
    require!((1..=LENGTH).contains(&n), Fault::Phase);
    let divisor = 100_000 + 10_504 * (n as u128 - 1);
    narrow(budget as u128 * 100_000 / divisor / 25 * 25)
}

/// Weight is 100% of the productive exposure surrendered by this award.
pub fn weight(d: u64, refined: u64, post: u64) -> Result<u64> {
    portion(d, refined, post)
}

/// Only surviving weights participate after a missed expiry. Apply the cap
/// and survivor fraction together so there is only one effective floor.
fn reward_cap(gain: u64, active: u64, cutoff: u64) -> u128 {
    let bps = u128::from(REWARD_CAP_BPS);
    if cutoff <= active {
        return u128::from(gain) * bps / 10_000;
    }
    // gain * active fits u128. Multiplying by bps first might overflow.
    // Split off whole multiples of the divisor and keep the full residue.
    let n = u128::from(gain) * u128::from(active);
    let d = 10_000 * u128::from(cutoff);
    (n / d) * bps + (n % d) * bps / d
}

pub fn accrued(w: u64, start: u128, end: u128) -> Result<u64> {
    let delta = end.checked_sub(start).ok_or(error!(Fault::Math))?;
    let w = w as u128;
    let whole = (delta / UNIT).checked_mul(w).ok_or(error!(Fault::Math))?;
    narrow(
        whole
            .checked_add((delta % UNIT) * w / UNIT)
            .ok_or(error!(Fault::Math))?,
    )
}

#[account]
#[derive(InitSpace, Default)]
pub struct Protocol {
    pub genesis: u64,
    pub bootstrap: Pubkey,
    pub locked: u64,
    pub committed_through: u64,
    pub recovery_through: u64,
    pub last_completed_epoch: u64,
    pub progress_at: i64,
    pub mining_epoch: u64,
    pub deployed_round: u64,
    pub last_settled: u64,
    pub gross: u64,
    pub checkpoint_deadline: u64,
    pub returned_before: u64,
    pub authority_after_deploy: u64,
    pub unrefined: u64,
    pub recognized_refined: u64,
    pub factor: u128,
    pub active_weight: u64,
    pub cutoff_weight: u64,
    pub index: u128,
    pub remainder: u64,
    pub funded: u128,
    pub head: u64,
    pub head_expiry: i64,
    pub tail: u64,
}

#[account]
#[derive(InitSpace, Default)]
pub struct MiningEpoch {
    pub id: u64,
    pub payer: Pubkey,
    pub committed: u64,
    pub due_at: i64,
    pub recovering: bool,
    pub locked: u64,
    pub dust_awards: u64,
    pub remaining: u64,
    pub target: u64,
    pub deployed: u128,
    pub returned: u128,
    pub principal: u64,
    pub collected_principal: u64,
    pub refunded: u64,
    pub outstanding: u64,
    pub complete: bool,
    pub weight: u64,
    pub activated_at: i64,
    pub expires: i64,
    pub start_index: u128,
    pub end_index: u128,
    pub next: u64,
    pub next_expiry: i64,
    pub rebate_finalized: bool,
    pub collected_rebate_shares: u64,
}

#[account]
#[derive(InitSpace, Default)]
pub struct MiningReceipt {
    pub authority: Pubkey,
    pub epoch_id: u64,
    pub committed_sol: u64,
    pub collected_principal_shares: u64,
    pub collected_rebate_shares: u64,
    pub refunded_sol: u64,
}

impl Protocol {
    pub fn number(&self, round: u64) -> Result<u64> {
        Ok(sub(round, self.genesis)? / LENGTH)
    }

    pub fn future(&self, round: u64, id: u64) -> Result<()> {
        require!(id <= LAST_PILOT_EPOCH, Fault::PilotClosed);
        require!(id > self.recovery_through, Fault::Recovery);
        require!(
            (1..=u64::from(MAX_BOOKING)).contains(&sub(id, self.number(round)?)?),
            Fault::Phase
        );
        Ok(())
    }

    pub fn record_commitment(
        &mut self,
        e: &mut MiningEpoch,
        round: u64,
        now: i64,
        owner: Pubkey,
    ) -> Result<()> {
        self.future(round, e.id)?;
        require!(
            self.mining_epoch == 0
                || (self.mining_epoch > self.recovery_through
                    && now
                        < self
                            .progress_at
                            .checked_add(HALT)
                            .ok_or(error!(Fault::Math))?),
            Fault::Recovery
        );
        require!(
            self.locked == RESERVE || self.bootstrap == owner,
            Fault::Bootstrap
        );
        require!(!e.recovering && !e.complete, Fault::Recovery);
        if e.committed == 0 {
            let start = add(
                self.genesis,
                e.id.checked_mul(LENGTH).ok_or(error!(Fault::Math))?,
            )?;
            let wait = i64::try_from(sub(start, round)?).map_err(|_| error!(Fault::Math))?;
            e.due_at = now
                .checked_add(wait.checked_mul(ROUND_SECONDS).ok_or(error!(Fault::Math))?)
                .ok_or(error!(Fault::Math))?;
        } else {
            require!(!self.stalled(e, now)?, Fault::Recovery);
        }
        self.committed_through = self.committed_through.max(e.id);
        Ok(())
    }

    pub fn stalled(&self, e: &MiningEpoch, now: i64) -> Result<bool> {
        // An active miner blocks all later deployments. Its deadline takes
        // precedence even for later receipts with distant start dates.
        let blocked = self.mining_epoch != 0 && e.id >= self.mining_epoch;
        let since = if e.deployed > 0 || blocked {
            self.progress_at
        } else {
            e.due_at
        };
        Ok(now >= since.checked_add(HALT).ok_or(error!(Fault::Math))?)
    }

    pub fn recover(&mut self, e: &mut MiningEpoch, now: i64) -> Result<()> {
        require!(
            e.committed > 0 && !e.complete && !e.recovering,
            Fault::Recovery
        );
        if e.id > self.recovery_through {
            require!(self.stalled(e, now)?, Fault::Recovery);
            // An old missed epoch can unlock its own SOL, but cannot
            // cancel newer business after proven service. Later skipped
            // completions never mask an active miner that remains stuck.
            let historical = e.deployed == 0
                && if self.mining_epoch == 0 {
                    e.id <= self.last_completed_epoch
                } else {
                    e.id < self.mining_epoch
                };
            if !historical {
                self.recovery_through = self.committed_through;
            }
        }
        e.recovering = true;
        if e.deployed == 0 {
            e.complete = true;
            e.rebate_finalized = true;
        }
        Ok(())
    }

    pub fn split_principal(&mut self, e: &mut MiningEpoch, issued: u64) -> Result<u64> {
        let lock = sub(RESERVE, self.locked)?.min(issued);
        if lock > 0 {
            // Enrollment was exclusive until the lock was fully funded.
            require!(e.outstanding == 1, Fault::Bootstrap);
            self.locked = add(self.locked, lock)?;
            e.locked = add(e.locked, lock)?;
        }
        e.principal = add(e.principal, sub(issued, lock)?)?;
        Ok(lock)
    }

    pub fn ready(&self, now: i64) -> Result<()> {
        require!(self.head == 0 || now < self.head_expiry, Fault::Expired);
        Ok(())
    }

    pub fn activate(
        &mut self,
        e: &mut MiningEpoch,
        prior: Option<&mut MiningEpoch>,
        now: i64,
    ) -> Result<()> {
        self.ready(now)?;
        require!(!e.complete, Fault::Phase);
        e.complete = true;
        if e.weight == 0 {
            e.rebate_finalized = true;
            return Ok(());
        }
        e.activated_at = now;
        e.expires = now.checked_add(TERM).ok_or(error!(Fault::Math))?;
        e.start_index = self.index;
        if self.tail == 0 {
            self.head = e.id;
            self.head_expiry = e.expires;
        } else {
            let p = prior.ok_or(error!(Fault::Queue))?;
            require!(
                p.id == self.tail && p.next == 0 && p.id < e.id && p.expires <= e.expires,
                Fault::Queue
            );
            p.next = e.id;
            p.next_expiry = e.expires;
        }
        self.tail = e.id;
        self.remainder = 0;
        self.active_weight = add(self.active_weight, e.weight)?;
        Ok(())
    }

    pub fn expire(&mut self, e: &mut MiningEpoch, now: i64) -> Result<()> {
        require!(
            self.head == e.id && e.complete && !e.rebate_finalized && now >= e.expires,
            Fault::Queue
        );
        // No new funding can have crossed the deadline. Retain the original
        // denominator for the first observation after a missed deadline.
        if self.cutoff_weight == 0 {
            self.cutoff_weight = self.active_weight;
        }
        self.active_weight = sub(self.active_weight, e.weight)?;
        self.remainder = 0;
        self.head = e.next;
        self.head_expiry = e.next_expiry;
        if self.head == 0 {
            self.tail = 0;
        }
        e.end_index = self.index;
        e.rebate_finalized = true;
        Ok(())
    }

    pub fn fund(
        &mut self,
        now: i64,
        factor: u128,
        refined: u64,
        backing: u64,
        supply: u64,
        mandatory: bool,
    ) -> Result<u64> {
        self.ready(now)?;
        let gain = sub(refined, self.recognized_refined)?;
        let delta = factor
            .checked_sub(self.factor)
            .ok_or(error!(Fault::Native))?;
        let w = self.active_weight;
        let mut minted = 0;
        if w > 0 && supply > 0 {
            let max = reward_cap(gain, w, self.cutoff_weight);
            // Compare before multiplying, including near the native factor limit.
            let q = if delta >= (max * FACTOR).div_ceil(w as u128) {
                max as u64
            } else {
                narrow(delta * w as u128 / FACTOR)?
            };
            if q > 0 {
                require!(q < backing, Fault::Math);
                minted = narrow(q as u128 * supply as u128 / (backing - q) as u128)?;
            }
            // Preserve dust across ordinary polls. The first live observation
            // after expiry must finish the cutoff even with zero income, or
            // future income could still be capped against expired weights.
            if minted == 0 && !mandatory && self.cutoff_weight == 0 {
                return Ok(0);
            }
            let numerator = minted as u128 * UNIT + self.remainder as u128;
            self.index = self
                .index
                .checked_add(numerator / w as u128)
                .ok_or(error!(Fault::Math))?;
            self.remainder = (numerator % w as u128) as u64;
            self.funded = self
                .funded
                .checked_add(minted as u128)
                .ok_or(error!(Fault::Math))?;
        }
        self.recognized_refined = refined;
        self.factor = factor;
        self.cutoff_weight = 0;
        Ok(minted)
    }
}

impl MiningEpoch {
    pub fn rewards(&self, p: &Protocol, now: i64) -> Result<u64> {
        if !self.complete {
            return Ok(0);
        }
        let end = if self.rebate_finalized {
            self.end_index
        } else {
            require!(now < self.expires, Fault::Expired);
            p.index
        };
        accrued(self.weight, self.start_index, end)
    }

    pub fn due(&self, r: &MiningReceipt, total: u64, paid: u64) -> Result<u64> {
        require!(r.epoch_id == self.id, Fault::Phase);
        sub(portion(total, r.committed_sol, self.committed)?, paid)
    }
}

#[cfg(kani)]
mod proofs;
