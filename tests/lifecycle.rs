//! Run with scripts/test-sbf.sh. The only fabricated inputs are external
//! chain state (ORE genesis, round reset, and other miners' rewards).
use borsh::BorshDeserialize;
use bytemuck::{Pod, Zeroable};
use litesvm::{
    types::{FailedTransactionMetadata, TransactionMetadata},
    LiteSVM,
};
use ore_api::{consts::*, sdk, state::*};
use solana_program::{instruction::Instruction, program_pack::Pack, pubkey::Pubkey};
use solana_sdk::{
    account::Account,
    signature::{Keypair, Signer},
    transaction::Transaction,
};
use spl_associated_token_account_client::instruction::create_associated_token_account;
use steel::{Discriminator, Numeric};
use uore::{
    accounting::Redemption,
    instruction::{Action::*, Addresses},
    state::{Status, Vault, FUNDING_END, MINIMUM, MINING_END},
};

const PROGRAM: Pubkey = Pubkey::new_from_array([73; 32]);

fn set_ore<T: Pod + Discriminator>(vm: &mut LiteSVM, key: Pubkey, value: T) {
    let mut data = vec![0; 8];
    data[0] = T::discriminator();
    data.extend_from_slice(bytemuck::bytes_of(&value));
    let lamports = vm.get_balance(&key).unwrap_or(100_000_000);
    vm.set_account(
        key,
        Account {
            data,
            lamports,
            owner: ore_api::ID,
            ..Account::default()
        },
    )
    .unwrap();
}

fn read<T: Pod>(vm: &LiteSVM, key: Pubkey) -> T {
    bytemuck::pod_read_unaligned(&vm.get_account(&key).unwrap().data[8..])
}

fn set_token<T: Pack>(vm: &mut LiteSVM, key: Pubkey, value: T) {
    let mut data = vec![0; T::LEN];
    T::pack(value, &mut data).unwrap();
    vm.set_account(
        key,
        Account {
            lamports: 10_000_000,
            data,
            owner: spl_token::ID,
            ..Account::default()
        },
    )
    .unwrap();
}

fn token(vm: &LiteSVM, key: Pubkey) -> spl_token::state::Account {
    let a = vm.get_account(&key).unwrap();
    assert_eq!(a.owner, spl_token::ID);
    spl_token::state::Account::unpack(&a.data).unwrap()
}

fn supply(vm: &LiteSVM, k: &Addresses) -> u64 {
    let a = vm.get_account(&k.mint).unwrap();
    assert_eq!(a.owner, spl_token::ID);
    assert_eq!(a.data.len(), spl_token::state::Mint::LEN);
    let m = spl_token::state::Mint::unpack(&a.data).unwrap();
    assert!(m.mint_authority.is_none() && m.freeze_authority.is_none());
    assert_eq!(m.decimals, TOKEN_DECIMALS);
    m.supply
}

fn shares(vm: &LiteSVM, k: &Addresses, wallet: Pubkey) -> u64 {
    let a = token(vm, k.shares(wallet));
    assert_eq!((a.mint, a.owner), (k.mint, wallet));
    a.amount
}

fn vault(vm: &LiteSVM, k: &Addresses) -> Vault {
    Vault::try_from_slice(&vm.get_account(&k.vault).unwrap().data).unwrap()
}

fn send(
    vm: &mut LiteSVM,
    payer: &Keypair,
    ix: Instruction,
) -> Result<TransactionMetadata, Box<FailedTransactionMetadata>> {
    vm.expire_blockhash();
    let tx = Transaction::new_signed_with_payer(
        &[ix],
        Some(&payer.pubkey()),
        &[payer],
        vm.latest_blockhash(),
    );
    vm.send_transaction(tx).map_err(Box::new)
}

fn run(vm: &mut LiteSVM, payer: &Keypair, ix: Instruction) {
    let name = (ix.program_id == PROGRAM).then_some(ix.data[0]);
    let meta =
        send(vm, payer, ix).unwrap_or_else(|e| panic!("{:?}\n{}", e.err, e.meta.pretty_logs()));
    if let Some(tag) = name {
        println!(
            "instruction {tag} consumed {} CU",
            meta.compute_units_consumed
        );
    }
}

