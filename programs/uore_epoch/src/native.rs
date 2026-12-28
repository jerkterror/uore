//! Interactions with ORE and SPL Token. Verify the native result before changing the ledger.
use super::*;

pub fn read<T: steel::AccountDeserialize + Copy>(info: &AccountInfo) -> Result<T> {
    require!(
        info.owner == &ore_api::ID && info.data_len() == 8 + size_of::<T>(),
        Fault::Native
    );
    Ok(*T::try_from_bytes(&info.try_borrow_data()?)?)
}

fn miner(info: &AccountInfo, auth: Pubkey) -> Result<Miner> {
    let m = read::<Miner>(info)?;
    require!(
        m.authority == auth && m.sol_returned == 0 && m.auto_return == 1,
        Fault::Native
    );
    Ok(m)
}

fn factor(t: &Treasury) -> Result<u128> {
    t.rewards_factor
        .to_i80f48()
        .to_bits()
        .try_into()
        .map_err(|_| error!(Fault::Native))
}

// Only admission and deployment consult this prospective restriction.
// These effective balances must agree with the last financial settlement.
pub(crate) fn check_capacity(
    p: &Protocol,
    account: &AccountInfo,
    treasury: &AccountInfo,
) -> Result<()> {
    let auth = Pubkey::find_program_address(&[b"miner_authority"], &ID).0;
    require_keys_eq!(account.key(), miner_pda(auth).0, Fault::Native);
    require_keys_eq!(treasury.key(), TREASURY_ADDRESS, Fault::Native);
    let t = read::<Treasury>(treasury)?;
    require!(factor(&t)? >= p.factor, Fault::Native);
    if account.data_is_empty() {
        require!(
            account.owner == &solana_system_interface::program::ID
                && p.last_settled == 0
                && p.deployed_round == 0
                && p.locked == 0
                && p.unrefined == 0
                && p.recognized_refined == 0,
            Fault::Native
        );
    } else {
        let m = miner(account, auth)?;
        verify_baseline(p, &m)?;
        let s = Snapshot::read(Clock::get()?.slot, &m, &t, 0)?;
        require!(
            s.refined >= p.recognized_refined && s.backing <= MAX_BACKING,
            Fault::Native
        );
    }
    require!(
        capacity_open(p.unrefined, t.total_unrefined, CAPACITY_BPS)?,
        Fault::Capacity
    );
    Ok(())
}

fn verify_baseline(p: &Protocol, m: &Miner) -> Result<()> {
    require!(
        m.round_id == p.deployed_round.max(p.last_settled)
            && m.checkpoint_id == p.last_settled
            && m.ore_unrefined == p.unrefined,
        Fault::Pending
    );
    Ok(())
}

fn signer_bump() -> [u8; 1] {
    [Pubkey::find_program_address(&[b"miner_authority"], &ID).1]
}

fn controlled(account: &TokenAccount, authority: &[u8]) -> bool {
    account.owner == Pubkey::find_program_address(&[authority], &ID).0
        && account.delegate.is_none()
        && account.close_authority.is_none()
}

#[derive(Accounts)]
pub struct Vault<'info> {
    /// CHECK: pinned before reading native state or signing a CPI.
    #[account(
        constraint = checked_version(&ore_data, ore_api::ID, ORE_SLOT).is_ok() @ Fault::Version
    )]
    pub ore_data: UncheckedAccount<'info>,
    #[account(mut, seeds = [b"protocol"], bump)]
    pub protocol: Box<Account<'info, Protocol>>,
    #[account(mut, seeds = [b"miner_authority"], bump, constraint = authority.data_is_empty())]
    pub authority: SystemAccount<'info>,
    /// CHECK: initialized by ORE on first deployment. All reads check owner and discriminator.
    #[account(mut, address = miner_pda(authority.key()).0)]
    pub miner: UncheckedAccount<'info>,
    /// CHECK: canonical native treasury.
    #[account(mut, address = TREASURY_ADDRESS)]
    pub treasury: UncheckedAccount<'info>,
    /// CHECK: deterministic issuance authority.
    #[account(seeds = [b"mint_authority"], bump)]
    pub issuer: UncheckedAccount<'info>,
    #[account(
        mut,
        seeds = [b"mint"],
        bump,
        mint::authority = issuer,
        mint::decimals = TOKEN_DECIMALS,
        constraint = mint.freeze_authority.is_none()
    )]
    pub mint: Box<Account<'info, Mint>>,
    #[account(
        mut,
        seeds = [b"rebates"],
        bump,
        token::mint = mint,
        constraint = controlled(&rebates, b"rebate_authority")
    )]
    pub rebates: Box<Account<'info, TokenAccount>>,
    pub token_program: Program<'info, Token>,
}

