//! Atomic first-use transaction for a reviewed, already deployed program.
//! No upgrade, deployment key, authority transfer or participant deposit here.
use crate::{bank::Bank, calls};
use anchor_lang::Space;
use anchor_spl::token::{Mint, TokenAccount, ID as TOKEN};
use anyhow::{ensure, Context, Result};
use ore_api::consts::MINT_ADDRESS;
use solana_sdk::{instruction::Instruction, pubkey::Pubkey, sysvar};
use solana_system_interface::instruction::transfer;
use spl_associated_token_account_client::{
    address::get_associated_token_address as ata,
    instruction::create_associated_token_account_idempotent as create_ata,
};
use uore_epoch::{
    check_loader, council_members, first_reserve, program_data, upgrade_vault, BOOTSTRAP, COUNCIL,
    ID, LOADER, SQUADS_V4,
};

pub struct Setup {
    pub members: [Pubkey; 7],
    pub account_funding_upper: u64,
    pub reserve: u64,
    pub top_up: u64,
    pub ata: Pubkey,
    pub calls: Vec<Instruction>,
}

pub fn keys() -> [Pubkey; 7] {
    [
        COUNCIL,
        program_data(ID),
        SQUADS_V4,
        program_data(SQUADS_V4),
        calls::vault().authority,
        sysvar::rent::id(),
        sysvar::clock::id(),
    ]
}

pub fn reviewed_members(bank: &Bank, mut expected: [Pubkey; 7]) -> Result<()> {
    let mut actual = verify_council(bank)?;
    expected.sort();
    actual.sort();
    ensure!(expected == actual, "council roster changed");
    Ok(())
}

fn verify_council(bank: &Bank) -> Result<[Pubkey; 7]> {
    let council = bank.get(COUNCIL)?;
    let data = bank.get(program_data(ID))?;
    ensure!(
        council.owner == SQUADS_V4
            && !council.executable
            && data.owner == LOADER
            && !data.executable,
        "unverified release accounts"
    );
    let members = council_members(COUNCIL, &council.data)?;
    // v4 Borsh prefix, already validated by council_members. Require the
    // reviewed delay exactly on the host. On-chain setup enforces a minimum.
    ensure!(
        council.data[74..78] == uore_epoch::REVIEW_SECONDS.to_le_bytes(),
        "review changed council delay"
    );
    ensure!(
        !members.contains(&BOOTSTRAP),
        "bootstrap has a council role"
    );
    check_loader(&data.data, upgrade_vault(COUNCIL))?;
    Ok(members)
}

pub fn plan(bank: &Bank) -> Result<Setup> {
    let v = calls::vault();
    bank.clock()?;
    let members = verify_council(bank)?;
    // Only first use requires an unused council. Approved vault transactions
    // can still execute after key rotation. Do not inherit an old queue.
    ensure!(
        bank.get(COUNCIL)?.data[78..94] == [0; 16],
        "use a fresh dedicated council for first setup"
    );
    let v4 = bank.get(SQUADS_V4)?;
    let v4_data = bank.get(program_data(SQUADS_V4))?;
    let digest = solana_sdk::hash::hash(&v4_data.data)
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    ensure!(
        v4.owner == LOADER
            && v4.executable
            && v4.data.len() == 36
            && v4.data[..4] == 2u32.to_le_bytes()
            && &v4.data[4..] == program_data(SQUADS_V4).as_ref()
            && v4_data.owner == LOADER
            && !v4_data.executable
            && digest == "e1c596fdcf397686dfa67cc568c8c2e4696a1ef6949de4c2d251527913af7f1e",
        "unreviewed governance release"
    );
    let rent = bank.rent()?;
    let reserve = first_reserve(&rent)?;
    let balance = match bank.maybe(v.authority)? {
        Some(a) => {
            ensure!(
                a.owner == Pubkey::default() && !a.executable && a.data.is_empty(),
                "invalid operating account"
            );
            a.lamports
        }
        None => 0,
    };
    let top_up = reserve.saturating_sub(balance);
    // At most the protocol, mint, three SPL vaults and the native ORE ATA.
    // Prefunding any of them may reduce cost. No commitment or deployment here.
    let account_funding_upper = rent
        .minimum_balance(8 + uore_epoch::Protocol::INIT_SPACE)
        .checked_add(rent.minimum_balance(Mint::LEN))
        .and_then(|n| n.checked_add(rent.minimum_balance(TokenAccount::LEN).checked_mul(4)?))
        .context("setup rent overflow")?;
    let mut calls = Vec::new();
    if top_up > 0 {
        calls.push(transfer(&BOOTSTRAP, &v.authority, top_up));
    }
    calls.push(create_ata(&BOOTSTRAP, &v.authority, &MINT_ADDRESS, &TOKEN));
    calls.push(calls::initialize(BOOTSTRAP, Some(COUNCIL)));
    Ok(Setup {
        account_funding_upper,
        members,
        reserve,
        top_up,
        ata: ata(&v.authority, &MINT_ADDRESS),
        calls,
    })
}