const UORE_SO: &str = "target/deploy/uore.so";

fn setup() -> (LiteSVM, Addresses, Keypair) {
    let mut vm = LiteSVM::new();
    let user = Keypair::new();
    let k = Addresses::new(PROGRAM);
    vm.add_program_from_file(PROGRAM, UORE_SO).unwrap();
    vm.add_program_from_file(
        ore_api::ID,
        std::env::var("ORE_SO").expect("use scripts/test-sbf.sh"),
    )
    .unwrap();
    vm.airdrop(&user.pubkey(), 5_000_000_000).unwrap();
    vm.warp_to_slot(1);
    set_ore(
        &mut vm,
        BOARD_ADDRESS,
        Board {
            round_id: 7,
            start_slot: 100,
            end_slot: 150,
            production_cost_ema: 0,
        },
    );
    set_ore(&mut vm, CONFIG_ADDRESS, Config::zeroed());
    set_ore(
        &mut vm,
        round_pda(7).0,
        Round {
            id: 7,
            closes_at: 300_000,
            ..Round::zeroed()
        },
    );
    set_ore(
        &mut vm,
        TREASURY_ADDRESS,
        Treasury {
            total_unrefined: 1_000,
            ..Treasury::zeroed()
        },
    );
    set_token(
        &mut vm,
        MINT_ADDRESS,
        spl_token::state::Mint {
            is_initialized: true,
            decimals: TOKEN_DECIMALS,
            supply: 1_000_000,
            ..Default::default()
        },
    );
    set_token(
        &mut vm,
        treasury_tokens_address(),
        spl_token::state::Account {
            mint: MINT_ADDRESS,
            owner: TREASURY_ADDRESS,
            amount: 1_000_000,
            state: spl_token::state::AccountState::Initialized,
            ..Default::default()
        },
    );
    run(
        &mut vm,
        &user,
        k.instruction(Initialize, Some(user.pubkey())).unwrap(),
    );
    (vm, k, user)
}

fn atas(vm: &mut LiteSVM, k: &Addresses, user: &Keypair) {
    for mint in [k.mint, MINT_ADDRESS] {
        run(
            vm,
            user,
            create_associated_token_account(&user.pubkey(), &user.pubkey(), &mint, &spl_token::ID),
        );
    }
}

fn finish_round(vm: &mut LiteSVM, k: &Addresses, caller: &Keypair, reward: u64) {
    // Simulate only the global reset. ORE itself checkpoints and returns SOL.
    let mut board = read::<Board>(vm, BOARD_ADDRESS);
    let id = board.round_id;
    board.round_id += 1;
    board.start_slot += 60;
    board.end_slot += 60;
    set_ore(vm, BOARD_ADDRESS, board);
    let mut round = read::<Round>(vm, round_pda(id).0);
    round.entropy = [1; 32];
    round.winner = SPLIT_ADDRESS;
    round.rewards[0] = reward;
    set_ore(vm, round_pda(id).0, round);
    vm.warp_to_slot(board.start_slot);
    run(vm, caller, sdk::checkpoint(caller.pubkey(), k.signer, id));
    set_ore(
        vm,
        round_pda(id + 1).0,
        Round {
            id: id + 1,
            closes_at: 300_000,
            ..Round::zeroed()
        },
    );
}

fn active() -> (LiteSVM, Addresses, Keypair) {
    let (mut vm, k, user) = setup();
    let wallet = Some(user.pubkey());
    run(
        &mut vm,
        &user,
        k.instruction(Subscribe { lamports: MINIMUM }, wallet)
            .unwrap(),
    );
    vm.warp_to_slot(FUNDING_END);
    run(
        &mut vm,
        &user,
        k.instruction(Deploy { round: 7 }, None).unwrap(),
    );
    finish_round(&mut vm, &k, &user, 1_000);
    vm.warp_to_slot(MINING_END);
    run(&mut vm, &user, k.instruction(Settle, None).unwrap());
    assert_eq!(supply(&vm, &k), 900);
    assert_eq!(shares(&vm, &k, k.signer), 900);
    atas(&mut vm, &k, &user);
    run(&mut vm, &user, k.instruction(Collect, wallet).unwrap());
    assert_eq!(shares(&vm, &k, user.pubkey()), 900);
    (vm, k, user)
}

