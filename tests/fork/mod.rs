//! Read-only account fork. All transactions are signed with disposable keys
//! inside LiteSVM, including the deployment that creates the local miner.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use solana_program::{clock::Clock, pubkey};
mod continuous;
mod raydium;
mod reset;
use raydium::{Pool, CONFIG, CPMM, FEE};

fn fork(binary: &str, reset: bool) -> (LiteSVM, u64) {
    let file = std::fs::read(std::env::var("FORK_JSON").expect("use a fork test script")).unwrap();
    let response: serde_json::Value = serde_json::from_slice(&file).unwrap();
    let result = &response["result"];
    let values = result["value"]
        .as_array()
        .expect("missing getMultipleAccounts response");
    // The original 11-account captures can still replay the LP test.
    assert!(
        values.len() == 18 || (!reset && values.len() == 11),
        "use a fresh fork capture"
    );
    let slot = result["context"]["slot"].as_u64().unwrap();
    println!("mainnet slot={slot}");
    let account = |n: usize| {
        let v = &values[n];
        Account {
            data: STANDARD.decode(v["data"][0].as_str().unwrap()).unwrap(),
            lamports: v["lamports"].as_u64().unwrap(),
            owner: v["owner"].as_str().unwrap().parse().unwrap(),
            executable: v["executable"].as_bool().unwrap(),
            rent_epoch: v["rentEpoch"].as_u64().unwrap(),
        }
    };
    let mut vm = LiteSVM::new();
    let loader = pubkey!("BPFLoaderUpgradeab1e11111111111111111111111");
    let mut programs = vec![(4, ore_api::ID)];
    if reset {
        programs.extend([(11, entropy_api::ID), (13, ore_mint_api::ID)]);
    } else {
        programs.push((0, CPMM));
    }
    for (idx, key) in programs {
        let p = account(idx);
        let d = account(idx + 1);
        assert_eq!((p.owner, d.owner), (loader, loader));
        assert!(p.executable && !d.executable);
        assert_eq!(&p.data[..4], &2u32.to_le_bytes());
        assert_eq!(
            &p.data[4..],
            Pubkey::find_program_address(&[key.as_ref()], &loader)
                .0
                .as_ref()
        );
        assert_eq!(&d.data[..4], &3u32.to_le_bytes());
        let deploy_slot = u64::from_le_bytes(d.data[4..12].try_into().unwrap());
        println!("program={key} deploy_slot={deploy_slot}");
        vm.add_program(key, &d.data[45..]).unwrap();
    }
    let mut accounts = vec![
        (6, MINT_ADDRESS, spl_token::ID),
        (7, TREASURY_ADDRESS, ore_api::ID),
        (8, treasury_tokens_address(), spl_token::ID),
        (9, BOARD_ADDRESS, ore_api::ID),
        (10, CONFIG_ADDRESS, ore_api::ID),
    ];
    if reset {
        accounts.extend([
            (15, VAR_ADDRESS, entropy_api::ID),
            (16, ore_mint_api::state::authority_pda().0, ore_mint_api::ID),
            (
                17,
                ADMIN_FEE_COLLECTOR,
                solana_system_interface::program::ID,
            ),
        ]);
    } else {
        accounts.extend([(2, CONFIG, CPMM), (3, FEE, spl_token::ID)]);
    }
    for (idx, key, owner) in accounts {
        let a = account(idx);
        assert_eq!(a.owner, owner);
        vm.set_account(key, a).unwrap();
    }
    vm.add_program_from_file(PROGRAM, binary).unwrap();
    (vm, slot)
}

fn launch(vm: &mut LiteSVM, k: &Addresses, lp: &Keypair) {
    // Fit one synthetic winning round into the fixture's absolute slot window.
    let mut board = read::<Board>(vm, BOARD_ADDRESS);
    board.start_slot = FUNDING_END;
    board.end_slot = FUNDING_END + 50;
    let round = board.round_id;
    set_ore(vm, BOARD_ADDRESS, board);
    set_ore(
        vm,
        round_pda(round).0,
        Round {
            id: round,
            closes_at: 300_000,
            ..Round::zeroed()
        },
    );
    let wallet = Some(lp.pubkey());
    vm.warp_to_slot(1);
    run(vm, lp, k.instruction(Initialize, wallet).unwrap());
    run(
        vm,
        lp,
        k.instruction(Subscribe { lamports: MINIMUM }, wallet)
            .unwrap(),
    );
    vm.warp_to_slot(FUNDING_END);
    run(vm, lp, k.instruction(Deploy { round }, None).unwrap());
    finish_round(vm, k, lp, 100 * ONE_ORE);
    vm.warp_to_slot(MINING_END);
    run(vm, lp, k.instruction(Settle, None).unwrap());
    atas(vm, k, lp);
    run(vm, lp, k.instruction(Collect, wallet).unwrap());
    assert_eq!(supply(vm, k), 90 * ONE_ORE);
    assert_eq!(shares(vm, k, lp.pubkey()), 90 * ONE_ORE);
}

