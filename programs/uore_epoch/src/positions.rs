//! Epoch and receipt custody, distribution, SOL refunds and account closure.
use super::*;

impl MiningEpoch {
    /// Reconcile the participant ledger against cumulative native flows.
    /// Remaining includes refunds already delivered. Excess SOL in the PDA
    /// (including donations) never increases a participant's entitlement.
    pub fn check_custody(&self, lamports: u64, rent_floor: u64) -> Result<()> {
        let net = self
            .deployed
            .checked_sub(self.returned)
            .ok_or(error!(Fault::Budget))?;
        let unpaid = sub(self.remaining, self.refunded)?;
        require!(
            net == u128::from(sub(self.committed, self.remaining)?)
                && lamports >= add(rent_floor, unpaid)?,
            Fault::Budget
        );
        Ok(())
    }
}

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    /// CHECK: canonical board, owner and layout checked in read.
    #[account(address = BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    #[account(init, payer = payer, seeds = [b"protocol"], bump, space = 8 + Protocol::INIT_SPACE)]
    pub protocol: Box<Account<'info, Protocol>>,
    /// CHECK: PDA signs only the two issuance paths.
    #[account(seeds = [b"mint_authority"], bump)]
    pub issuer: UncheckedAccount<'info>,
    /// CHECK: created under the original SPL program and initialized atomically below.
    #[account(
        init,
        payer = payer,
        seeds = [b"mint"],
        bump,
        owner = token_program.key(),
        space = Mint::LEN
    )]
    pub mint: UncheckedAccount<'info>,
    /// CHECK: deterministic SPL account authority.
    #[account(seeds = [b"principal_authority"], bump)]
    pub principal_authority: UncheckedAccount<'info>,
    /// CHECK: deterministic SPL account authority.
    #[account(seeds = [b"rebate_authority"], bump)]
    pub rebate_authority: UncheckedAccount<'info>,
    /// CHECK: created under the original SPL program and initialized atomically below.
    #[account(
        init,
        payer = payer,
        seeds = [b"principal"],
        bump,
        owner = token_program.key(),
        space = TokenAccount::LEN
    )]
    pub principal: UncheckedAccount<'info>,
    /// CHECK: created under the original SPL program and initialized atomically below.
    #[account(
        init,
        payer = payer,
        seeds = [b"rebates"],
        bump,
        owner = token_program.key(),
        space = TokenAccount::LEN
    )]
    pub rebates: UncheckedAccount<'info>,
    /// CHECK: fixed, external SPL authority domain.
    #[account(address = reserve_owner(mint.key()))]
    pub permanent_authority: UncheckedAccount<'info>,
    /// CHECK: initialized exactly once as a classic SPL account.
    #[account(
        init,
        payer = payer,
        seeds = [b"permanent"],
        bump,
        owner = token_program.key(),
        space = TokenAccount::LEN
    )]
    pub permanent: UncheckedAccount<'info>,
    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
    /// CHECK: canonical program deployment checked in setup.
    pub ore_data: UncheckedAccount<'info>,
    /// CHECK: canonical program deployment checked in setup.
    pub entropy_data: UncheckedAccount<'info>,
    /// CHECK: canonical native mining configuration.
    pub config: UncheckedAccount<'info>,
    /// CHECK: canonical treasury, checked during initial capacity observation.
    pub treasury: UncheckedAccount<'info>,
    #[account(seeds = [b"miner_authority"], bump)]
    pub authority: SystemAccount<'info>,
    #[account(address = miner_pda(authority.key()).0)]
    pub miner: SystemAccount<'info>,
    #[account(address = automation_pda(authority.key()).0)]
    pub automation: SystemAccount<'info>,
    /// CHECK: required and verified under authenticated-init.
    pub wrapper_data: Option<UncheckedAccount<'info>>,
    /// CHECK: fixed self-managed multisig under authenticated-init.
    pub council: Option<UncheckedAccount<'info>>,
}

