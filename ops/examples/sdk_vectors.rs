//! Deterministic offline cases for the TypeScript SDK. No RPC or keys.
use ::uore_epoch::{client::*, *};
use anchor_lang::AccountSerialize;
use anchor_spl::token::spl_token::{self, state::Mint};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use bytemuck::{Pod, Zeroable};
use liquore_accounting::{admission, Redemption, Snapshot};
use liquore_ops::calls;
use ore_api::{
    consts::{BOARD_ADDRESS, ONE_ORE as ORE, TOKEN_DECIMALS},
    state::{Board, Miner, Treasury},
};
use serde_json::{json, Value};
use solana_sdk::{instruction::Instruction, program_pack::Pack, pubkey::Pubkey};
use spl_associated_token_account_client::address::get_associated_token_address;
use steel::{Discriminator, Numeric};

fn instruction(ix: Instruction) -> Value {
    let accounts: Vec<_> = ix.accounts.iter().map(|meta| {
        json!({"address":meta.pubkey.to_string(), "role":u8::from(meta.is_writable) + 2*u8::from(meta.is_signer)})
    }).collect();
    json!({"programAddress":ix.program_id.to_string(), "accounts":accounts, "data":ix.data})
}

fn native<T: Pod + Discriminator>(account: &T) -> String {
    let mut bytes = vec![0; 8];
    bytes[0] = T::discriminator();
    bytes.extend_from_slice(bytemuck::bytes_of(account));
    B64.encode(bytes)
}

fn quote(s: &Snapshot, bps: u16) -> Value {
    let Ok(q) = s.quote(bps) else {
        return json!({"bps":bps, "error":"native"});
    };
    // The Anchor redemption path enforces this after the native quote.
    if q.shares_in > s.supply - RESERVE {
        return json!({"bps":bps, "error":"reserve"});
    }
    json!({"bps": bps, "burn": q.shares_in.to_string(), "received":q.ore_out.to_string(), "fee":q.fee.to_string()})
}

fn prices(u: u64, r: u64, global: u64, supply: u64, award: u64) -> Value {
    let mut m = Miner {
        ore_unrefined: u,
        ore_refined: r,
        ..Miner::zeroed()
    };
    let mut t = Treasury {
        total_unrefined: global,
        total_refined: r,
        ..Treasury::zeroed()
    };
    let s = Snapshot::read(1, &m, &t, supply).unwrap();
    m.ore_unrefined += award;
    t.total_unrefined += award;
    let a = admission(1, u, &m, &t, supply).unwrap();
    let bonus = if a.issued > 0 {
        weight(award, r, a.after.backing).unwrap()
    } else {
        0
    };
    json!({
        "unrefined":u.to_string(), "refined":r.to_string(), "globalUnrefined":global.to_string(),
        "supply":supply.to_string(), "award":award.to_string(), "weight":bonus.to_string(),
        "backing":s.backing.to_string(), "open":capacity_open(u,global,CAPACITY_BPS).unwrap(),
        "quotes":([1, 17, 50, 2500, 9999]).map(|bps| quote(&s,bps))
    })
}

