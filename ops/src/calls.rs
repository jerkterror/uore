//! Construct only canonical instructions. Keeper callers never provide account metas.
use anchor_lang::{InstructionData, ToAccountMetas};
use anchor_spl::token::ID as TOKEN;
use ore_api::{
    consts::*,
    state::{automation_pda, miner_pda, round_pda},
};
use solana_sdk::{instruction::Instruction, pubkey::Pubkey};
use uore_epoch::{
    accounts as a, client::*, instruction as ix, program_data, reserve_owner, ENTROPY, ID,
};

fn call(accounts: impl ToAccountMetas, data: impl InstructionData) -> Instruction {
    Instruction {
        program_id: ID,
        accounts: accounts.to_account_metas(None),
        data: data.data(),
    }
}

pub fn vault() -> a::Vault {
    let authority = pda(&[b"miner_authority"]);
    a::Vault {
        ore_data: program_data(ore_api::ID),
        protocol: pda(&[b"protocol"]),
        authority,
        miner: miner_pda(authority).0,
        treasury: TREASURY_ADDRESS,
        issuer: pda(&[b"mint_authority"]),
        mint: pda(&[b"mint"]),
        rebates: pda(&[b"rebates"]),
        token_program: TOKEN,
    }
}

pub fn budget(id: u64) -> Pubkey {
    pda(&[b"epoch_sol", &id.to_le_bytes()])
}

pub fn initialize(payer: Pubkey, council: Option<Pubkey>) -> Instruction {
    let v = vault();
    call(
        a::Initialize {
            payer,
            board: BOARD_ADDRESS,
            protocol: v.protocol,
            issuer: v.issuer,
            mint: v.mint,
            principal_authority: pda(&[b"principal_authority"]),
            rebate_authority: pda(&[b"rebate_authority"]),
            principal: pda(&[b"principal"]),
            rebates: v.rebates,
            permanent_authority: reserve_owner(v.mint),
            permanent: pda(&[b"permanent"]),
            token_program: TOKEN,
            system_program: Pubkey::default(),
            ore_data: v.ore_data,
            entropy_data: program_data(ENTROPY),
            config: CONFIG_ADDRESS,
            treasury: v.treasury,
            authority: v.authority,
            miner: v.miner,
            automation: automation_pda(v.authority).0,
            wrapper_data: council.map(|_| program_data(ID)),
            council,
        },
        ix::Initialize {},
    )
}

pub fn create_epoch(id: u64, payer: Pubkey) -> Instruction {
    call(
        a::CreateEpoch {
            payer,
            protocol: pda(&[b"protocol"]),
            board: BOARD_ADDRESS,
            epoch: epoch(id),
            budget: budget(id),
            system_program: Pubkey::default(),
        },
        ix::InitializeEpoch { id },
    )
}

pub fn deploy(id: u64, round: u64) -> Instruction {
    call(
        a::Deploy {
            entropy_data: program_data(ENTROPY),
            automation: automation_pda(vault().authority).0,
            vault: vault(),
            epoch: epoch(id),
            budget: budget(id),
            board: BOARD_ADDRESS,
            config: CONFIG_ADDRESS,
            round: round_pda(round).0,
            ore_program: ore_api::ID,
            system_program: Pubkey::default(),
        },
        ix::DeployRound {},
    )
}

pub fn checkpoint(round: u64, caller: Pubkey) -> Instruction {
    let v = vault();
    call(
        a::Checkpoint {
            ore_data: v.ore_data,
            caller,
            protocol: v.protocol,
            authority: v.authority,
            miner: v.miner,
            automation: automation_pda(v.authority).0,
            board: BOARD_ADDRESS,
            round: round_pda(round).0,
            treasury: v.treasury,
            ore_program: ore_api::ID,
            system_program: Pubkey::default(),
        },
        ix::CheckpointRound {},
    )
}

pub fn settle(id: u64) -> Instruction {
    call(
        a::Settle {
            permanent: pda(&[b"permanent"]),
            vault: vault(),
            epoch: epoch(id),
            budget: budget(id),
            principal: pda(&[b"principal"]),
            system_program: Pubkey::default(),
        },
        ix::SettleRound {},
    )
}

pub fn finish(id: u64, tail: Option<u64>) -> Instruction {
    call(
        a::Finalize {
            vault: vault(),
            board: BOARD_ADDRESS,
            epoch: epoch(id),
            prior: tail.map(epoch),
        },
        ix::FinalizeEpoch {},
    )
}

pub fn expire(id: u64) -> Instruction {
    call(
        a::Expire {
            protocol: pda(&[b"protocol"]),
            epoch: epoch(id),
        },
        ix::FinalizeRebate {},
    )
}

pub fn mark_due(id: u64) -> Instruction {
    call(
        a::MarkDue {
            protocol: pda(&[b"protocol"]),
            epoch: epoch(id),
            board: BOARD_ADDRESS,
            ore_data: program_data(ore_api::ID),
        },
        ix::MarkEpochDue {},
    )
}

pub fn close_receipt(id: u64, authority: Pubkey) -> Instruction {
    call(
        a::CloseReceipt {
            authority,
            epoch: epoch(id),
            receipt: receipt(id, authority),
        },
        ix::CloseReceipt {},
    )
}

pub fn close_epoch(id: u64, payer: Pubkey) -> Instruction {
    call(
        a::CloseEpoch {
            payer,
            epoch: epoch(id),
            budget: budget(id),
            system_program: Pubkey::default(),
        },
        ix::CloseEpoch {},
    )
}

/// The wallet path only uses the holder's existing associated accounts.
pub fn redemption(user: Pubkey, r: liquore_accounting::Redemption) -> Instruction {
    use spl_associated_token_account_client::address::get_associated_token_address as ata;
    let v = vault();
    call(
        a::Redeem {
            holder: user,
            shares: ata(&user, &v.mint),
            destination: ata(&user, &MINT_ADDRESS),
            board: BOARD_ADDRESS,
            ore_mint: MINT_ADDRESS,
            temporary: ata(&v.authority, &MINT_ADDRESS),
            treasury_tokens: ata(&TREASURY_ADDRESS, &MINT_ADDRESS),
            ore_program: ore_api::ID,
            associated_token_program: anchor_spl::associated_token::ID,
            system_program: Pubkey::default(),
            vault: v,
        },
        ix::Redeem {
            bps: r.bps,
            max_burn: r.max_shares_in,
            min_output: r.min_ore_out,
            expiry_slot: r.expiry_slot,
        },
    )
}
