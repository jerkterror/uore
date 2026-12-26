//! The client and processor use the same canonical account list.
use borsh::{BorshDeserialize, BorshSerialize};
use ore_api::{
    consts::{BOARD_ADDRESS, MINT_ADDRESS, TREASURY_ADDRESS},
    sdk,
    state::{automation_pda, miner_pda},
};
use solana_program::{
    instruction::{AccountMeta, Instruction},
    program_error::ProgramError,
    pubkey::Pubkey,
};
use solana_system_interface::program::ID as SYSTEM;
use spl_associated_token_account_client::{
    address::get_associated_token_address_with_program_id as ata, program::ID as ATA,
};
use spl_token::ID as TOKEN;

use crate::{
    accounting::Redemption,
    state::{LAMPORTS_PER_SQUARE, SQUARES},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, BorshSerialize, BorshDeserialize)]
pub enum Action {
    Initialize,
    Subscribe { lamports: u64 },
    Deploy { round: u64 },
    Settle,
    Collect,
    Sync,
    Redeem(Redemption),
    ClaimSol,
    InitializePool,
    FundRound { round: u64, lamports: u64 },
    MineRound { round: u64 },
    ExpireRound { round: u64 },
    RecordCheckpoint { round: u64 },
    FinalizeRound { round: u64 },
    ClaimRoundSol { round: u64 },
    CollectRound { round: u64 },
    CloseRound { round: u64 },
}

pub struct Addresses {
    pub program: Pubkey,
    pub vault: Pubkey,
    pub signer: Pubkey,
    pub bump: u8,
    pub mint: Pubkey,
    /// Signs only the continuous build's checked SPL issuance.
    pub issuer: Pubkey,
    pub issuer_bump: u8,
}

fn writable(key: Pubkey) -> AccountMeta {
    AccountMeta::new(key, false)
}
fn readonly(key: Pubkey) -> AccountMeta {
    AccountMeta::new_readonly(key, false)
}

impl Addresses {
    pub fn new(program: Pubkey) -> Self {
        let vault = Pubkey::find_program_address(&[b"vault"], &program).0;
        let (signer, bump) = Pubkey::find_program_address(&[b"signer", vault.as_ref()], &program);
        let mint = Pubkey::find_program_address(&[b"mint"], &program).0;
        let (issuer, issuer_bump) =
            Pubkey::find_program_address(&[b"issuer", mint.as_ref()], &program);
        Self {
            program,
            issuer,
            issuer_bump,
            vault,
            signer,
            bump,
            mint,
        }
    }

    pub fn receipt(&self, owner: Pubkey) -> Pubkey {
        Pubkey::find_program_address(&[b"receipt", owner.as_ref()], &self.program).0
    }

    pub fn batch(&self, round: u64) -> Pubkey {
        Pubkey::find_program_address(&[b"batch", &round.to_le_bytes()], &self.program).0
    }

    pub fn subscription(&self, round: u64, owner: Pubkey) -> Pubkey {
        Pubkey::find_program_address(
            &[b"subscription", &round.to_le_bytes(), owner.as_ref()],
            &self.program,
        )
        .0
    }

    pub fn shares(&self, owner: Pubkey) -> Pubkey {
        ata(&owner, &self.mint, &TOKEN)
    }

    pub fn ore(&self, owner: Pubkey) -> Pubkey {
        ata(&owner, &MINT_ADDRESS, &TOKEN)
    }

    pub(crate) fn deploy(&self, round: u64) -> Instruction {
        let mut ix = sdk::deploy(
            self.signer,
            self.signer,
            LAMPORTS_PER_SQUARE,
            round,
            SQUARES,
        );
        // Only already-started rounds are eligible. No entropy CPI is needed.
        ix.accounts.truncate(10);
        ix
    }