impl<'info> Vault<'info> {
    fn issue(&mut self, to: AccountInfo<'info>, n: u64) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        let expected = add(self.mint.supply, n)?;
        let bump = Pubkey::find_program_address(&[b"mint_authority"], &ID).1;
        token::mint_to(
            CpiContext::new_with_signer(
                self.token_program.to_account_info(),
                token::MintTo {
                    mint: self.mint.to_account_info(),
                    to,
                    authority: self.issuer.to_account_info(),
                },
                &[&[b"mint_authority", &[bump]]],
            ),
            n,
        )?;
        self.mint.reload()?;
        require!(self.mint.supply == expected, Fault::Native);
        Ok(())
    }

    fn fund(&mut self, t: &Treasury, s: Snapshot, mandatory: bool) -> Result<()> {
        require!(
            s.backing <= MAX_BACKING && s.supply >= self.protocol.locked,
            Fault::Price
        );
        let n = self.protocol.fund(
            Clock::get()?.unix_timestamp,
            factor(t)?,
            s.refined,
            s.backing,
            self.mint.supply,
            mandatory,
        )?;
        self.issue(self.rebates.to_account_info(), n)
    }

    pub fn sync(&mut self, mandatory: bool) -> Result<()> {
        let p = &self.protocol;
        p.ready(Clock::get()?.unix_timestamp)?;
        if self.miner.data_is_empty() {
            require!(
                p.last_settled == 0 && p.deployed_round == 0 && self.mint.supply == 0,
                Fault::Native
            );
            return Ok(());
        }
        let m = miner(&self.miner, self.authority.key())?;
        verify_baseline(p, &m)?;
        let t = read::<Treasury>(&self.treasury)?;
        let s = Snapshot::read(Clock::get()?.slot, &m, &t, self.mint.supply)?;
        require!(
            (s.supply > 0 && s.backing > 0) || (s.supply == 0 && s.backing == 0 && p.locked == 0),
            Fault::Price
        );
        self.fund(&t, s, mandatory)
    }
}

#[derive(Accounts)]
pub struct Deploy<'info> {
    /// CHECK: pinned entropy deployment required for new exposure.
    pub entropy_data: UncheckedAccount<'info>,
    pub vault: Vault<'info>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut, seeds = [b"epoch_sol", epoch.id.to_le_bytes().as_ref()],bump)]
    pub budget: SystemAccount<'info>,
    /// CHECK: no automation may direct deployments or refunds.
    #[account(
        mut,
        address = automation_pda(vault.authority.key()).0,
        constraint = automation.data_is_empty()
    )]
    pub automation: UncheckedAccount<'info>,
    /// CHECK: native PDA validated before signing.
    #[account(mut, address = BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    /// CHECK: validated by address and ORE.
    #[account(mut, address = CONFIG_ADDRESS)]
    pub config: UncheckedAccount<'info>,
    /// CHECK: address tied to the current native board below.
    #[account(mut)]
    pub round: UncheckedAccount<'info>,
    /// CHECK: fixed executable.
    #[account(address = ore_api::ID, executable)]
    pub ore_program: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