fn exit(bps: u16, max_shares_in: u64, min_ore_out: u64) -> uore::instruction::Action {
    Redeem(Redemption {
        bps,
        max_shares_in,
        min_ore_out,
        expiry_slot: MINING_END,
    })
}

#[test]
#[ignore = "requires SBF builds"]
fn rewards_partial_exit_and_closure() {
    let (mut vm, k, user) = active();
    let owner = user.pubkey();
    let mut treasury = read::<Treasury>(&vm, TREASURY_ADDRESS);
    // Use a representable factor just above 0.4. I80F48 rounds 2/5 down.
    treasury.rewards_factor = Numeric::from_fraction(401, 1000);
    treasury.total_refined = 802;
    set_ore(&mut vm, TREASURY_ADDRESS, treasury);
    let mut dust = token(&vm, k.ore(k.signer));
    dust.amount = 17;
    set_token(&mut vm, k.ore(k.signer), dust);
    let original_mint = vm.get_account(&k.mint);
    let original_wallet = vm.get_account(&k.shares(owner));
    let sync = k.instruction(Sync, None).unwrap();
    assert_eq!(
        sync.accounts
            .iter()
            .filter(|m| m.is_writable)
            .map(|m| m.pubkey)
            .collect::<Vec<_>>(),
        vec![k.vault]
    );
    assert!(!sync.accounts.iter().any(|m| m.pubkey == spl_token::ID));
    assert_eq!(vault(&vm, &k).last.backing, 900);
    for _ in 0..2 {
        run(&mut vm, &user, sync.clone());
        assert_eq!(vm.get_account(&k.mint), original_mint);
        assert_eq!(vm.get_account(&k.shares(owner)), original_wallet);
        let snapshot = vault(&vm, &k).last;
        assert_eq!((snapshot.backing, snapshot.supply), (1300, 900));
        assert_eq!(snapshot.entitlement(90).unwrap(), 130);
        assert_eq!(shares(&vm, &k, owner), 900);
    }
    run(
        &mut vm,
        &user,
        k.instruction(exit(1_000, 90, 130), Some(owner)).unwrap(),
    );
    assert_eq!(token(&vm, k.ore(owner)).amount, 130);
    assert_eq!(token(&vm, k.ore(k.signer)).amount, 17);
    assert_eq!(shares(&vm, &k, owner), 810);
    let v = vault(&vm, &k);
    assert_eq!(
        (v.last.unrefined, v.last.refined, v.last.pending),
        (900, 364, 4)
    );
    assert_eq!(supply(&vm, &k), 810);
    assert_eq!(v.last.backing, 1174);
    run(
        &mut vm,
        &user,
        k.instruction(exit(10_000, 810, 1174), Some(owner)).unwrap(),
    );
    assert_eq!(token(&vm, k.ore(owner)).amount, 1304);
    assert_eq!(supply(&vm, &k), 0);
    assert_eq!(vault(&vm, &k).status, Status::Closed);
    assert!(send(&mut vm, &user, k.instruction(Settle, None).unwrap()).is_err());
}

#[test]
#[ignore = "requires SBF builds"]
fn failed_funding_refunds_once_without_a_token_account() {
    let (mut vm, k, user) = setup();
    let wallet = Some(user.pubkey());
    let subscribe = |lamports| k.instruction(Subscribe { lamports }, wallet).unwrap();
    assert!(send(&mut vm, &user, subscribe(0)).is_err());
    assert!(send(&mut vm, &user, subscribe(1_000_000_001)).is_err());
    let start = vm.get_balance(&k.signer).unwrap();
    run(&mut vm, &user, subscribe(MINIMUM - 1));
    assert!(send(&mut vm, &user, subscribe(MINIMUM)).is_err());
    vm.warp_to_slot(FUNDING_END);
    assert!(send(
        &mut vm,
        &user,
        k.instruction(Deploy { round: 7 }, None).unwrap()
    )
    .is_err());
    run(&mut vm, &user, k.instruction(Settle, None).unwrap());
    assert_eq!(vault(&vm, &k).refund_pool, MINIMUM - 1);
    assert_eq!(vault(&vm, &k).status, Status::Closed);
    assert_eq!(supply(&vm, &k), 0);
    run(&mut vm, &user, k.instruction(Collect, wallet).unwrap());
    assert_eq!(vm.get_balance(&k.signer).unwrap(), start);
    assert!(send(&mut vm, &user, k.instruction(Collect, wallet).unwrap()).is_err());
}

