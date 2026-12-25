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
fn signer_bump() -> [u8; 1] {
    [Pubkey::find_program_address(&[b"miner_authority"], &ID).1]
}

#[derive(Accounts)]
pub struct Vault<'info> {
    #[account(mut,seeds=[b"protocol"],bump)]
    pub protocol: Box<Account<'info, Protocol>>,
    #[account(mut,seeds=[b"miner_authority"],bump,constraint=authority.data_is_empty())]
    pub authority: SystemAccount<'info>,
    /// CHECK: initialized by ORE on first deployment. All reads check owner and discriminator.
    #[account(mut,address=miner_pda(authority.key()).0)]
    pub miner: UncheckedAccount<'info>,
    /// CHECK: canonical native treasury.
    #[account(mut,address=TREASURY_ADDRESS)]
    pub treasury: UncheckedAccount<'info>,
    /// CHECK: deterministic issuance authority.
    #[account(seeds=[b"mint_authority"],bump)]
    pub issuer: UncheckedAccount<'info>,
    #[account(mut,seeds=[b"mint"],bump,mint::authority=issuer,mint::decimals=TOKEN_DECIMALS,constraint=mint.freeze_authority.is_none())]
    pub mint: Box<Account<'info, Mint>>,
    #[account(mut,seeds=[b"rebates"],bump,token::mint=mint)]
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
        require!(
            m.round_id == p.deployed_round.max(p.last_settled)
                && m.checkpoint_id == p.last_settled
                && m.ore_unrefined == p.unrefined,
            Fault::Pending
        );
        let t = read::<Treasury>(&self.treasury)?;
        let s = Snapshot::read(Clock::get()?.slot, &m, &t, self.mint.supply)?;
        require!(
            (s.supply > 0 && s.backing > 0)
                || (s.supply == 0 && s.unrefined == 0 && s.refined == 0),
            Fault::Price
        );
        self.fund(&t, s, mandatory)
    }
}
#[derive(Accounts)]
pub struct Observe<'info> {
    #[account(mut,seeds=[b"protocol"],bump)]
    pub protocol: Account<'info, Protocol>,
    /// CHECK: canonical native board.
    #[account(address=BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
}
#[derive(Accounts)]
pub struct Deploy<'info> {
    pub vault: Vault<'info>,
    #[account(mut,seeds=[b"epoch",epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut,seeds=[b"epoch_sol",epoch.id.to_le_bytes().as_ref()],bump)]
    pub budget: SystemAccount<'info>,
    /// CHECK: no automation may direct deployments or refunds.
    #[account(mut,address=automation_pda(vault.authority.key()).0,constraint=automation.data_is_empty())]
    pub automation: UncheckedAccount<'info>,
    /// CHECK: native PDA validated before signing.
    #[account(mut,address=BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    /// CHECK: validated by address and ORE.
    #[account(mut,address=CONFIG_ADDRESS)]
    pub config: UncheckedAccount<'info>,
    /// CHECK: address tied to the current native board below.
    #[account(mut)]
    pub round: UncheckedAccount<'info>,
    /// CHECK: fixed executable.
    #[account(address=ore_api::ID,executable)]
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
        require!(!v.protocol.below_share_award, Fault::Price);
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
        let (returned, extra) = if v.miner.data_is_empty() {
            (
                0,
                add(
                    Rent::get()?.minimum_balance(8 + size_of::<Miner>()),
                    CHECKPOINT_FEE,
                )?,
            )
        } else {
            let m = miner(&v.miner, auth)?;
            (
                m.lifetime_returned_sol,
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
                && m.ore_unrefined == p.unrefined
                && m.lifetime_returned_sol == returned,
            Fault::Native
        );
        require!(
            sub(reserve, v.authority.lamports())? <= extra,
            Fault::Budget
        );
        p.mining_epoch = e.id;
        p.deployed_round = id;
        p.gross = gross;
        p.returned_before = returned;
        e.remaining = sub(e.remaining, gross)?;
        e.deployed = e
            .deployed
            .checked_add(gross as u128)
            .ok_or(error!(Fault::Math))?;
        msg!("deployed {} {}", id, gross);
        Ok(())
    }
}
#[derive(Accounts)]
pub struct Checkpoint<'info> {
    #[account(mut)]
    pub caller: Signer<'info>,
    #[account(seeds=[b"protocol"],bump)]
    pub protocol: Account<'info, Protocol>,
    #[account(mut,seeds=[b"miner_authority"],bump)]
    pub authority: SystemAccount<'info>,
    /// CHECK: canonical miner.
    #[account(mut,address=miner_pda(authority.key()).0)]
    pub miner: UncheckedAccount<'info>,
    /// CHECK: automation disabled.
    #[account(mut,address=automation_pda(authority.key()).0,constraint=automation.data_is_empty())]
    pub automation: UncheckedAccount<'info>,
    /// CHECK: canonical board.
    #[account(mut,address=BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    /// CHECK: may have closed natively.
    #[account(mut,address=round_pda(protocol.deployed_round).0)]
    pub round: UncheckedAccount<'info>,
    /// CHECK: canonical treasury.
    #[account(mut,address=TREASURY_ADDRESS)]
    pub treasury: UncheckedAccount<'info>,
    /// CHECK: fixed executable.
    #[account(address=ore_api::ID,executable)]
    pub ore_program: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}