// Serialize actual Anchor, SPL and ORE layouts. The reader must first accrue the
// native factor, then account for the mandatory reward mint before quoting.
fn bank(active: u64, cutoff: u64) -> Value {
    let v = calls::vault();
    let mut p = Protocol {
        genesis: 100,
        locked: RESERVE,
        recovery_through: 2,
        last_settled: 1150,
        unrefined: 1000 * ORE,
        recognized_refined: 225 * ORE,
        active_weight: active,
        cutoff_weight: cutoff,
        factor: FACTOR,
        ..Default::default()
    };
    let m = Miner {
        authority: v.authority,
        auto_return: 1,
        checkpoint_id: p.last_settled,
        round_id: p.last_settled,
        ore_unrefined: p.unrefined,
        ore_refined: p.recognized_refined,
        rewards_factor: Numeric::from_fraction(1, 1),
        ..Miner::zeroed()
    };
    let t = Treasury {
        rewards_factor: Numeric::from_fraction(1001, 1000),
        total_unrefined: 100000 * ORE,
        total_refined: 500 * ORE,
        ..Treasury::zeroed()
    };
    let board = Board {
        round_id: p.genesis + LENGTH * 3,
        ..Board::zeroed()
    };
    let supply = 1000 * ORE - 13;
    let mut mint = vec![0; Mint::LEN];
    Mint::pack(
        Mint {
            mint_authority: Some(v.issuer).into(),
            decimals: TOKEN_DECIMALS,
            is_initialized: true,
            supply,
            ..Mint::default()
        },
        &mut mint,
    )
    .unwrap();
    let mut protocol = vec![];
    p.try_serialize(&mut protocol).unwrap();
    let mut s = Snapshot::read(42, &m, &t, supply).unwrap();
    let factor = u128::try_from(t.rewards_factor.to_i80f48().to_bits()).unwrap();
    let funded = p
        .fund(1_800_000_000, factor, s.refined, s.backing, supply, true)
        .unwrap();
    s.supply += funded;
    json!({
        "accounts": [
            [v.protocol.to_string(),ID.to_string(), B64.encode(protocol)],
            [v.miner.to_string(),ore_api::ID.to_string(), native(&m)],
            [v.treasury.to_string(),ore_api::ID.to_string(),native(&t)],
            [BOARD_ADDRESS.to_string(),ore_api::ID.to_string(),native(&board)],
            [v.mint.to_string(),spl_token::ID.to_string(),B64.encode(mint)]
        ],
        "pending":s.pending.to_string(),"funded":funded.to_string(),"supply":s.supply.to_string(),
        "backing":s.backing.to_string(),"quote":quote(&s,50)
    })
}

fn main() {
    let user = Pubkey::new_from_array([7; 32]);
    let dest = get_associated_token_address(&user, &calls::vault().mint);
    let p = Protocol::default();
    let ids = [4, 5, 6];
    let commits = commit_batches(&p, 0, user, 4, 3, MIN_COMMITMENT)
        .unwrap()
        .into_iter()
        .flatten()
        .map(instruction)
        .collect::<Vec<_>>();
    let collect = [
        Action::CollectPrincipal,
        Action::CollectMiningRewards,
        Action::CollectAll,
    ]
    .map(|a| instruction(batches(user, dest, &[4], a).remove(0).remove(0)));
    let exit = Redemption {
        bps: 50,
        max_shares_in: 5 * ORE,
        min_ore_out: 562_500_000_000,
        expiry_slot: 123456,
    };
    let budgets = (1..=LENGTH)
        .map(|n| plan(MIN_COMMITMENT, n).unwrap())
        .collect::<Vec<_>>();
    println!(
        "{}",
        json!({
            "program":ID.to_string(), "user":user.to_string(), "oreSlot":ORE_SLOT,
            "length":LENGTH,"minimum":MIN_COMMITMENT,"last":LAST_PILOT_EPOCH,"defaultDays":DEFAULT_BOOKING,
            "maxDays":MAX_BOOKING,"term":TERM,"rewardCapBps":REWARD_CAP_BPS,"reserve":RESERVE,"capacity":CAPACITY_BPS,"budgets":budgets,
            "ids":ids, "commit":commits, "open":instruction(calls::create_epoch(4,user)), "collect":collect,
            "refund":instruction(refund_instruction(4,user)), "sync":instruction(sync_instruction()),
            "redeem":instruction(calls::redemption(user,exit)),
            "prices":[
                prices(1000*ORE, 225*ORE, 100000*ORE, 1000*ORE, ORE),
                prices(1000*ORE, 225*ORE, 40000*ORE, 1000*ORE-13, 1),
                prices(1000*ORE, 225*ORE, 1000*ORE, 1000*ORE-13, 2*ORE),
                prices(10_001, 80_000, 80_001, ORE*20, 99),
                prices(1_000_000*ORE, 1_010_000*ORE, 2_000_000*ORE, 1_000_000*ORE, ORE)
            ],
            "banks":[bank(0,0),bank(10*ORE,0),bank(500*ORE,0),bank(250*ORE,500*ORE),bank(u64::MAX-1,u64::MAX)]
        })
    );
}