impl Initialize<'_> {
    pub fn create_tokens(&self) -> Result<()> {
        let mint = self.mint.to_account_info();
        let program = self.token_program.to_account_info();
        token::initialize_mint2(
            CpiContext::new(
                program.clone(),
                token::InitializeMint2 { mint: mint.clone() },
            ),
            TOKEN_DECIMALS,
            self.issuer.key,
            None,
        )?;
        for (vault, signer) in [
            (&self.principal, &self.principal_authority),
            (&self.rebates, &self.rebate_authority),
            (&self.permanent, &self.permanent_authority),
        ] {
            token::initialize_account3(CpiContext::new(
                program.clone(),
                token::InitializeAccount3 {
                    mint: mint.clone(),
                    account: vault.to_account_info(),
                    authority: signer.to_account_info(),
                },
            ))?;
        }
        Ok(())
    }
}

#[derive(Accounts)]
#[instruction(id: u64)]
pub struct CreateEpoch<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(seeds = [b"protocol"], bump)]
    pub protocol: Account<'info, Protocol>,
    /// CHECK: canonical board, verified before enrollment.
    #[account(address = BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    #[account(init, payer = payer, seeds = [b"epoch", id.to_le_bytes().as_ref()],bump,space=8+MiningEpoch::INIT_SPACE)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut, seeds = [b"epoch_sol", id.to_le_bytes().as_ref()],bump)]
    pub budget: SystemAccount<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Commit<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(mut, seeds = [b"protocol"], bump)]
    pub protocol: Account<'info, Protocol>,
    /// CHECK: checked against canonical upgradeable loader account before funding.
    pub ore_data: UncheckedAccount<'info>,
    /// CHECK: version and owner checked before funding.
    pub entropy_data: UncheckedAccount<'info>,
    /// CHECK: exact canonical configuration checked before funding.
    pub config: UncheckedAccount<'info>,
    /// CHECK: canonical PDA, owner, data and miner authority checked before funding.
    pub miner: UncheckedAccount<'info>,
    /// CHECK: canonical native treasury validated before funding.
    pub treasury: UncheckedAccount<'info>,
    /// CHECK: board ID determines enrollment.
    #[account(address = BOARD_ADDRESS)]
    pub board: UncheckedAccount<'info>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut, seeds = [b"epoch_sol", epoch.id.to_le_bytes().as_ref()],bump)]
    pub budget: SystemAccount<'info>,
    #[account(
        init,
        payer = authority,
        space = 8 + MiningReceipt::INIT_SPACE,
        seeds = [b"receipt", epoch.id.to_le_bytes().as_ref(), authority.key().as_ref(
    )],bump)]
    pub receipt: Account<'info, MiningReceipt>,
    pub system_program: Program<'info, System>,
}

impl Commit<'_> {
    pub fn commit(&mut self, amount: u64) -> Result<()> {
        require!(amount >= MIN_COMMITMENT, Fault::Budget);
        let e = &mut self.epoch;
        checked_version(&self.ore_data, ore_api::ID, ORE_SLOT)?;
        check_mining(&self.entropy_data, &self.config)?;
        check_capacity(&self.protocol, &self.miner, &self.treasury)?;
        self.protocol.record_commitment(
            e,
            read::<Board>(&self.board)?.round_id,
            Clock::get()?.unix_timestamp,
            self.authority.key(),
        )?;
        invoke(
            &system::transfer(
                self.authority.key,
                self.budget.to_account_info().key,
                amount,
            ),
            &[
                self.authority.to_account_info(),
                self.budget.to_account_info(),
                self.system_program.to_account_info(),
            ],
        )?;
        e.committed = add(e.committed, amount)?;
        e.remaining = add(e.remaining, amount)?;
        e.target = plan(e.committed, LENGTH)?;
        e.outstanding = add(e.outstanding, 1)?;
        self.receipt.authority = self.authority.key();
        self.receipt.committed_sol = amount;
        self.receipt.epoch_id = e.id;
        e.check_custody(self.budget.lamports(), Rent::get()?.minimum_balance(0))
    }
}