#[test]
#[ignore = "requires a captured mainnet bank and a matching SBF build"]
fn classic_shares_in_raydium_cpmm() {
    let (mut vm, _) = fork(UORE_SO, false);
    let k = Addresses::new(PROGRAM);
    let lp = Keypair::new();
    let trader = Keypair::new();
    let owner = lp.pubkey();
    let buyer = trader.pubkey();
    for key in [owner, buyer] {
        vm.airdrop(&key, 5_000_000_000).unwrap();
    }
    launch(&mut vm, &k, &lp);
    atas(&mut vm, &k, &trader);
    let mut seed = token(&vm, k.ore(owner));
    seed.amount = 50 * ONE_ORE;
    set_token(&mut vm, k.ore(owner), seed);
    // A single holder can close an unpooled series at the same supply.
    let mut unpooled = vm.clone();
    run(
        &mut unpooled,
        &lp,
        k.instruction(exit(10_000, 90 * ONE_ORE, 90 * ONE_ORE), Some(owner))
            .unwrap(),
    );
    assert_eq!(vault(&unpooled, &k).status, Status::Closed);
    let p = Pool::new(k.mint);
    run(&mut vm, &lp, p.initialize(owner, 40 * ONE_ORE));
    let mut time = vm.get_sysvar::<Clock>();
    time.unix_timestamp += 10;
    vm.set_sysvar(&time);
    assert_eq!(p.reserves(&vm), [40 * ONE_ORE; 2]);
    let lp_account = p.lp_account(owner);
    let units = token(&vm, lp_account).amount;
    assert_eq!(units, 40 * ONE_ORE - 100);
    run(
        &mut vm,
        &lp,
        p.liquidity(owner, 5 * ONE_ORE, 5 * ONE_ORE, false),
    );
    assert_eq!(p.reserves(&vm), [45 * ONE_ORE; 2]);
    assert_eq!(token(&vm, lp_account).amount, units + 5 * ONE_ORE);
    println!(
        "initial reserves={:?} lp_units={}",
        p.reserves(&vm),
        token(&vm, lp_account).amount
    );

    // Model part of existing global unrefined ORE as held by an external
    // miner. Real ORE ClaimORE computes both the fee and the new factor.
    let before = read::<Treasury>(&vm, TREASURY_ADDRESS);
    let external = 10_000 * ONE_ORE;
    assert!(before.total_unrefined > external + 100 * ONE_ORE);
    set_ore(
        &mut vm,
        miner_pda(buyer).0,
        Miner {
            authority: buyer,
            rewards_factor: before.rewards_factor,
            ore_unrefined: external,
            lifetime_rewards_ore: external,
            ..Miner::zeroed()
        },
    );
    run(&mut vm, &trader, sdk::claim_ore(buyer, 10_000));
    assert_eq!(token(&vm, k.ore(buyer)).amount, external - external / 10);
    let treasury = read::<Treasury>(&vm, TREASURY_ADDRESS);
    assert_eq!(treasury.total_unrefined, before.total_unrefined - external);
    let miner = read::<Miner>(&vm, miner_pda(k.signer).0);
    let live =
        uore::accounting::Snapshot::read(MINING_END, &miner, &treasury, 90 * ONE_ORE).unwrap();
    let stale = vault(&vm, &k).last;
    assert!(live.backing > stale.backing);
    let mut no_sync = vm.clone();
    // Redemption must use live backing even while the recorded snapshot is stale.
    let q = live.quote(1_000).unwrap();
    let initial = token(&no_sync, k.ore(owner)).amount;
    run(
        &mut no_sync,
        &lp,
        k.instruction(exit(1_000, q.shares_in, q.ore_out), Some(owner))
            .unwrap(),
    );
    assert_eq!(token(&no_sync, k.ore(owner)).amount - initial, q.ore_out);
    assert!(q.ore_out > stale.quote(1_000).unwrap().ore_out);
    println!(
        "backing={} supply={} pre_sync_redeem={}",
        live.backing, live.supply, q.ore_out
    );

    let mut before_sync = vm.clone();
    let buy = p.swap(buyer, MINT_ADDRESS, ONE_ORE, ONE_ORE * 9 / 10);
    run(&mut before_sync, &trader, buy.clone());
    let reserves = p.reserves(&vm);
    let units = token(&vm, lp_account).amount;
    let original_mint = vm.get_account(&k.mint).unwrap();
    run(&mut vm, &trader, k.instruction(Sync, None).unwrap());
    assert_eq!(vault(&vm, &k).last, live);
    assert_eq!(supply(&vm, &k), live.supply);
    assert_eq!(shares(&vm, &k, owner), 45 * ONE_ORE);
    assert_eq!(p.reserves(&vm), reserves);
    assert_eq!(token(&vm, lp_account).amount, units);
    assert_eq!(vm.get_account(&k.mint).unwrap(), original_mint);
    println!(
        "estimated ORE per share={}",
        live.estimated_ore_per_share().unwrap()
    );

    // Repeating a matched deposit and withdrawal after a sync still uses
    // the raw reserve ratio, even when backing has increased.
    let mut top_up = vm.clone();
    run(
        &mut top_up,
        &lp,
        p.liquidity(owner, ONE_ORE, ONE_ORE, false),
    );
    assert_eq!(p.reserves(&top_up), [46 * ONE_ORE; 2]);
    run(&mut top_up, &lp, p.liquidity(owner, ONE_ORE, ONE_ORE, true));
    assert_eq!(p.reserves(&top_up), reserves);
    assert_eq!(token(&top_up, lp_account).amount, units);

    // Isolate the minimum liquidity lock from trading fees or other holders.
    let mut unwind = vm.clone();
    run(&mut unwind, &lp, p.liquidity(owner, units, 1, true));
    assert_eq!(token(&unwind, lp_account).amount, 0);
    let locked = p.reserves(&unwind);
    assert_eq!(locked, [100, 100]);
    assert_eq!(shares(&unwind, &k, owner), live.supply - locked[0]);
    let full = k
        .instruction(exit(10_000, live.supply, 1), Some(owner))
        .unwrap();
    let rejected = send(&mut unwind, &lp, full).unwrap_err();
    assert_eq!(
        rejected.err,
        solana_sdk::transaction::TransactionError::InstructionError(
            0,
            solana_program::instruction::InstructionError::InsufficientFunds
        )
    );
    assert_eq!(vault(&unwind, &k).status, Status::Active);
    // The pool holds a few base units. In this fixture the sole LP can
    // still redeem all of their own shares in successive partial exits.
    for _ in 0..4 {
        let balance = shares(&unwind, &k, owner);
        if balance == 0 {
            break;
        }
        let last = vault(&unwind, &k).last;
        let bps =
            (u128::from(balance) * u128::from(DENOMINATOR_BPS) / u128::from(last.supply)) as u16;
        let q = last.quote(bps).unwrap();
        let before = token(&unwind, k.ore(owner)).amount;
        run(
            &mut unwind,
            &lp,
            k.instruction(exit(bps, balance, q.ore_out), Some(owner))
                .unwrap(),
        );
        assert_eq!(token(&unwind, k.ore(owner)).amount - before, q.ore_out);
    }
    assert_eq!(shares(&unwind, &k, owner), 0);
    assert_eq!(supply(&unwind, &k), locked[0]);
    assert_eq!(p.reserves(&unwind), locked);
    assert_eq!(vault(&unwind, &k).status, Status::Active);
    println!("Remaining pool reserves={locked:?} holder_shares=0");

    // Both legs of a swap, a buyer's direct redemption, then an LP withdrawal.
    let mut blocked = vm.clone();
    assert!(send(
        &mut blocked,
        &trader,
        p.swap(buyer, MINT_ADDRESS, ONE_ORE, 2 * ONE_ORE)
    )
    .is_err());
    assert_eq!(p.reserves(&blocked), reserves);
    run(&mut vm, &trader, buy);
    let bought = shares(&vm, &k, buyer);
    assert_eq!(bought, shares(&before_sync, &k, buyer));
    assert_eq!(p.reserves(&vm), p.reserves(&before_sync));
    assert_eq!(
        p.reserves(&vm),
        [reserves[0] - bought, reserves[1] + ONE_ORE]
    );
    let sold = ONE_ORE / 4;
    let ore_before = token(&vm, k.ore(buyer)).amount;
    run(&mut vm, &trader, p.swap(buyer, k.mint, sold, ONE_ORE / 5));
    let received = token(&vm, k.ore(buyer)).amount - ore_before;
    assert_eq!(
        p.reserves(&vm),
        [
            reserves[0] - bought + sold,
            reserves[1] + ONE_ORE - received
        ]
    );
    assert_eq!(read::<Miner>(&vm, miner_pda(k.signer).0), miner);
    let quote = live.quote(50).unwrap();
    let pre = p.reserves(&vm);
    run(
        &mut vm,
        &trader,
        k.instruction(exit(50, quote.shares_in, quote.ore_out), Some(buyer))
            .unwrap(),
    );
    assert_eq!(shares(&vm, &k, buyer), bought - sold - quote.shares_in);
    assert_eq!(
        token(&vm, k.ore(buyer)).amount,
        ore_before + received + quote.ore_out
    );
    assert_eq!(p.reserves(&vm), pre);
    println!(
        "bought={bought} sold={sold} ore_received={received} redeemed={} paid={}",
        quote.shares_in, quote.ore_out
    );

    let prior = [shares(&vm, &k, owner), token(&vm, k.ore(owner)).amount];
    run(&mut vm, &lp, p.liquidity(owner, units, 1, true));
    let payout = [
        shares(&vm, &k, owner) - prior[0],
        token(&vm, k.ore(owner)).amount - prior[1],
    ];
    let residual = p.reserves(&vm);
    assert_eq!(token(&vm, lp_account).amount, 0);
    assert_eq!(pre, [payout[0] + residual[0], payout[1] + residual[1]]);
    assert!(payout.iter().all(|n| *n > 40 * ONE_ORE));
    assert_eq!(
        supply(&vm, &k),
        shares(&vm, &k, owner) + shares(&vm, &k, buyer) + residual[0]
    );
    println!("withdrawal={payout:?} post_trade_residual={residual:?}");
}