#[test]
#[ignore = "requires SBF builds"]
fn two_receipts_late_collection_and_external_transfer() {
    let (mut vm, k, first) = setup();
    let second = Keypair::new();
    vm.airdrop(&second.pubkey(), 500_000_000).unwrap();
    let initial = vm.get_balance(&k.signer).unwrap();
    for (u, lamports) in [(&first, 33_333_333), (&second, 66_666_667)] {
        run(
            &mut vm,
            u,
            k.instruction(Subscribe { lamports }, Some(u.pubkey()))
                .unwrap(),
        );
        atas(&mut vm, &k, u);
    }
    vm.warp_to_slot(FUNDING_END);
    run(
        &mut vm,
        &first,
        k.instruction(Deploy { round: 7 }, None).unwrap(),
    );
    finish_round(&mut vm, &k, &second, 1_000);
    vm.warp_to_slot(MINING_END);
    run(&mut vm, &second, k.instruction(Settle, None).unwrap());
    run(
        &mut vm,
        &second,
        k.instruction(Collect, Some(second.pubkey())).unwrap(),
    );
    assert_eq!(shares(&vm, &k, second.pubkey()), 601);
    assert!(send(
        &mut vm,
        &second,
        k.instruction(exit(10_000, 900, 0), Some(second.pubkey()))
            .unwrap()
    )
    .is_err());
    let mut t = read::<Treasury>(&vm, TREASURY_ADDRESS);
    t.rewards_factor = Numeric::from_fraction(1, 2);
    t.total_refined = 1000;
    set_ore(&mut vm, TREASURY_ADDRESS, t);
    run(&mut vm, &second, k.instruction(Sync, None).unwrap());
    run(
        &mut vm,
        &first,
        k.instruction(Collect, Some(first.pubkey())).unwrap(),
    );
    assert_eq!(shares(&vm, &k, first.pubkey()), 299);
    assert_eq!(shares(&vm, &k, k.signer), 0);
    assert_eq!(vm.get_balance(&k.signer).unwrap(), initial);
    let miner = read::<Miner>(&vm, miner_pda(k.signer).0);
    run(
        &mut vm,
        &second,
        spl_token::instruction::transfer_checked(
            &spl_token::ID,
            &k.shares(second.pubkey()),
            &k.mint,
            &k.shares(first.pubkey()),
            &second.pubkey(),
            &[],
            151,
            TOKEN_DECIMALS,
        )
        .unwrap(),
    );
    assert_eq!(read::<Miner>(&vm, miner_pda(k.signer).0), miner);
    for u in [&first, &second] {
        assert_eq!(
            vault(&vm, &k)
                .last
                .entitlement(shares(&vm, &k, u.pubkey()))
                .unwrap(),
            700
        );
    }
}