impl Deploy<'_> {
    pub fn deploy(&mut self) -> Result<()> {
        let c = Clock::get()?;
        let board = read::<Board>(&self.board)?;
        let id = board.round_id;
        let v = &mut self.vault;
        let e = &mut self.epoch;
        require!(
            board.end_slot != u64::MAX && (board.start_slot..board.end_slot).contains(&c.slot),
            Fault::Phase
        );
        require_keys_eq!(self.round.key(), round_pda(id).0);
        require!(
            v.protocol.deployed_round == 0
                && v.protocol.last_settled < id
                && (v.protocol.mining_epoch == 0 || v.protocol.mining_epoch == e.id),
            Fault::Pending
        );
        require!(v.protocol.number(id)? == e.id && !e.complete, Fault::Phase);
        check_mining(&self.entropy_data, &self.config)?;
        require!(e.id <= LAST_PILOT_EPOCH, Fault::PilotClosed);
        check_capacity(&v.protocol, &v.miner, &v.treasury)?;
        require!(
            e.id > v.protocol.recovery_through
                && !e.recovering
                && !v.protocol.stalled(e, c.unix_timestamp)?,
            Fault::Recovery
        );
        v.sync(false)?;
        let p = &mut v.protocol;
        let n = LENGTH - sub(id, p.genesis)? % LENGTH;
        let gross = plan(e.remaining, n)?.min(e.target);
        require!(
            gross / 25 >= MIN_DEPLOY_LAMPORTS && gross <= e.remaining,
            Fault::Budget
        );
        let auth = v.authority.key();
        let reserve = v.authority.lamports();
        let rent = Rent::get()?;
        let (returned, deployed, extra) = if v.miner.data_is_empty() {
            (
                0,
                0,
                add(rent.minimum_balance(8 + size_of::<Miner>()), CHECKPOINT_FEE)?,
            )
        } else {
            let m = miner(&v.miner, auth)?;
            (
                m.lifetime_returned_sol,
                m.lifetime_deployed,
                if m.checkpoint_fee == 0 {
                    CHECKPOINT_FEE
                } else {
                    0
                },
            )
        };
        pay_budget(
            &self.budget,
            &v.authority,
            &self.system_program,
            e.id,
            gross,
        )?;
        let mut ix = sdk::deploy(auth, auth, gross / 25, id, [true; 25]);
        ix.accounts.truncate(10);
        invoke_signed(
            &ix,
            &[
                v.authority.to_account_info(),
                self.automation.to_account_info(),
                self.board.to_account_info(),
                self.config.to_account_info(),
                v.miner.to_account_info(),
                self.round.to_account_info(),
                v.treasury.to_account_info(),
                self.system_program.to_account_info(),
                self.ore_program.to_account_info(),
            ],
            &[&[b"miner_authority", &signer_bump()]],
        )?;
        let m = miner(&v.miner, auth)?;
        require!(
            m.round_id == id
                && m.checkpoint_id == p.last_settled
                && m.sol == [gross / 25; 25]
                && m.lifetime_deployed == add(deployed, gross)?
                && m.ore_unrefined == p.unrefined
                && m.lifetime_returned_sol == returned,
            Fault::Native
        );
        // Keep the authority alive even if a checkpoint returns a tiny amount
        // of SOL. Rent and fees are always paid from outside the epoch.
        require!(
            sub(reserve, v.authority.lamports())? <= extra
                && v.authority.lamports() >= rent.minimum_balance(0),
            Fault::Budget
        );
        let round = read::<ore_api::state::Round>(&self.round)?;
        require!(round.id == id && round.closes_at > c.slot, Fault::Native);
        p.checkpoint_deadline = round.closes_at;
        p.progress_at = c.unix_timestamp;
        p.mining_epoch = e.id;
        p.deployed_round = id;
        p.gross = gross;
        p.returned_before = returned;
        p.authority_after_deploy = v.authority.lamports();
        e.remaining = sub(e.remaining, gross)?;
        e.deployed = e
            .deployed
            .checked_add(gross as u128)
            .ok_or(error!(Fault::Math))?;
        e.check_custody(self.budget.lamports(), rent.minimum_balance(0))?;
        msg!("deployed {} {}", id, gross);
        Ok(())
    }
}

#[derive(Accounts)]
pub struct Checkpoint<'info> {
    /// CHECK: pinned native version.
    pub ore_data: UncheckedAccount<'info>,
    #[account(mut)]
    pub caller: Signer<'info>,
    #[account(seeds = [b"protocol"], bump)]
    pub protocol: Account<'info, Protocol>,
    #[account(mut, seeds = [b"miner_authority"], bump)]
    pub authority: SystemAccount<'info>,
    /// CHECK: canonical miner.
    #[account(mut, address = miner_pda(authority.key()).0)]
    pub miner: UncheckedAccount<'info>,
    /// CHECK: automation disabled.
    #[account(
        mut,
        address = automation_pda(authority.key()).0,
        constraint = automation.data_is_empty()
    )]
    pub automation: UncheckedAccount<'info>,
    /// CHECK: canonical board.
    #[account(mut, address = BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    /// CHECK: may have closed natively.
    #[account(mut, address = round_pda(protocol.deployed_round).0)]
    pub round: UncheckedAccount<'info>,
    /// CHECK: canonical treasury.
    #[account(mut, address = TREASURY_ADDRESS)]
    pub treasury: UncheckedAccount<'info>,
    /// CHECK: fixed executable.
    #[account(address = ore_api::ID, executable)]
    pub ore_program: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