    pub fn instruction(
        &self,
        action: Action,
        wallet: Option<Pubkey>,
    ) -> Result<Instruction, ProgramError> {
        let wallet = || wallet.ok_or(ProgramError::NotEnoughAccountKeys);
        let mut accounts = vec![
            writable(self.vault),
            match action {
                Action::Sync | Action::Settle => readonly(self.signer),
                _ => writable(self.signer),
            },
            match action {
                Action::Initialize
                | Action::InitializePool
                | Action::Settle
                | Action::FinalizeRound { .. }
                | Action::Redeem(_) => writable(self.mint),
                _ => readonly(self.mint),
            },
        ];
        match action {
            Action::Initialize | Action::InitializePool => accounts.extend([
                AccountMeta::new(wallet()?, true),
                writable(self.shares(self.signer)),
                writable(self.ore(self.signer)),
                readonly(MINT_ADDRESS),
                readonly(BOARD_ADDRESS),
                readonly(TREASURY_ADDRESS),
                readonly(SYSTEM),
                readonly(TOKEN),
                readonly(ATA),
            ]),
            Action::Subscribe { .. } | Action::ClaimSol => accounts.extend([
                AccountMeta::new(wallet()?, true),
                writable(self.receipt(wallet()?)),
                readonly(SYSTEM),
            ]),
            Action::Deploy { round } => {
                // ORE requires the same PDA in both the signer and authority slots.
                accounts.extend(self.deploy(round).accounts.into_iter().skip(2));
            }
            Action::FundRound { round, .. } => accounts.extend([
                AccountMeta::new(wallet()?, true),
                writable(self.subscription(round, wallet()?)),
                writable(self.batch(round)),
                readonly(BOARD_ADDRESS),
                readonly(SYSTEM),
            ]),
            Action::MineRound { round } => {
                accounts.extend(self.deploy(round).accounts.into_iter().skip(2));
                accounts.push(writable(self.batch(round)));
            }
            Action::ExpireRound { round } => {
                accounts.extend([writable(self.batch(round)), readonly(BOARD_ADDRESS)])
            }
            Action::RecordCheckpoint { round } | Action::FinalizeRound { round } => {
                accounts.extend([
                    writable(self.batch(round)),
                    readonly(miner_pda(self.signer).0),
                    readonly(automation_pda(self.signer).0),
                    readonly(SYSTEM),
                ]);
                if matches!(action, Action::FinalizeRound { .. }) {
                    accounts.extend([
                        readonly(TREASURY_ADDRESS),
                        writable(self.shares(self.signer)),
                        readonly(TOKEN),
                        readonly(self.issuer),
                    ]);
                }
            }
            Action::ClaimRoundSol { round } | Action::CollectRound { round } => {
                accounts.extend([
                    AccountMeta::new(wallet()?, true),
                    writable(self.subscription(round, wallet()?)),
                    writable(self.batch(round)),
                ]);
                if matches!(action, Action::CollectRound { .. }) {
                    accounts.extend([
                        writable(self.shares(self.signer)),
                        writable(self.shares(wallet()?)),
                        readonly(TOKEN),
                    ]);
                }
            }
            Action::CloseRound { round } => accounts.extend([
                AccountMeta::new(wallet()?, true),
                writable(self.batch(round)),
            ]),
            Action::Settle => accounts.extend([
                readonly(automation_pda(self.signer).0),
                readonly(miner_pda(self.signer).0),
                readonly(TREASURY_ADDRESS),
                writable(self.shares(self.signer)),
                readonly(TOKEN),
            ]),
            Action::Collect => accounts.extend([
                AccountMeta::new(wallet()?, true),
                writable(self.receipt(wallet()?)),
                writable(self.shares(self.signer)),
                writable(self.shares(wallet()?)),
                readonly(TOKEN),
                readonly(SYSTEM),
            ]),
            Action::Sync => accounts.extend([
                readonly(miner_pda(self.signer).0),
                readonly(TREASURY_ADDRESS),
            ]),
            Action::Redeem(request) => {
                accounts.extend([
                    AccountMeta::new_readonly(wallet()?, true),
                    writable(self.shares(wallet()?)),
                    writable(self.ore(wallet()?)),
                ]);
                // ClaimORE already includes the SPL Token program used by both mints.
                let claim = sdk::claim_ore(self.signer, request.bps.into());
                accounts.extend(claim.accounts.into_iter().skip(1));
            }
        }
        Ok(Instruction {
            program_id: self.program,
            accounts,
            data: borsh::to_vec(&action)?,
        })
    }
}