#[derive(Accounts)]
pub struct Collect<'info> {
    pub authority: Signer<'info>,
    #[account(seeds = [b"protocol"], bump)]
    pub protocol: Account<'info, Protocol>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(
        mut,
        has_one = authority,
        seeds = [b"receipt", epoch.id.to_le_bytes().as_ref(), authority.key().as_ref(
    )],bump)]
    pub receipt: Account<'info, MiningReceipt>,
    #[account(seeds = [b"mint"], bump)]
    pub mint: Account<'info, Mint>,
    #[account(mut, token::authority = authority, token::mint = mint)]
    pub destination: Account<'info, TokenAccount>,
    /// CHECK: distinct PDA authority for each distribution account.
    #[account(seeds = [b"principal_authority"], bump)]
    pub principal_authority: UncheckedAccount<'info>,
    /// CHECK: derived SPL authority.
    #[account(seeds = [b"rebate_authority"], bump)]
    pub rebate_authority: UncheckedAccount<'info>,
    #[account(
        mut,
        seeds = [b"principal"],
        bump,
        token::mint = mint,
        token::authority = principal_authority
    )]
    pub principal: Account<'info, TokenAccount>,
    #[account(
        mut,
        seeds = [b"rebates"],
        bump,
        token::mint = mint,
        token::authority = rebate_authority
    )]
    pub rebates: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
}

#[event]
pub struct Collection {
    pub authority: Pubkey,
    pub epoch_id: u64,
    pub principal: u64,
    pub rewards: u64,
}

impl Collect<'_> {
    pub fn collect(&mut self, principal: bool, rewards: bool) -> Result<()> {
        require!(principal || rewards, Fault::Phase);
        let e = &mut self.epoch;
        let r = &mut self.receipt;
        let before = (r.collected_principal_shares, r.collected_rebate_shares);
        if principal {
            let due = e.due(r, e.principal, r.collected_principal_shares)?;
            send(
                &self.principal,
                &self.destination,
                &self.principal_authority,
                b"principal_authority",
                &self.token_program,
                due,
            )?;
            r.collected_principal_shares = add(r.collected_principal_shares, due)?;
            e.collected_principal = add(e.collected_principal, due)?;
            require!(e.collected_principal <= e.principal, Fault::Math);
        }
        if rewards {
            let funded = e.rewards(&self.protocol, Clock::get()?.unix_timestamp)?;
            let due = e.due(r, funded, r.collected_rebate_shares)?;
            send(
                &self.rebates,
                &self.destination,
                &self.rebate_authority,
                b"rebate_authority",
                &self.token_program,
                due,
            )?;
            r.collected_rebate_shares = add(r.collected_rebate_shares, due)?;
            e.collected_rebate_shares = add(e.collected_rebate_shares, due)?;
            require!(e.collected_rebate_shares <= funded, Fault::Math);
        }
        if before != (r.collected_principal_shares, r.collected_rebate_shares) {
            emit!(Collection {
                authority: r.authority,
                epoch_id: e.id,
                principal: sub(r.collected_principal_shares, before.0)?,
                rewards: sub(r.collected_rebate_shares, before.1)?
            });
        }
        Ok(())
    }
}

pub fn send<'a>(
    from: &Account<'a, TokenAccount>,
    to: &Account<'a, TokenAccount>,
    authority: &AccountInfo<'a>,
    seed: &[u8],
    token_program: &Program<'a, Token>,
    amount: u64,
) -> Result<()> {
    if amount == 0 {
        return Ok(());
    }
    let (key, bump) = Pubkey::find_program_address(&[seed], &ID);
    require_keys_eq!(key, *authority.key);
    token::transfer(
        CpiContext::new_with_signer(
            token_program.to_account_info(),
            token::Transfer {
                from: from.to_account_info(),
                to: to.to_account_info(),
                authority: authority.clone(),
            },
            &[&[seed, &[bump]]],
        ),
        amount,
    )
}