#[test]
#[ignore = "requires SBF builds"]
fn cap_includes_miner_costs_and_stalled_round_blocks_settlement() {
    let (mut vm, k, user) = setup();
    run(
        &mut vm,
        &user,
        k.instruction(Subscribe { lamports: MINIMUM }, Some(user.pubkey()))
            .unwrap(),
    );
    let deploy = |round| k.instruction(Deploy { round }, None).unwrap();
    assert!(send(&mut vm, &user, deploy(7)).is_err());
    vm.warp_to_slot(FUNDING_END);
    for id in 7..10 {
        run(&mut vm, &user, deploy(id));
        assert!(send(&mut vm, &user, deploy(id)).is_err());
        if id == 7 {
            let mut stalled = vm.clone();
            stalled.warp_to_slot(MINING_END);
            assert!(send(&mut stalled, &user, k.instruction(Settle, None).unwrap()).is_err());
            assert!(send(&mut stalled, &user, deploy(id + 1)).is_err());
        }
        finish_round(&mut vm, &k, &user, 0);
    }
    let before = vault(&vm, &k);
    assert!(before.spent > 75_000_000);
    let balance = vm.get_balance(&k.signer);
    let rejected = send(&mut vm, &user, deploy(10)).unwrap_err();
    assert!(rejected.meta.pretty_logs().contains("deploying"));
    assert_eq!(vm.get_balance(&k.signer), balance);
    assert_eq!(vault(&vm, &k), before);
    assert_eq!(read::<Round>(&vm, round_pda(10).0).total_deployed(), 0);
    vm.warp_to_slot(MINING_END);
    run(&mut vm, &user, k.instruction(Settle, None).unwrap());
    let v = vault(&vm, &k);
    assert_eq!(v.status, Status::Closed);
    assert!(v.refund_pool > 0 && v.refund_pool < MINIMUM);
}

#[test]
#[ignore = "requires SBF builds"]
fn direct_burn_updates_per_share_backing_and_quarantines_zero_supply() {
    let (mut vm, k, user) = active();
    for amount in [90, 810] {
        run(
            &mut vm,
            &user,
            spl_token::instruction::burn_checked(
                &spl_token::ID,
                &k.shares(user.pubkey()),
                &k.mint,
                &user.pubkey(),
                &[],
                amount,
                TOKEN_DECIMALS,
            )
            .unwrap(),
        );
        if amount == 90 {
            assert_eq!(supply(&vm, &k), 810);
            run(&mut vm, &user, k.instruction(Sync, None).unwrap());
            let last = vault(&vm, &k).last;
            assert_eq!((last.supply, last.backing), (810, 900));
            assert_eq!(last.entitlement(81).unwrap(), 90);
        }
    }
    run(&mut vm, &user, k.instruction(Sync, None).unwrap());
    assert_eq!(vault(&vm, &k).status, Status::Orphaned);
    assert_eq!(token(&vm, k.ore(user.pubkey())).amount, 0);
    assert_eq!(
        read::<Miner>(&vm, miner_pda(k.signer).0).ore_unrefined,
        1000
    );
    assert!(send(&mut vm, &user, k.instruction(Sync, None).unwrap()).is_err());
    assert!(send(&mut vm, &user, k.instruction(Settle, None).unwrap()).is_err());
}

#[test]
#[ignore = "requires SBF builds"]
fn authority_substitution_and_malformed_accounts_fail_closed() {
    let (mut vm, k, user) = active();
    let original = k
        .instruction(exit(1_000, 90, 90), Some(user.pubkey()))
        .unwrap();
    for index in (0..original.accounts.len()).filter(|i| *i != 3) {
        let mut ix = original.clone();
        ix.accounts[index].pubkey = Pubkey::new_unique();
        assert!(send(&mut vm, &user, ix).is_err(), "account {index}");
    }
    let attacker = Keypair::new();
    vm.airdrop(&attacker.pubkey(), 10_000_000).unwrap();
    let mut unsigned = original.clone();
    unsigned.accounts[3].is_signer = false;
    assert!(send(&mut vm, &attacker, unsigned).is_err());
    let mut alias = original;
    alias.accounts[5].pubkey = k.ore(k.signer);
    assert!(send(&mut vm, &user, alias).is_err());
    let good = vm.get_account(&TREASURY_ADDRESS).unwrap();
    for mode in 0..3 {
        let mut fake = good.clone();
        match mode {
            0 => fake.owner = PROGRAM,
            1 => fake.data[0] = 99,
            _ => fake.data.truncate(1),
        }
        vm.set_account(TREASURY_ADDRESS, fake).unwrap();
        assert!(send(&mut vm, &user, k.instruction(Sync, None).unwrap()).is_err());
    }
    assert_eq!(supply(&vm, &k), 900);
}