impl Checkpoint<'_> {
    pub fn checkpoint(&self) -> Result<()> {
        checked_version(&self.ore_data, ore_api::ID, ORE_SLOT)?;
        let id = self.protocol.deployed_round;
        let auth = self.authority.key();
        require!(
            id != 0 && read::<Board>(&self.board)?.round_id > id,
            Fault::Phase
        );
        if miner(&self.miner, auth)?.checkpoint_id != id {
            invoke(
                &sdk::checkpoint(self.caller.key(), auth, id),
                &self.to_account_infos(),
            )?;
        }
        let m = miner(&self.miner, auth)?;
        require!(m.round_id == id && m.checkpoint_id == id, Fault::Pending);
        Ok(())
    }
}

#[derive(Accounts)]
pub struct Settle<'info> {
    #[account(
        mut,
        seeds = [b"permanent"],
        bump,
        token::mint = vault.mint,
        constraint = permanent.amount >= vault.protocol.locked,
        constraint = permanent.delegate.is_none() && permanent.close_authority.is_none(),
        constraint = permanent.owner == reserve_owner(vault.mint.key()) || permanent.owner == Pubkey::find_program_address(&[b"permanent_authority"], &ID).0
    )]
    pub permanent: Account<'info, TokenAccount>,
    pub vault: Vault<'info>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut, seeds = [b"epoch_sol", epoch.id.to_le_bytes().as_ref()],bump)]
    pub budget: SystemAccount<'info>,
    #[account(
        mut,
        seeds = [b"principal"],
        bump,
        token::mint = vault.mint,
        constraint = controlled(&principal, b"principal_authority")
    )]
    pub principal: Account<'info, TokenAccount>,
    pub system_program: Program<'info, System>,
}

