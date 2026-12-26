//! Three successive ORE resets on one fork. The first is a funding round.
//! The next two deploy the same uORE miner and issue into the same mint.
use super::reset::{open_round, reset_round, reveal};
use super::*;
use solana_program::keccak;
use uore::{
    continuous::{Batch, Phase, Pool},
    instruction::Action,
};

fn pool(vm: &LiteSVM, k: &Addresses) -> Pool {
    Pool::try_from_slice(&vm.get_account(&k.vault).unwrap().data).unwrap()
}

fn batch(vm: &LiteSVM, k: &Addresses, id: u64) -> Batch {
    Batch::try_from_slice(&vm.get_account(&k.batch(id)).unwrap().data).unwrap()
}

fn mint_supply(vm: &LiteSVM, k: &Addresses) -> u64 {
    let mint = spl_token::state::Mint::unpack(&vm.get_account(&k.mint).unwrap().data).unwrap();
    assert_ne!(k.issuer, k.signer);
    assert_eq!(mint.mint_authority, Some(k.issuer).into());
    assert!(mint.freeze_authority.is_none());
    mint.supply
}

fn next_round(
    vm: &mut LiteSVM,
    k: &Addresses,
    caller: &Keypair,
    board: Board,
    seed: [u8; 32],
) -> Board {
    reveal(vm, caller, board.end_slot, seed);
    let at = board.end_slot
        + read::<Config>(vm, CONFIG_ADDRESS)
            .protocol
            .intermission_slots;
    reset_round(vm, caller, k, board, at);
    run(
        vm,
        caller,
        sdk::checkpoint(caller.pubkey(), caller.pubkey(), board.round_id),
    );
    vm.warp_to_slot(at + 1);
    run(
        vm,
        caller,
        sdk::deploy(
            caller.pubkey(),
            caller.pubkey(),
            100,
            board.round_id + 1,
            [true; 25],
        ),
    );
    read(vm, BOARD_ADDRESS)
}

fn request(bps: u16) -> Action {
    Redeem(Redemption {
        bps,
        max_shares_in: u64::MAX,
        min_ore_out: 1,
        expiry_slot: u64::MAX,
    })
}

// Run these checks at a valid, still-unsettled checkpoint. A successful
// issuance on the unmodified fork provides the positive control.
fn check_issuance_guards(vm: &LiteSVM, k: &Addresses, caller: &Keypair, round: u64) {
    let final_ix = k.instruction(FinalizeRound { round }, None).unwrap();
    let authority = final_ix.accounts.last().unwrap();
    assert_eq!(authority.pubkey, k.issuer);
    assert!(!authority.is_signer && !authority.is_writable);
    for action in [
        MineRound { round },
        RecordCheckpoint { round },
        Sync,
        request(100),
        CollectRound { round },
        ClaimRoundSol { round },
    ] {
        let ix = k.instruction(action, Some(caller.pubkey())).unwrap();
        assert!(ix.accounts.iter().all(|meta| meta.pubkey != k.issuer));
    }
    let reject = |mut fork: LiteSVM, ix, expected: uore::Error| {
        let keys = [
            k.vault,
            k.signer,
            k.mint,
            k.batch(round),
            k.shares(k.signer),
        ];
        let before = keys.map(|id| fork.get_account(&id));
        let failure = send(&mut fork, caller, ix).unwrap_err();
        assert_eq!(
            failure.err,
            solana_sdk::transaction::TransactionError::InstructionError(
                0,
                solana_program::instruction::InstructionError::Custom(expected as u32)
            )
        );
        assert_eq!(before, keys.map(|id| fork.get_account(&id)));
    };
    for (index, key) in [(8, k.shares(caller.pubkey())), (10, caller.pubkey())] {
        let mut changed = final_ix.clone();
        changed.accounts[index].pubkey = key;
        reject(vm.clone(), changed, uore::Error::InvalidAccount);
    }
    for (mint_authority, freeze_authority) in [
        (Some(k.signer), None),
        (None, None),
        (Some(k.issuer), Some(caller.pubkey())),
    ] {
        let mut fork = vm.clone();
        let mut mint =
            spl_token::state::Mint::unpack(&fork.get_account(&k.mint).unwrap().data).unwrap();
        mint.mint_authority = mint_authority.into();
        mint.freeze_authority = freeze_authority.into();
        set_token(&mut fork, k.mint, mint);
        reject(fork, final_ix.clone(), uore::Error::InvalidAccount);
    }
    reject(
        vm.clone(),
        k.instruction(Settle, None).unwrap(),
        uore::Error::WrongBuild,
    );
}