#[test]
#[ignore = "requires SBF builds"]
fn failed_cpis_and_slippage_leave_assets_unchanged() {
    let (base, k, user) = active();
    let owner = user.pubkey();
    let protected = [
        k.vault,
        miner_pda(k.signer).0,
        TREASURY_ADDRESS,
        treasury_tokens_address(),
        k.mint,
        k.shares(owner),
        k.ore(k.signer),
        k.ore(owner),
    ];
    for failure in ["claim", "slippage", "burn", "transfer"] {
        let mut vm = base.clone();
        let mut min = 90;
        let log = match failure {
            "claim" => {
                let mut a = token(&vm, treasury_tokens_address());
                a.amount = 0;
                set_token(&mut vm, treasury_tokens_address(), a);
                "Claiming"
            }
            "slippage" => {
                min += 1;
                "Claiming"
            }
            "burn" => {
                let mut a = token(&vm, k.shares(owner));
                a.state = spl_token::state::AccountState::Frozen;
                set_token(&mut vm, k.shares(owner), a);
                "BurnChecked"
            }
            _ => {
                let mut a = token(&vm, k.ore(owner));
                a.state = spl_token::state::AccountState::Frozen;
                set_token(&mut vm, k.ore(owner), a);
                "TransferChecked"
            }
        };
        let prior = protected.map(|p| vm.get_account(&p));
        let result = send(
            &mut vm,
            &user,
            k.instruction(exit(1_000, 90, min), Some(owner)).unwrap(),
        )
        .unwrap_err();
        assert!(
            result.meta.pretty_logs().contains(log),
            "{}",
            result.meta.pretty_logs()
        );
        assert_eq!(protected.map(|p| vm.get_account(&p)), prior, "{failure}");
    }
}

#[test]
#[ignore = "requires SBF builds"]
fn sync_rejects_foreign_or_extended_share_mints() {
    let (mut vm, k, user) = active();
    let original = vm.get_account(&k.mint).unwrap();
    let sync = k.instruction(Sync, None).unwrap();
    let mut foreign = original.clone();
    foreign.owner = solana_program::pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");
    let mut extended = original;
    extended.data.extend_from_slice(&[0; 128]);
    for wrong in [foreign, extended] {
        vm.set_account(k.mint, wrong).unwrap();
        let before = vault(&vm, &k);
        let failure = send(&mut vm, &user, sync.clone()).unwrap_err();
        assert_eq!(
            failure.err,
            solana_sdk::transaction::TransactionError::InstructionError(
                0,
                solana_program::instruction::InstructionError::Custom(
                    uore::Error::InvalidAccount as u32
                )
            )
        );
        assert_eq!(vault(&vm, &k), before);
    }
}

#[test]
#[ignore = "requires SBF builds"]
fn expired_round_forfeits_rewards_then_settles() {
    let (mut vm, k, user) = setup();
    run(
        &mut vm,
        &user,
        k.instruction(Subscribe { lamports: MINIMUM }, Some(user.pubkey()))
            .unwrap(),
    );
    vm.warp_to_slot(FUNDING_END);
    run(
        &mut vm,
        &user,
        k.instruction(Deploy { round: 7 }, None).unwrap(),
    );
    let mut board = read::<Board>(&vm, BOARD_ADDRESS);
    board.round_id += 1;
    set_ore(&mut vm, BOARD_ADDRESS, board);
    let mut round = read::<Round>(&vm, round_pda(7).0);
    round.entropy = [1; 32];
    round.rewards[0] = 1_000;
    set_ore(&mut vm, round_pda(7).0, round);
    vm.warp_to_slot(round.closes_at);
    run(&mut vm, &user, sdk::checkpoint(user.pubkey(), k.signer, 7));
    run(&mut vm, &user, k.instruction(Settle, None).unwrap());
    let v = vault(&vm, &k);
    assert_eq!(v.status, Status::Closed);
    assert_eq!(v.refund_pool, MINIMUM - v.spent);
    assert_eq!(supply(&vm, &k), 0);
}