impl Settle<'_> {
    pub fn settle(&mut self) -> Result<()> {
        let v = &mut self.vault;
        let p = &v.protocol;
        let e = &mut self.epoch;
        let clock = Clock::get()?;
        let slot = clock.slot;
        let id = p.deployed_round;
        require!(
            id != 0 && p.mining_epoch == e.id && !e.complete,
            Fault::Phase
        );
        let m = miner(&v.miner, v.authority.key())?;
        require!(m.round_id == id && m.checkpoint_id == id, Fault::Pending);
        let t = read::<Treasury>(&v.treasury)?;
        let returned = sub(m.lifetime_returned_sol, p.returned_before)?;
        require!(
            returned <= p.gross
                && v.authority.lamports() >= add(p.authority_after_deploy, returned)?,
            Fault::Native
        );
        let old_u = p.unrefined;
        let won = sub(m.ore_unrefined, old_u)?;
        let cutoff_weight = p.cutoff_weight;
        let mut issued = 0;
        if won == 0 {
            // An expired checkpoint may advance only the round ID. Do not
            // rewind a more recent observation to a stale miner factor.
            let mut boundary = t;
            boundary.rewards_factor = m.rewards_factor;
            if factor(&boundary)? > p.factor {
                let s = Snapshot::read(slot, &m, &boundary, v.mint.supply)?;
                v.fund(&boundary, s, true)?;
            }
        } else {
            // Checkpoint realizes old refining income before adding the win.
            // Reconstruct that exact factor even when another caller checkpointed.
            let mut boundary = t;
            boundary.rewards_factor = m.rewards_factor;
            let mut before = boundary;
            before.total_unrefined = sub(t.total_unrefined, won)?;
            let mut old = m;
            old.ore_unrefined = old_u;
            let snapshot = Snapshot::read(slot, &old, &before, v.mint.supply)?;
            v.fund(&before, snapshot, true)?;
            // The first raw atom can be entirely consumed by the native
            // minimum fee. Only the same exclusive bootstrap participant can
            // continue from that recorded zero-net position.
            if v.mint.supply == 0 {
                require!(
                    snapshot.backing == 0 && v.protocol.locked == 0,
                    Fault::Price
                );
                issued = Snapshot::read(slot, &m, &boundary, 0)?.backing;
            } else {
                let award =
                    liquore_accounting::admission(slot, old_u, &m, &boundary, v.mint.supply)?;
                issued = award.issued;
                if issued > 0 {
                    e.weight = add(
                        e.weight,
                        weight(won, snapshot.refined, award.after.backing)?,
                    )?;
                }
            }
            let locked = v.protocol.split_principal(e, issued)?;
            v.issue(self.permanent.to_account_info(), locked)?;
            v.issue(self.principal.to_account_info(), sub(issued, locked)?)?;
            if issued == 0 {
                // One rounding event loses less than B/S ORE atoms. A fully
                // funded 1 liquORE reserve bounds that below 0.00003 ORE.
                e.dust_awards = add(e.dust_awards, won)?;
                msg!("sub-share award {}", won);
            }
        }
        let live = Snapshot::read(slot, &m, &t, v.mint.supply)?;
        // The checkpoint factor is historic. Its timestamp relative to an
        // expiry is unknown, so both segments of this observation use the
        // same pre-expiry cap denominator. Only the live factor closes it.
        v.protocol.cutoff_weight = cutoff_weight;
        v.fund(&t, live, true)?;
        if returned > 0 {
            invoke_signed(
                &system::transfer(v.authority.key, self.budget.to_account_info().key, returned),
                &[
                    v.authority.to_account_info(),
                    self.budget.to_account_info(),
                    self.system_program.to_account_info(),
                ],
                &[&[b"miner_authority", &signer_bump()]],
            )?;
        }
        e.returned = e
            .returned
            .checked_add(returned as u128)
            .ok_or(error!(Fault::Math))?;
        e.remaining = add(e.remaining, returned)?;
        e.check_custody(self.budget.lamports(), 0)?;
        let p = &mut v.protocol;
        if !e.recovering && (e.id <= p.recovery_through || p.stalled(e, clock.unix_timestamp)?) {
            // A late native result cannot revive a timed-out mining commitment.
            p.recover(e, clock.unix_timestamp)?;
        }
        if !e.recovering {
            p.progress_at = clock.unix_timestamp;
        }
        p.checkpoint_deadline = 0;
        p.authority_after_deploy = 0;
        p.unrefined = m.ore_unrefined;
        p.last_settled = id;
        p.deployed_round = 0;
        p.gross = 0;
        msg!("settled {} {} {} {}", id, returned, won, issued);
        Ok(())
    }
}

#[derive(Accounts)]
pub struct Finalize<'info> {
    pub vault: Vault<'info>,
    /// CHECK: canonical board determines end or verifiable stall.
    #[account(address = BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut, seeds = [b"epoch", prior.id.to_le_bytes().as_ref()],bump)]
    pub prior: Option<Account<'info, MiningEpoch>>,
}

impl Finalize<'_> {
    pub fn finalize(&mut self) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let id = read::<Board>(&self.board)?.round_id;
        let p = &mut self.vault.protocol;
        let e = &mut self.epoch;
        require!(
            !e.complete && (e.recovering || p.number(id)? > e.id),
            Fault::Phase
        );
        // An optional writable tail must never alias the epoch being finalized,
        // including on the zero-weight and fully missed fast paths.
        if let Some(prior) = self.prior.as_ref() {
            require!(
                prior.id != e.id && prior.id == p.tail && e.weight > 0,
                Fault::Queue
            );
        }
        // Atomic with completion below. Never advance the active mining
        // timer on a skipped epoch, including after a prolonged closure.
        if e.committed > 0 && !e.recovering && e.id > p.recovery_through {
            p.last_completed_epoch = p.last_completed_epoch.max(e.id);
        }
        if e.deployed == 0 {
            // A fully missed epoch owes only principal SOL. No miner read is required.
            e.complete = true;
            e.rebate_finalized = true;
            return Ok(());
        }
        require!(
            p.deployed_round == 0 && p.mining_epoch == e.id,
            Fault::Pending
        );
        self.vault.sync(true)?;
        let p = &mut self.vault.protocol;
        p.activate(e, self.prior.as_deref_mut(), now)?;
        p.mining_epoch = 0;
        Ok(())
    }
}