#[derive(Accounts)]
pub struct Refund<'info> {
    /// CHECK: the canonical receipt fixes this destination. Any payer can deliver SOL.
    #[account(mut)]
    pub authority: UncheckedAccount<'info>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut, seeds = [b"epoch_sol", epoch.id.to_le_bytes().as_ref()],bump)]
    pub budget: SystemAccount<'info>,
    #[account(
        mut,
        has_one = authority,
        seeds = [b"receipt", epoch.id.to_le_bytes().as_ref(), authority.key().as_ref(
    )],bump)]
    pub receipt: Account<'info, MiningReceipt>,
    pub system_program: Program<'info, System>,
}

impl Refund<'_> {
    pub fn refund(&mut self) -> Result<()> {
        let e = &mut self.epoch;
        let r = &mut self.receipt;
        require!(e.complete || e.recovering, Fault::Phase);
        let due = e.due(r, e.remaining, r.refunded_sol)?;
        require!(due > 0, Fault::Outstanding);
        e.refunded = add(e.refunded, due)?;
        require!(e.refunded <= e.remaining, Fault::Math);
        pay_budget(
            &self.budget,
            &self.authority,
            &self.system_program,
            e.id,
            due,
        )?;
        r.refunded_sol = add(r.refunded_sol, due)?;
        // Emergency refunds must not require any new operating reserve.
        e.check_custody(self.budget.lamports(), 0)
    }
}

#[derive(Accounts)]
pub struct CloseReceipt<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(
        mut,
        close = authority,
        has_one = authority,
        seeds = [b"receipt", epoch.id.to_le_bytes().as_ref(), authority.key().as_ref(
    )],bump)]
    pub receipt: Account<'info, MiningReceipt>,
}

impl CloseReceipt<'_> {
    pub fn finish(&mut self) -> Result<()> {
        let e = &mut self.epoch;
        let r = &self.receipt;
        require!(
            e.complete
                && e.rebate_finalized
                && e.due(r, e.remaining, r.refunded_sol)? == 0
                && e.due(r, e.principal, r.collected_principal_shares)? == 0
                && e.due(
                    r,
                    accrued(e.weight, e.start_index, e.end_index)?,
                    r.collected_rebate_shares
                )? == 0,
            Fault::Outstanding
        );
        e.outstanding = sub(e.outstanding, 1)?;
        Ok(())
    }
}

#[derive(Accounts)]
pub struct CloseEpoch<'info> {
    #[account(mut)]
    pub payer: SystemAccount<'info>,
    #[account(
        mut,
        has_one = payer,
        close = payer,
        seeds = [b"epoch", epoch.id.to_le_bytes().as_ref(
    )],bump)]
    pub epoch: Account<'info, MiningEpoch>,
    #[account(mut, seeds = [b"epoch_sol", epoch.id.to_le_bytes().as_ref()],bump)]
    pub budget: SystemAccount<'info>,
    pub system_program: Program<'info, System>,
}

pub fn pay_budget<'a>(
    budget: &AccountInfo<'a>,
    to: &AccountInfo<'a>,
    system_program: &Program<'a, System>,
    id: u64,
    amount: u64,
) -> Result<()> {
    if amount == 0 {
        return Ok(());
    }
    let bytes = id.to_le_bytes();
    let (key, bump) = Pubkey::find_program_address(&[b"epoch_sol", &bytes], &ID);
    require_keys_eq!(key, *budget.key);
    invoke_signed(
        &system::transfer(budget.key, to.key, amount),
        &[budget.clone(), to.clone(), system_program.to_account_info()],
        &[&[b"epoch_sol", &bytes, &[bump]]],
    )?;
    Ok(())
}

#[derive(Accounts)]
pub struct Recover<'info> {
    #[account(mut, seeds = [b"protocol"], bump)]
    pub protocol: Account<'info, Protocol>,
    #[account(mut, seeds = [b"epoch", epoch.id.to_le_bytes().as_ref()],bump)]
    pub epoch: Account<'info, MiningEpoch>,
}