#[test]
#[ignore = "requires SBF builds"]
fn impairment_blocks_redemption_without_changing_shares() {
    let (mut vm, k, user) = active();
    let miner = miner_pda(k.signer).0;
    let mut m = read::<Miner>(&vm, miner);
    // Simulate an external loss. The configured mint has no freeze authority.
    m.ore_unrefined = 500;
    set_ore(&mut vm, miner, m);
    run(&mut vm, &user, k.instruction(Sync, None).unwrap());
    assert_eq!(vault(&vm, &k).last.backing, 450);
    assert_eq!(shares(&vm, &k, user.pubkey()), 900);
    m.ore_unrefined = 0;
    set_ore(&mut vm, miner, m);
    run(&mut vm, &user, k.instruction(Sync, None).unwrap());
    assert_eq!(vault(&vm, &k).status, Status::Impaired);
    assert_eq!(vault(&vm, &k).last.backing, 0);
    assert_eq!(shares(&vm, &k, user.pubkey()), 900);
    assert!(send(
        &mut vm,
        &user,
        k.instruction(exit(10_000, 900, 0), Some(user.pubkey()))
            .unwrap()
    )
    .is_err());
    m.ore_unrefined = 1_000;
    set_ore(&mut vm, miner, m);
    run(&mut vm, &user, k.instruction(Sync, None).unwrap());
    assert_eq!(vault(&vm, &k).status, Status::Active);
    assert_eq!(supply(&vm, &k), 900);
}

#[cfg(feature = "fork-tests")]
mod fork;

#[test]
#[ignore = "requires SBF builds"]
fn pending_round_allows_sol_then_late_returns_without_double_payment() {
    use uore::accounting::{allocation, provisional_allocation};
    use uore::state::Receipt;
    let (mut vm, k, a) = setup();
    let b = Keypair::new();
    vm.airdrop(&b.pubkey(), 500_000_000).unwrap();
    let rent = vm.get_balance(&k.signer).unwrap();
    let split = 33_333_333;
    let claim = |u: &Keypair| k.instruction(ClaimSol, Some(u.pubkey())).unwrap();
    let collect = |u: &Keypair| k.instruction(Collect, Some(u.pubkey())).unwrap();
    let paid = |vm: &LiteSVM, u: &Keypair| {
        Receipt::try_from_slice(&vm.get_account(&k.receipt(u.pubkey())).unwrap().data)
            .unwrap()
            .sol_paid
    };
    for (u, lamports) in [(&a, split), (&b, MINIMUM - split)] {
        run(
            &mut vm,
            u,
            k.instruction(Subscribe { lamports }, Some(u.pubkey()))
                .unwrap(),
        );
    }
    vm.warp_to_slot(FUNDING_END);
    run(
        &mut vm,
        &a,
        k.instruction(Deploy { round: 7 }, None).unwrap(),
    );
    let pool = MINIMUM - vault(&vm, &k).spent;
    vm.warp_to_slot(MINING_END - 1);
    assert!(send(&mut vm, &a, claim(&a)).is_err());
    vm.warp_to_slot(MINING_END);
    run(&mut vm, &b, sdk::checkpoint(b.pubkey(), k.signer, 7));
    assert_ne!(read::<Miner>(&vm, miner_pda(k.signer).0).checkpoint_id, 7);
    assert!(send(&mut vm, &b, k.instruction(Settle, None).unwrap()).is_err());
    assert!(send(&mut vm, &a, collect(&a)).is_err());

    let mut wrong = claim(&a);
    wrong.accounts[4].pubkey = k.receipt(b.pubkey());
    assert!(send(&mut vm, &a, wrong).is_err());
    let mut unsigned = claim(&a);
    unsigned.accounts[3].is_signer = false;
    assert!(send(&mut vm, &b, unsigned).is_err());
    assert_eq!(vault(&vm, &k).refunds_paid, 0);
    for (u, start, end) in [(&b, split, MINIMUM), (&a, 0, split)] {
        run(&mut vm, u, claim(u));
        assert_eq!(
            paid(&vm, u),
            provisional_allocation(start, end, MINIMUM, pool).unwrap()
        );
        assert!(send(&mut vm, u, claim(u)).is_err());
    }
    let paid_b = paid(&vm, &b);
    let balance = vm.get_balance(&k.signer).unwrap();
    assert_eq!(balance + vault(&vm, &k).refunds_paid, rent + pool);
    assert!(balance - rent <= 1);
    assert_eq!(vault(&vm, &k).status, Status::Open);

    // A delayed global reset followed by a real ORE checkpoint.
    let mut board = read::<Board>(&vm, BOARD_ADDRESS);
    board.start_slot = MINING_END;
    board.end_slot = MINING_END + 50;
    set_ore(&mut vm, BOARD_ADDRESS, board);
    finish_round(&mut vm, &k, &b, 1_000);
    let recovered = vm.get_balance(&k.signer).unwrap() - balance;
    assert!(recovered > 0);
    let final_pool = pool + recovered;
    run(&mut vm, &a, claim(&a));
    assert_eq!(
        paid(&vm, &a),
        provisional_allocation(0, split, MINIMUM, final_pool).unwrap()
    );
    run(&mut vm, &b, k.instruction(Settle, None).unwrap());
    assert_eq!(vault(&vm, &k).refund_pool, final_pool);
    // A holder without a share ATA can collect SOL now and shares later.
    let pre = vm.get_balance(&k.signer).unwrap();
    assert!(send(&mut vm, &b, collect(&b)).is_err());
    assert_eq!(paid(&vm, &b), paid_b);
    run(&mut vm, &b, claim(&b));
    assert_eq!(
        pre - vm.get_balance(&k.signer).unwrap(),
        allocation(split, MINIMUM, MINIMUM, final_pool).unwrap() - paid_b
    );
    assert!(send(&mut vm, &b, claim(&b)).is_err());
    for u in [&a, &b] {
        atas(&mut vm, &k, u);
        run(&mut vm, u, collect(u));
        assert!(send(&mut vm, u, claim(u)).is_err());
    }
    assert_eq!(vm.get_balance(&k.signer).unwrap(), rent);
    assert_eq!(vault(&vm, &k).refunds_paid, final_pool);
    assert_eq!(
        shares(&vm, &k, a.pubkey()) + shares(&vm, &k, b.pubkey()),
        900
    );
}