#[derive(Accounts)]
pub struct Expire<'info> {
    #[account(mut, seeds = [b"protocol"], bump)]
    pub protocol: Account<'info, Protocol>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
}

#[derive(Accounts)]
pub struct Redeem<'info> {
    pub vault: Vault<'info>,
    pub holder: Signer<'info>,
    #[account(mut, token::authority = holder, token::mint = vault.mint)]
    pub shares: Account<'info, TokenAccount>,
    #[account(mut, token::authority = holder, token::mint = ore_mint)]
    pub destination: Account<'info, TokenAccount>,
    /// CHECK: canonical board passed to ORE.
    #[account(mut, address = BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    #[account(mut, address = MINT_ADDRESS)]
    pub ore_mint: Account<'info, Mint>,
    #[account(
        mut,
        associated_token::authority = vault.authority,
        associated_token::mint = ore_mint
    )]
    pub temporary: Account<'info, TokenAccount>,
    #[account(mut, associated_token::authority = vault.treasury, associated_token::mint = ore_mint)]
    pub treasury_tokens: Account<'info, TokenAccount>,
    /// CHECK: fixed executable.
    #[account(address = ore_api::ID, executable)]
    pub ore_program: UncheckedAccount<'info>,
    pub associated_token_program: Program<'info, AssociatedToken>,
    pub system_program: Program<'info, System>,
}

impl Redeem<'_> {
    pub fn redeem(&mut self, request: Redemption) -> Result<()> {
        self.vault.sync(true)?;
        let v = &self.vault;
        let m = miner(&v.miner, v.authority.key())?;
        let t = read::<Treasury>(&v.treasury)?;
        let s = Snapshot::read(Clock::get()?.slot, &m, &t, v.mint.supply)?;
        let q = s.check_burn(request, self.shares.amount)?;
        require!(
            sub(s.supply, q.shares_in)? >= v.protocol.locked,
            Fault::Price
        );
        let before = self.temporary.amount;
        invoke_signed(
            &sdk::claim_ore(v.authority.key(), request.bps as u64),
            &self.to_account_infos(),
            &[&[b"miner_authority", &signer_bump()]],
        )?;
        self.temporary.reload()?;
        let amount = sub(self.temporary.amount, before)?;
        require!(
            amount == q.ore_out && amount >= request.min_ore_out,
            Fault::Price
        );
        token::burn(
            CpiContext::new(
                v.token_program.to_account_info(),
                token::Burn {
                    mint: v.mint.to_account_info(),
                    from: self.shares.to_account_info(),
                    authority: self.holder.to_account_info(),
                },
            ),
            q.shares_in,
        )?;
        send(
            &self.temporary,
            &self.destination,
            &v.authority,
            b"miner_authority",
            &v.token_program,
            amount,
        )?;
        let post = miner(&v.miner, v.authority.key())?;
        let treasury_after = read::<Treasury>(&v.treasury)?;
        require!(
            post.ore_unrefined == sub(s.unrefined, q.unrefined)?
                && post.ore_refined == sub(s.refined, q.refined)?
                && post.rewards_factor == t.rewards_factor
                && treasury_after.total_unrefined == sub(t.total_unrefined, q.unrefined)?
                && treasury_after.total_refined == add(sub(t.total_refined, q.refined)?, q.fee)?,
            Fault::Native
        );
        // Preserve the *pre-fee* factor. Only the remaining U earns the fee,
        // recognized at the next synchronization, never on collection.
        let p = &mut self.vault.protocol;
        p.unrefined = post.ore_unrefined;
        p.recognized_refined = post.ore_refined;
        Ok(())
    }
}

/// Optional evidence that a native epoch has arrived sooner than the local
/// fallback clock. Can only move a deadline earlier and never counts as progress.
#[derive(Accounts)]
pub struct MarkDue<'info> {
    #[account(seeds = [b"protocol"], bump)]
    pub protocol: Account<'info, Protocol>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    /// CHECK: canonical board checked by read.
    #[account(address = BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    /// CHECK: canonical ProgramData checked before interpreting a native ID.
    pub ore_data: UncheckedAccount<'info>,
}