impl Checkpoint<'_> {
    pub fn checkpoint(&self) -> Result<()> {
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
    pub vault: Vault<'info>,
    #[account(mut,seeds=[b"epoch",epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut,seeds=[b"epoch_sol",epoch.id.to_le_bytes().as_ref()],bump)]
    pub budget: SystemAccount<'info>,
    #[account(mut,seeds=[b"principal"],bump,token::mint=vault.mint)]
    pub principal: Account<'info, TokenAccount>,
    pub system_program: Program<'info, System>,
}
impl Settle<'_> {
    pub fn settle(&mut self) -> Result<()> {
        let v = &mut self.vault;
        let p = &v.protocol;
        let e = &mut self.epoch;
        let slot = Clock::get()?.slot;
        let id = p.deployed_round;
        require!(
            id != 0 && p.mining_epoch == e.id && !e.complete,
            Fault::Phase
        );
        let m = miner(&v.miner, v.authority.key())?;
        require!(m.round_id == id && m.checkpoint_id == id, Fault::Pending);
        let t = read::<Treasury>(&v.treasury)?;
        let returned = sub(m.lifetime_returned_sol, p.returned_before)?;
        require!(returned <= p.gross, Fault::Native);
        let old_u = p.unrefined;
        let won = sub(m.ore_unrefined, old_u)?;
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
            let award = uore::continuous::admission(slot, old_u, &m, &boundary, v.mint.supply)?;
            issued = award.issued;
            if issued > 0 && v.mint.supply > 0 {
                e.weight = add(
                    e.weight,
                    weight(won, snapshot.refined, award.after.backing)?,
                )?;
            }
            v.issue(self.principal.to_account_info(), issued)?;
            e.principal = add(e.principal, issued)?;
            if issued == 0 {
                // A positive award can round to zero at an extreme NAV.
                // Settle SOL and leave exits open, but stop risking new capital.
                v.protocol.below_share_award = true;
                msg!("award below one share {}", won);
            }
        }
        let live = Snapshot::read(slot, &m, &t, v.mint.supply)?;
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
        let p = &mut v.protocol;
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
    #[account(address=BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    #[account(mut,seeds=[b"epoch",epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut,seeds=[b"epoch",prior.id.to_le_bytes().as_ref()],bump)]
    pub prior: Option<Account<'info, MiningEpoch>>,
}
impl Finalize<'_> {
    pub fn finalize(&mut self) -> Result<()> {
        let now = Clock::get()?.unix_timestamp;
        let id = read::<Board>(&self.board)?.round_id;
        let p = &self.vault.protocol;
        let e = &mut self.epoch;
        let halted = id == p.observed_round
            && now.checked_sub(p.observed_at).ok_or(error!(Fault::Math))? >= HALT;
        require!(
            !e.complete && (p.number(id)? > e.id || halted),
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
    #[account(mut,seeds=[b"protocol"],bump)]
    pub protocol: Account<'info, Protocol>,
    #[account(mut,seeds=[b"epoch",epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
}

#[derive(Accounts)]
pub struct Redeem<'info> {
    pub vault: Vault<'info>,
    pub holder: Signer<'info>,
    #[account(mut,token::authority=holder,token::mint=vault.mint)]
    pub shares: Account<'info, TokenAccount>,
    #[account(mut,token::authority=holder,token::mint=ore_mint)]
    pub destination: Account<'info, TokenAccount>,
    /// CHECK: canonical board passed to ORE.
    #[account(mut,address=BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    #[account(mut,address=MINT_ADDRESS)]
    pub ore_mint: Account<'info, Mint>,
    #[account(mut,associated_token::authority=vault.authority,associated_token::mint=ore_mint)]
    pub temporary: Account<'info, TokenAccount>,
    #[account(mut,associated_token::authority=vault.treasury,associated_token::mint=ore_mint)]
    pub treasury_tokens: Account<'info, TokenAccount>,
    /// CHECK: fixed executable.
    #[account(address=ore_api::ID,executable)]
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
        require!(
            post.ore_unrefined == sub(s.unrefined, q.unrefined)?
                && post.ore_refined == sub(s.refined, q.refined)?
                && post.rewards_factor == t.rewards_factor,
            Fault::Native
        );
        // Preserve the *pre-fee* factor. Only the remaining U earns the fee,
        // recognized at the next synchronization, never on collection.
        let p = &mut self.vault.protocol;
        p.unrefined = post.ore_unrefined;
        p.recognized_refined = post.ore_refined;
        if q.shares_in == s.supply && post.ore_unrefined == 0 && post.ore_refined == 0 {
            p.below_share_award = false;
        }
        Ok(())
    }
}