#[test]
#[ignore = "requires SBF builds"]
fn full_capacity_mixed_refunds_conserve_every_unit() {
    use uore::state::{MAX_SUBSCRIBERS, MIN_SUBSCRIPTION};
    let (mut vm, k, sponsor) = setup();
    let rent = vm.get_balance(&k.signer).unwrap();
    let subscribe = |u: &Keypair, lamports| {
        k.instruction(Subscribe { lamports }, Some(u.pubkey()))
            .unwrap()
    };
    let mut users = Vec::new();
    for i in 0..MAX_SUBSCRIBERS {
        let user = Keypair::new();
        vm.airdrop(&user.pubkey(), 80_000_000).unwrap();
        run(
            &mut vm,
            &user,
            subscribe(&user, MIN_SUBSCRIPTION + u64::from(i)),
        );
        users.push(user);
    }
    assert!(send(&mut vm, &sponsor, subscribe(&sponsor, MIN_SUBSCRIPTION)).is_err());
    vm.warp_to_slot(FUNDING_END);
    run(
        &mut vm,
        &sponsor,
        k.instruction(Deploy { round: 7 }, None).unwrap(),
    );
    finish_round(&mut vm, &k, &sponsor, 1_000_003);
    vm.warp_to_slot(MINING_END);
    let gross = vm.get_balance(&k.signer).unwrap() - rent;
    for u in users.iter().step_by(2) {
        run(
            &mut vm,
            u,
            k.instruction(ClaimSol, Some(u.pubkey())).unwrap(),
        );
    }
    run(&mut vm, &sponsor, k.instruction(Settle, None).unwrap());
    assert_eq!(vault(&vm, &k).refund_pool, gross);
    let mut collected = 0;
    for u in users.iter().rev() {
        atas(&mut vm, &k, u);
        run(
            &mut vm,
            u,
            k.instruction(Collect, Some(u.pubkey())).unwrap(),
        );
        collected += shares(&vm, &k, u.pubkey());
        assert!(vm.get_account(&k.receipt(u.pubkey())).is_none());
    }
    assert_eq!(collected, vault(&vm, &k).initial_supply);
    assert_eq!(shares(&vm, &k, k.signer), 0);
    assert_eq!(vault(&vm, &k).refunds_paid, gross);
    assert_eq!(vm.get_balance(&k.signer).unwrap(), rent);
}