#[test]
#[ignore = "requires scripts/test-continuous.sh"]
fn successive_issuance_and_live_exits() {
    let (mut vm, slot) = fork("target/continuous/uore.so", true);
    let k = Addresses::new(PROGRAM);
    let alice = Keypair::new();
    let bob = Keypair::new();
    let crank = Keypair::new();
    for u in [&alice, &bob, &crank] {
        vm.airdrop(&u.pubkey(), 5_000_000_000).unwrap();
    }
    let ix = |act| k.instruction(act, None).unwrap();
    let signed = |act, u: &Keypair| k.instruction(act, Some(u.pubkey())).unwrap();
    let deposit = |round, lamports, u: &Keypair| signed(FundRound { round, lamports }, u);
    let checkpoint = |round| sdk::checkpoint(crank.pubkey(), k.signer, round);
    vm.warp_to_slot(1);
    run(&mut vm, &alice, signed(InitializePool, &alice));
    let rent = vm.get_balance(&k.signer).unwrap();
    for u in [&alice, &bob] {
        atas(&mut vm, &k, u);
    }
    vm.warp_to_slot(slot);
    let seed2 = [47; 32];
    let seed1 = keccak::hash(&seed2).to_bytes();
    let seed0 = keccak::hash(&seed1).to_bytes();
    let initial = open_round(&mut vm, &crank, slot, seed0);
    let one = initial.round_id + 1;
    let two = one + 1;
    run(&mut vm, &alice, deposit(one, MINIMUM, &alice));
    assert!(send(&mut vm, &alice, deposit(one, MINIMUM, &alice)).is_err());
    assert!(send(&mut vm, &bob, deposit(two, MINIMUM, &bob)).is_err());
    let first = next_round(&mut vm, &k, &crank, initial, seed0);
    assert!(send(&mut vm, &bob, deposit(one, MINIMUM, &bob)).is_err());
    let mut skipped = vm.clone();
    skipped.warp_to_slot(first.end_slot);
    run(&mut skipped, &crank, ix(ExpireRound { round: one }));
    run(
        &mut skipped,
        &alice,
        signed(CollectRound { round: one }, &alice),
    );
    assert_eq!(batch(&skipped, &k, one).refunds_paid, MINIMUM);
    assert_eq!(mint_supply(&skipped, &k), 0);
    run(&mut vm, &crank, ix(MineRound { round: one }));
    assert_eq!(vm.get_balance(&k.signer).unwrap(), rent);
    // Funding the successor does not change either the signer's SOL or
    // the first batch's refund balance. The same wallet may join both.
    let escrow = vm.get_balance(&k.batch(one));
    run(&mut vm, &bob, deposit(two, 30_000_000, &bob));
    run(&mut vm, &alice, deposit(two, 70_000_000, &alice));
    assert_eq!(escrow, vm.get_balance(&k.batch(one)));
    assert_eq!(mint_supply(&vm, &k), 0);
    run(&mut vm, &crank, checkpoint(one)); // ORE success without progress
    assert!(send(&mut vm, &crank, ix(FinalizeRound { round: one })).is_err());
    run(
        &mut vm,
        &alice,
        signed(ClaimRoundSol { round: one }, &alice),
    );
    assert!(send(
        &mut vm,
        &alice,
        signed(ClaimRoundSol { round: one }, &alice)
    )
    .is_err());
    let second = next_round(&mut vm, &k, &crank, first, seed1);
    run(&mut vm, &crank, checkpoint(one));
    assert!(send(&mut vm, &crank, ix(MineRound { round: two })).is_err());
    check_issuance_guards(&vm, &k, &alice, one);
    run(&mut vm, &crank, ix(FinalizeRound { round: one }));
    let issued = mint_supply(&vm, &k);
    assert!(issued > 0);
    assert_eq!(issued, pool(&vm, &k).last.backing);
    assert!(send(&mut vm, &crank, ix(FinalizeRound { round: one })).is_err());
    run(&mut vm, &crank, ix(MineRound { round: two }));
    run(&mut vm, &alice, signed(CollectRound { round: one }, &alice));
    let b1 = batch(&vm, &k, one);
    assert_eq!(b1.refunds_paid, b1.refunds().unwrap());
    assert_eq!(shares(&vm, &k, alice.pubkey()), issued);
    run(&mut vm, &alice, signed(CloseRound { round: one }, &alice));
    assert!(vm.get_account(&k.batch(one)).is_none());
    // The next round is pending. A transfer and a real partial ORE exit
    // consume only the existing position. A full clean exit is legal too.
    let mut empty = vm.clone();
    run(&mut empty, &alice, signed(request(10_000), &alice));
    assert_eq!(pool(&empty, &k).status, Status::Open);
    assert_eq!(mint_supply(&empty, &k), 0);
    next_round(&mut empty, &k, &crank, second, seed2);
    run(&mut empty, &crank, checkpoint(two));
    run(&mut empty, &crank, ix(FinalizeRound { round: two }));
    assert_eq!(mint_supply(&empty, &k), pool(&empty, &k).last.backing);
    assert!(mint_supply(&empty, &k) > 0);
    // A direct wallet burn leaves the old backing in the miner. A new
    // batch cannot appropriate it, but can still recover its available SOL.
    let mut orphan = vm.clone();
    run(
        &mut orphan,
        &alice,
        spl_token::instruction::burn_checked(
            &spl_token::ID,
            &k.shares(alice.pubkey()),
            &k.mint,
            &alice.pubkey(),
            &[],
            issued,
            TOKEN_DECIMALS,
        )
        .unwrap(),
    );
    run(&mut orphan, &crank, ix(Sync));
    assert_eq!(pool(&orphan, &k).status, Status::Orphaned);
    next_round(&mut orphan, &k, &crank, second, seed2);
    run(&mut orphan, &crank, checkpoint(two));
    run(&mut orphan, &crank, ix(RecordCheckpoint { round: two }));
    assert!(send(&mut orphan, &crank, ix(FinalizeRound { round: two })).is_err());
    assert_eq!(mint_supply(&orphan, &k), 0);
    for u in [&bob, &alice] {
        run(&mut orphan, u, signed(ClaimRoundSol { round: two }, u));
    }
    let blocked = batch(&orphan, &k, two);
    assert_eq!(blocked.refunds_paid, blocked.refunds().unwrap());
    run(
        &mut vm,
        &alice,
        spl_token::instruction::transfer_checked(
            &spl_token::ID,
            &k.shares(alice.pubkey()),
            &k.mint,
            &k.shares(bob.pubkey()),
            &alice.pubkey(),
            &[],
            issued / 2,
            TOKEN_DECIMALS,
        )
        .unwrap(),
    );
    run(&mut vm, &bob, signed(request(2_500), &bob));
    let remaining = pool(&vm, &k).last;
    assert!(remaining.unrefined < b1.won);
    run(&mut vm, &crank, ix(Sync));
    assert_eq!(pool(&vm, &k).last, remaining);
    // Expired checkpoint yields zero new shares even with old backing.
    let mut expired = vm.clone();
    let _ = next_round(&mut expired, &k, &crank, second, seed2);
    let deadline = read::<Round>(&expired, round_pda(two).0).closes_at;
    expired.warp_to_slot(deadline);
    run(&mut expired, &crank, checkpoint(two));
    run(&mut expired, &crank, ix(FinalizeRound { round: two }));
    assert_eq!(mint_supply(&expired, &k), remaining.supply);
    assert_eq!(batch(&expired, &k, two).issued, 0);
    // Bob pairs shares with part of his actual redemption proceeds. Keep
    // the LP open through a checkpoint, fee distributions and issuance.
    let cpmm = raydium::Pool::new(k.mint);
    let owner = bob.pubkey();
    let each = token(&vm, k.ore(owner)).amount.min(shares(&vm, &k, owner)) / 2;
    run(&mut vm, &bob, cpmm.initialize(owner, each));
    let units = token(&vm, cpmm.lp_account(owner)).amount;
    assert_eq!(units, each - 100);
    assert_eq!(cpmm.reserves(&vm), [each; 2]);
    let mut time = vm.get_sysvar::<Clock>();
    time.unix_timestamp += 10;
    vm.set_sysvar(&time);
    // If the LP pulls out and everyone else redeems, can the next award
    // still be admitted against only minimum locked liquidity?
    let mut dust = vm.clone();
    run(&mut dust, &bob, cpmm.liquidity(owner, units, 1, true));
    let locked_shares = cpmm.reserves(&dust)[0];
    assert_eq!(locked_shares, 100);
    let transfer = spl_token::instruction::transfer_checked(
        &spl_token::ID,
        &k.shares(owner),
        &k.mint,
        &k.shares(alice.pubkey()),
        &owner,
        &[],
        shares(&dust, &k, owner),
        TOKEN_DECIMALS,
    )
    .unwrap();
    run(&mut dust, &bob, transfer);
    for _ in 0..5 {
        let balance = shares(&dust, &k, alice.pubkey());
        if balance == 0 {
            break;
        }
        let supply = mint_supply(&dust, &k);
        assert_eq!(supply, balance + locked_shares);
        let bps = u128::from(balance) * 10_000 / u128::from(supply);
        run(&mut dust, &alice, signed(request(bps as u16), &alice));
    }
    assert_eq!(mint_supply(&dust, &k), locked_shares);
    assert_eq!(shares(&dust, &k, alice.pubkey()), 0);
    let dust_backing = pool(&dust, &k).last.backing;
    assert!(dust_backing > 0);
    next_round(&mut dust, &k, &crank, second, seed2);
    run(&mut dust, &crank, checkpoint(two));
    run(&mut dust, &crank, ix(FinalizeRound { round: two }));
    let added = batch(&dust, &k, two).issued;
    assert!(added > 0);
    assert_eq!(mint_supply(&dust, &k), added + locked_shares);
    assert_eq!(cpmm.reserves(&dust), [100; 2]);
    assert_eq!(pool(&dust, &k).status, Status::Active);
    println!("LP-only backing={dust_backing} shares={locked_shares} next issuance={added}");
    // Allocate a fraction of the captured external unrefined balance to a
    // disposable miner. ORE computes the two real fee distributions.
    let outside = Keypair::new();
    vm.airdrop(&outside.pubkey(), 1_000_000_000).unwrap();
    atas(&mut vm, &k, &outside);
    let treasury = read::<Treasury>(&vm, TREASURY_ADDRESS);
    let external = 100 * ONE_ORE;
    assert!(treasury.total_unrefined > external + remaining.unrefined);
    set_ore(
        &mut vm,
        miner_pda(outside.pubkey()).0,
        Miner {
            authority: outside.pubkey(),
            rewards_factor: treasury.rewards_factor,
            ore_unrefined: external,
            lifetime_rewards_ore: external,
            ..Miner::zeroed()
        },
    );
    run(&mut vm, &outside, sdk::claim_ore(outside.pubkey(), 5000));
    // Normal external checkpoint. Settlement is permissionless and must
    // precede any action that would distribute the new mining proceeds.
    let _ = next_round(&mut vm, &k, &crank, second, seed2);
    run(&mut vm, &crank, checkpoint(two));
    let pre = pool(&vm, &k);
    assert!(read::<Miner>(&vm, miner_pda(k.signer).0).ore_refined > remaining.refined);
    for action in [ix(Sync), signed(request(1_000), &alice)] {
        let failed = send(&mut vm, &alice, action).unwrap_err();
        assert_eq!(
            failed.err,
            solana_sdk::transaction::TransactionError::InstructionError(
                0,
                solana_program::instruction::InstructionError::Custom(
                    uore::Error::FinalizeRequired as u32
                )
            )
        );
    }
    assert_eq!(pool(&vm, &k), pre);
    run(&mut vm, &crank, ix(RecordCheckpoint { round: two }));
    let saved = batch(&vm, &k, two);
    assert_eq!(saved.phase, Phase::Checkpointed);
    assert_eq!(
        saved.won,
        read::<Miner>(&vm, miner_pda(k.signer).0).ore_unrefined - remaining.unrefined
    );
    run(&mut vm, &crank, ix(RecordCheckpoint { round: two }));
    assert_eq!(saved, batch(&vm, &k, two));
    assert_eq!(vm.get_balance(&k.signer).unwrap(), rent);
    run(&mut vm, &bob, signed(ClaimRoundSol { round: two }, &bob));
    assert_eq!(mint_supply(&vm, &k), remaining.supply);
    run(&mut vm, &outside, sdk::claim_ore(outside.pubkey(), 10_000));
    // An external swap is possible while direct vault exits are gated.
    // Replay the same trade after finalization and compare exact outputs.
    let buy = cpmm.swap(owner, MINT_ADDRESS, each / 10, 1);
    let mut before_issue = vm.clone();
    run(&mut before_issue, &bob, buy.clone());
    let bought = shares(&before_issue, &k, owner) - shares(&vm, &k, owner);
    assert!(bought > 0);
    // Compute incumbent value with the upstream claim code, independently
    // of the wrapper quote and snapshot, at the actual admission factor.
    let mut old = read::<Miner>(&vm, miner_pda(k.signer).0);
    old.ore_unrefined = remaining.unrefined;
    let mut t = read::<Treasury>(&vm, TREASURY_ADDRESS);
    t.total_unrefined -= saved.won;
    let (old_net, _) = old.claim_ore(&vm.get_sysvar::<Clock>(), &mut t, 10_000);
    assert!(old_net > remaining.backing);
    check_issuance_guards(&vm, &k, &alice, two);
    run(&mut vm, &crank, ix(FinalizeRound { round: two }));
    let b2 = batch(&vm, &k, two);
    assert!(b2.issued > 0);
    assert_eq!(b2.issued + remaining.supply, mint_supply(&vm, &k));
    let last = pool(&vm, &k).last;
    let lhs = u128::from(last.backing) * u128::from(remaining.supply);
    let rhs = u128::from(old_net) * u128::from(last.supply);
    assert!(lhs >= rhs && lhs - rhs < u128::from(old_net));
    let escrowed = shares(&vm, &k, k.signer);
    assert_eq!(escrowed, b2.issued);
    run(&mut vm, &crank, ix(Sync));
    run(&mut vm, &crank, ix(Sync));
    assert_eq!(mint_supply(&vm, &k), last.supply);
    assert_eq!(cpmm.reserves(&vm), [each; 2]);
    assert_eq!(token(&vm, cpmm.lp_account(owner)).amount, units);
    let mut after_issue = vm.clone();
    run(&mut after_issue, &bob, buy);
    assert_eq!(cpmm.reserves(&after_issue), cpmm.reserves(&before_issue));
    assert_eq!(
        shares(&after_issue, &k, owner) - shares(&vm, &k, owner),
        bought
    );
    // Unwind the branch without trades to isolate Raydium's minimum lock.
    run(&mut vm, &bob, cpmm.liquidity(owner, units, 1, true));
    assert_eq!(token(&vm, cpmm.lp_account(owner)).amount, 0);
    let locked = cpmm.reserves(&vm);
    assert_eq!(locked, [100; 2]);
    println!("LP each={each} units={units} bought={bought} locked={locked:?}");
    let old_bob = shares(&vm, &k, bob.pubkey());
    for u in [&alice, &bob] {
        run(&mut vm, u, signed(CollectRound { round: two }, u));
    }
    let final_batch = batch(&vm, &k, two);
    assert_eq!(
        shares(&vm, &k, bob.pubkey()) - old_bob,
        (b2.issued * 3) / 10
    );
    assert_eq!(final_batch.refunds_paid, final_batch.refunds().unwrap());
    assert_eq!(final_batch.distributed, b2.issued);
    assert_eq!(shares(&vm, &k, k.signer), 0);
    assert_eq!(
        shares(&vm, &k, alice.pubkey()) + shares(&vm, &k, bob.pubkey()) + locked[0],
        last.supply
    );
    run(&mut vm, &bob, signed(CloseRound { round: two }, &bob));
    run(&mut vm, &alice, signed(request(1_000), &alice));
    assert_eq!(cpmm.reserves(&vm), locked);
    println!(
        "first issued={issued} remaining={} won={} new shares={} total={} backing={}",
        remaining.supply, b2.won, b2.issued, last.supply, last.backing
    );
}
