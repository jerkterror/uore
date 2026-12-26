//! Disposable local bank. Load public programs and accounts, then set an
//! artificial mining schedule. Exercise a native reset with local Entropy
//! inputs, then branch into controlled awards and refining-factor movements.
#[path = "fork/native_reset.rs"]
mod native_reset;
use anchor_lang::{AccountDeserialize, InstructionData, ToAccountMetas};
use anchor_spl::token::{spl_token, ID as TOKEN};
use base64::{engine::general_purpose::STANDARD, Engine};
use bytemuck::{Pod, Zeroable};
use litesvm::LiteSVM;
use ore_api::{consts::*, sdk, state::*};
use solana_program::{clock::Clock, instruction::Instruction, program_pack::Pack, pubkey::Pubkey};
use solana_sdk::{
    account::Account,
    signature::{Keypair, Signer},
    transaction::Transaction,
};
use solana_system_interface::program::ID as SYSTEM;
use spl_associated_token_account_client::{
    address::get_associated_token_address as ata,
    instruction::create_associated_token_account as create,
};
use steel::{Discriminator, Numeric};
use uore_epoch::{
    accounts as a, client::*, instruction as ix, program_data, MiningEpoch, MiningReceipt,
    Protocol, ID, MIN_COMMITMENT, TERM,
};
fn instruction(keys: impl ToAccountMetas, args: impl InstructionData) -> Instruction {
    Instruction {
        program_id: ID,
        accounts: keys.to_account_metas(None),
        data: args.data(),
    }
}
fn decoded<T: AccountDeserialize>(vm: &LiteSVM, key: Pubkey) -> T {
    T::try_deserialize(&mut &vm.get_account(&key).unwrap().data[..]).unwrap()
}
fn balance(vm: &LiteSVM, key: Pubkey) -> u64 {
    spl_token::state::Account::unpack(&vm.get_account(&key).unwrap().data)
        .unwrap()
        .amount
}
fn supply(vm: &LiteSVM) -> u64 {
    let m =
        spl_token::state::Mint::unpack(&vm.get_account(&pda(&[b"mint"])).unwrap().data).unwrap();
    assert!(m.freeze_authority.is_none());
    assert_eq!(m.mint_authority.unwrap(), pda(&[b"mint_authority"]));
    m.supply
}
fn run(vm: &mut LiteSVM, key: &Keypair, i: Instruction, ok: bool) {
    vm.expire_blockhash();
    let tx = Transaction::new_signed_with_payer(
        &[i],
        Some(&key.pubkey()),
        &[key],
        vm.latest_blockhash(),
    );
    let result = vm.send_transaction(tx);
    if ok {
        let meta = result.unwrap_or_else(|e| panic!("{:?}\n{}", e.err, e.meta.pretty_logs()));
        for log in meta
            .logs
            .iter()
            .filter(|s| s.contains("Instruction: "))
            .take(1)
        {
            println!("{} {} CU", log, meta.compute_units_consumed);
        }
    } else {
        assert!(result.is_err(), "unexpectedly accepted");
    }
}
fn get<T: Pod>(vm: &LiteSVM, key: Pubkey) -> T {
    bytemuck::pod_read_unaligned(&vm.get_account(&key).unwrap().data[8..])
}
fn set<T: Pod + Discriminator>(vm: &mut LiteSVM, key: Pubkey, value: T) {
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
            ..Default::default()
        },
    )
    .unwrap()
}
fn time(vm: &mut LiteSVM, ts: i64) {
    let mut c = vm.get_sysvar::<Clock>();
    c.unix_timestamp = ts;
    vm.set_sysvar(&c);
}
fn board(vm: &mut LiteSVM, id: u64) {
    let mut b = get::<Board>(vm, BOARD_ADDRESS);
    b.round_id = id;
    b.start_slot = 1;
    b.end_slot = 200_000;
    set(vm, BOARD_ADDRESS, b);
    set(
        vm,
        round_pda(id).0,
        Round {
            id,
            closes_at: 300_000,
            ..Round::zeroed()
        },
    );
}
fn reset(vm: &mut LiteSVM, id: u64, reward: u64) {
    let mut round = get::<Round>(vm, round_pda(id).0);
    round.entropy = [1; 32];
    round.winner = SPLIT_ADDRESS;
    round.rewards[0] = reward;
    set(vm, round_pda(id).0, round);
    board(vm, id + 1);
}
fn gain(vm: &mut LiteSVM) {
    let mut t = get::<Treasury>(vm, TREASURY_ADDRESS);
    t.rewards_factor += Numeric::from_fraction(1, 8);
    t.total_refined += t.total_unrefined / 8 + 1;
    set(vm, TREASURY_ADDRESS, t);
}
fn fork() -> LiteSVM {
    let bytes = std::fs::read(std::env::var("FORK_JSON").unwrap()).unwrap();
    let bank: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let values = &bank["result"]["value"];
    let account = |idx: usize| {
        let v = &values[idx];
        Account {
            data: STANDARD.decode(v["data"][0].as_str().unwrap()).unwrap(),
            lamports: v["lamports"].as_u64().unwrap(),
            owner: v["owner"].as_str().unwrap().parse().unwrap(),
            executable: v["executable"].as_bool().unwrap(),
            rent_epoch: v["rentEpoch"].as_u64().unwrap(),
        }
    };
    let mut vm = LiteSVM::new();
    let ore = account(4);
    assert_eq!(
        &ore.data[4..],
        Pubkey::find_program_address(&[ore_api::ID.as_ref()], &ore.owner)
            .0
            .as_ref()
    );
    vm.set_account(program_data(ore_api::ID), account(5))
        .unwrap();
    vm.set_account(program_data(uore_epoch::ENTROPY), account(12))
        .unwrap();
    vm.add_program(ore_api::ID, &account(5).data[45..]).unwrap();
    vm.add_program(entropy_api::ID, &account(12).data[45..])
        .unwrap();
    vm.add_program(ore_mint_api::ID, &account(14).data[45..])
        .unwrap();
    vm.add_program_from_file(ID, "../../target/deploy/uore_epoch.so")
        .unwrap();
    for (n, key) in [
        (6, MINT_ADDRESS),
        (7, TREASURY_ADDRESS),
        (8, ata(&TREASURY_ADDRESS, &MINT_ADDRESS)),
        (9, BOARD_ADDRESS),
        (10, CONFIG_ADDRESS),
        (15, VAR_ADDRESS),
        (16, ore_mint_api::state::authority_pda().0),
        (17, ADMIN_FEE_COLLECTOR),
    ] {
        vm.set_account(key, account(n)).unwrap();
    }
    vm.warp_to_slot(1);
    vm
}
fn vault() -> a::Vault {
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
fn budget(id: u64) -> Pubkey {
    pda(&[b"epoch_sol", &id.to_le_bytes()])
}

#[test]
#[ignore = "requires FORK_JSON and SBF build"]
fn lifecycle() {
    let mut vm = fork();
    let alice = Keypair::new();
    let bob = Keypair::new();
    let user = alice.pubkey();
    let v = vault();
    let auth = v.authority;
    let principal = pda(&[b"principal"]);
    let permanent = pda(&[b"permanent"]);
    let permanent_authority = pda(&[b"permanent_authority"]);
    let ore_data = program_data(ore_api::ID);
    let entropy_data = program_data(uore_epoch::ENTROPY);
    let automation = automation_pda(auth).0;
    let genesis = get::<Board>(&vm, BOARD_ADDRESS).round_id;
    let shares = ata(&user, &v.mint);
    let destination = ata(&user, &MINT_ADDRESS);
    let temporary = ata(&auth, &MINT_ADDRESS);
    for key in [user, bob.pubkey(), auth] {
        vm.airdrop(&key, 10_000_000_000).unwrap();
    }
    let initialize = instruction(
        a::Initialize {
            permanent,
            permanent_authority,
            payer: user,
            protocol: v.protocol,
            board: BOARD_ADDRESS,
            issuer: v.issuer,
            mint: v.mint,
            principal_authority: pda(&[b"principal_authority"]),
            rebate_authority: pda(&[b"rebate_authority"]),
            principal,
            rebates: v.rebates,
            token_program: TOKEN,
            system_program: SYSTEM,
        },
        ix::Initialize {},
    );
    run(&mut vm, &alice, initialize, true);
    for (owner, mint) in [
        (user, v.mint),
        (user, MINT_ADDRESS),
        (auth, MINT_ADDRESS),
        (bob.pubkey(), v.mint),
    ] {
        run(&mut vm, &alice, create(&user, &owner, &mint, &TOKEN), true);
    }
    let init = |id| {
        instruction(
            a::CreateEpoch {
                payer: user,
                protocol: v.protocol,
                board: BOARD_ADDRESS,
                epoch: epoch(id),
                budget: budget(id),
                system_program: SYSTEM,
            },
            ix::InitializeEpoch { id },
        )
    };
    let commit = |id, authority, amount| {
        instruction(
            a::Commit {
                ore_data,
                entropy_data,
                config: CONFIG_ADDRESS,
                authority,
                protocol: v.protocol,
                board: BOARD_ADDRESS,
                epoch: epoch(id),
                budget: budget(id),
                receipt: receipt(id, authority),
                system_program: SYSTEM,
            },
            ix::CommitSol { amount },
        )
    };
    let deploy = |id, round| {
        instruction(
            a::Deploy {
                entropy_data,
                vault: vault(),
                epoch: epoch(id),
                budget: budget(id),
                automation,
                board: BOARD_ADDRESS,
                config: CONFIG_ADDRESS,
                round: round_pda(round).0,
                ore_program: ore_api::ID,
                system_program: SYSTEM,
            },
            ix::DeployRound {},
        )
    };
    let checkpoint = |round| {
        instruction(
            a::Checkpoint {
                ore_data,
                caller: user,
                protocol: v.protocol,
                authority: auth,
                miner: v.miner,
                automation,
                board: BOARD_ADDRESS,
                round: round_pda(round).0,
                treasury: TREASURY_ADDRESS,
                ore_program: ore_api::ID,
                system_program: SYSTEM,
            },
            ix::CheckpointRound {},
        )
    };
    let settle = |id| {
        instruction(
            a::Settle {
                permanent,
                vault: vault(),
                epoch: epoch(id),
                budget: budget(id),
                principal,
                system_program: SYSTEM,
            },
            ix::SettleRound {},
        )
    };
    let sync = sync_instruction;
    let finalize = |id, prior| {
        instruction(
            a::Finalize {
                vault: vault(),
                board: BOARD_ADDRESS,
                epoch: epoch(id),
                prior,
            },
            ix::FinalizeEpoch {},
        )
    };
    let collect = |id, action| batches(user, shares, &[id], action).remove(0).remove(0);
    let refund = |id| refund_instruction(id, user);
    let close = |id| {
        instruction(
            a::CloseReceipt {
                authority: user,
                epoch: epoch(id),
                receipt: receipt(id, user),
            },
            ix::CloseReceipt {},
        )
    };
    let redeem = |bps, min_output| {
        instruction(
            a::Redeem {
                vault: vault(),
                holder: user,
                shares,
                destination,
                board: BOARD_ADDRESS,
                ore_mint: MINT_ADDRESS,
                temporary,
                treasury_tokens: ata(&TREASURY_ADDRESS, &MINT_ADDRESS),
                ore_program: ore_api::ID,
                associated_token_program: anchor_spl::associated_token::ID,
                system_program: SYSTEM,
            },
            ix::Redeem {
                bps,
                max_burn: u64::MAX,
                min_output,
                expiry_slot: 10_000,
            },
        )
    };
    for id in [0, 1, 2, 3, 30, 31] {
        run(&mut vm, &alice, init(id), (1..=30).contains(&id));
    }
    let p = decoded::<Protocol>(&vm, v.protocol);
    let commits = commit_batches(&p, genesis, user, 1, 3, 1_000_000_000).unwrap();
    let tx = Transaction::new_signed_with_payer(
        &commits[0],
        Some(&user),
        &[&alice],
        vm.latest_blockhash(),
    );
    let meta = vm.send_transaction(tx).unwrap();
    println!("three commitments {} CU", meta.compute_units_consumed);
    for id in [1, 2, 3] {
        assert_eq!(
            decoded::<MiningEpoch>(&vm, epoch(id)).committed,
            1_000_000_000
        );
        run(&mut vm, &alice, commit(id, user, 1_000_000_000), false);
    }
    run(&mut vm, &bob, commit(1, bob.pubkey(), 1_000_000_000), false);
    let mut halted = vm.clone();
    let recover = recover_instruction;
    // Native board movement and empty syncs are not mining progress.
    let mark = || {
        instruction(
            a::MarkDue {
                protocol: v.protocol,
                epoch: epoch(1),
                board: BOARD_ADDRESS,
                ore_data,
            },
            ix::MarkEpochDue {},
        )
    };
    run(&mut halted, &bob, mark(), false);
    let due = 10000 + uore_epoch::HALT;
    board(&mut halted, genesis + 1200);
    time(&mut halted, 10_000);
    run(&mut halted, &bob, mark(), true);
    time(&mut halted, due - 1);
    run(&mut halted, &alice, mark(), true);
    run(&mut halted, &bob, sync(), true);
    run(&mut halted, &bob, recover(1), false);
    time(&mut halted, due);
    run(&mut halted, &bob, recover(1), true);
    run(&mut halted, &bob, recover(3), true);
    run(&mut halted, &alice, refund(3), true);
    assert_eq!(
        decoded::<MiningEpoch>(&halted, epoch(3)).refunded,
        1_000_000_000
    );
    run(
        &mut halted,
        &bob,
        commit(2, bob.pubkey(), MIN_COMMITMENT),
        false,
    );
    run(&mut halted, &alice, deploy(1, genesis + 1200), false);
    let first = genesis + 1000;
    board(&mut vm, first);
    time(&mut vm, 10_000);
    native_reset::rehearse(
        vm.clone(),
        &alice,
        deploy(1, first),
        checkpoint(first),
        settle(1),
    );
    // Native rent and checkpoint fees alone would drain the authority.
    // Require an external reserve and roll back the entire deployment.
    let mut underfunded = vm.clone();
    let mut reserve = underfunded.get_account(&auth).unwrap();
    reserve.lamports =
        underfunded.minimum_balance_for_rent_exemption(8 + size_of::<Miner>()) + CHECKPOINT_FEE;
    underfunded.set_account(auth, reserve).unwrap();
    run(&mut underfunded, &bob, deploy(1, first), false);
    assert_eq!(
        underfunded.get_balance(&budget(1)),
        vm.get_balance(&budget(1))
    );
    assert!(underfunded.get_account(&v.miner).is_none());
    assert_eq!(
        decoded::<Protocol>(&underfunded, v.protocol).deployed_round,
        0
    );
    underfunded
        .airdrop(&auth, vm.minimum_balance_for_rent_exemption(0))
        .unwrap();
    run(&mut underfunded, &bob, deploy(1, first), true);
    run(&mut vm, &alice, deploy(1, first), true);
    let deployed = get::<Miner>(&vm, v.miner);
    assert_eq!(
        deployed.sol,
        [uore_epoch::plan(1_000_000_000, 1000).unwrap() / 25; 25]
    );
    run(&mut vm, &alice, deploy(1, first), false);
    run(&mut vm, &alice, checkpoint(first), false);
    run(&mut vm, &alice, settle(1), false);
    // Board movement without an outcome can make native checkpoint succeed
    // without advancing the miner. Keep the round pending until proof exists.
    let mut unresolved = vm.clone();
    board(&mut unresolved, first + 1);
    run(
        &mut unresolved,
        &bob,
        sdk::checkpoint(bob.pubkey(), auth, first),
        true,
    );
    assert_ne!(get::<Miner>(&unresolved, v.miner).checkpoint_id, first);
    run(&mut unresolved, &alice, checkpoint(first), false);
    run(&mut unresolved, &bob, settle(1), false);
    run(&mut unresolved, &bob, deploy(1, first + 1), false);
    // A confirmed closed account is different. Only the native checkpoint
    // ID advances. No SOL donation is credited as a return or as more budget.
    unresolved
        .set_account(round_pda(first).0, Account::default())
        .unwrap();
    unresolved.airdrop(&auth, 1_000_000_000).unwrap();
    unresolved.airdrop(&budget(1), 1_000_000_000).unwrap();
    run(&mut unresolved, &alice, checkpoint(first), true);
    run(&mut unresolved, &bob, settle(1), true);
    let closed = decoded::<MiningEpoch>(&unresolved, epoch(1));
    assert_eq!(
        (closed.returned, closed.principal, supply(&unresolved)),
        (0, 0, 0)
    );
    assert_eq!(
        closed.remaining,
        decoded::<MiningEpoch>(&vm, epoch(1)).remaining
    );
    run(&mut unresolved, &bob, settle(1), false);
    run(&mut unresolved, &bob, deploy(1, first + 1), true);
    let mut atom = vm.clone();
    reset(&mut atom, first, 1);
    run(&mut atom, &alice, checkpoint(first), true);
    run(&mut atom, &bob, settle(1), true);
    assert_eq!(supply(&atom), 0);
    run(&mut atom, &bob, deploy(1, first + 1), true);
    reset(&mut atom, first + 1, 2 * ONE_ORE);
    run(&mut atom, &alice, checkpoint(first + 1), true);
    run(&mut atom, &bob, settle(1), true);
    assert_eq!(balance(&atom, permanent), ONE_ORE);
    // Multiple small bootstrap awards. No free token is created to fill the reserve.
    let mut small = vm.clone();
    reset(&mut small, first, ONE_ORE);
    run(&mut small, &alice, checkpoint(first), true);
    run(&mut small, &bob, settle(1), true);
    assert_eq!(balance(&small, permanent), 9 * ONE_ORE / 10);
    assert_eq!(balance(&small, principal), 0);
    run(
        &mut small,
        &bob,
        commit(2, bob.pubkey(), 1_000_000_000),
        false,
    );
    run(&mut small, &alice, deploy(1, first + 1), true);
    reset(&mut small, first + 1, ONE_ORE);
    run(&mut small, &alice, checkpoint(first + 1), true);
    run(&mut small, &bob, settle(1), true);
    assert_eq!(balance(&small, permanent), ONE_ORE);
    assert_eq!(balance(&small, principal), 8 * ONE_ORE / 10);
    run(
        &mut small,
        &bob,
        commit(2, bob.pubkey(), MIN_COMMITMENT - 1),
        false,
    );
    run(
        &mut small,
        &bob,
        commit(2, bob.pubkey(), MIN_COMMITMENT),
        true,
    );
    reset(&mut vm, first, 10 * ONE_ORE);
    run(&mut vm, &alice, checkpoint(first), true);
    run(&mut vm, &alice, checkpoint(first), true);
    run(&mut vm, &alice, sync(), false);
    // Canonical addresses alone are insufficient for issuance. Check that
    // each SPL account still records the intended PDA as token owner.
    for key in [v.rebates, principal, permanent] {
        let mut inconsistent = vm.clone();
        let mut account = inconsistent.get_account(&key).unwrap();
        let mut state = spl_token::state::Account::unpack(&account.data).unwrap();
        state.owner = Pubkey::new_unique();
        spl_token::state::Account::pack(state, &mut account.data).unwrap();
        inconsistent.set_account(key, account).unwrap();
        run(&mut inconsistent, &bob, settle(1), false);
        assert_eq!(supply(&inconsistent), 0);
    }
    let mut donated = vm.clone();
    donated.airdrop(&auth, 20_000_000).unwrap();
    donated.airdrop(&budget(1), 30_000_000).unwrap();
    run(&mut donated, &bob, settle(1), true);
    run(&mut vm, &alice, settle(1), true);
    assert_eq!(
        decoded::<MiningEpoch>(&donated, epoch(1)).remaining,
        decoded::<MiningEpoch>(&vm, epoch(1)).remaining
    );
    assert_eq!(
        donated.get_balance(&auth).unwrap(),
        vm.get_balance(&auth).unwrap() + 20_000_000
    );
    assert_eq!(
        donated.get_balance(&budget(1)).unwrap(),
        vm.get_balance(&budget(1)).unwrap() + 30_000_000
    );
    run(&mut vm, &alice, settle(1), false);
    assert_eq!(supply(&vm), 9 * ONE_ORE);
    assert_eq!(decoded::<MiningEpoch>(&vm, epoch(1)).weight, 0);
    let locked =
        spl_token::state::Account::unpack(&vm.get_account(&permanent).unwrap().data).unwrap();
    assert_eq!(
        (locked.owner, locked.amount),
        (permanent_authority, ONE_ORE)
    );
    assert!(locked.delegate.is_none() && locked.close_authority.is_none());
    let mut changed = vm.clone();
    let mut config = changed.get_account(&CONFIG_ADDRESS).unwrap();
    config.data[160] ^= 1;
    changed.set_account(CONFIG_ADDRESS, config).unwrap();
    run(
        &mut changed,
        &bob,
        commit(2, bob.pubkey(), 1_000_000_000),
        false,
    );
    run(&mut changed, &bob, deploy(1, first + 1), false);
    let mut upgraded = vm.clone();
    let mut code = upgraded.get_account(&ore_data).unwrap();
    code.data[4] ^= 1;
    upgraded.set_account(ore_data, code).unwrap();
    run(
        &mut upgraded,
        &bob,
        commit(2, bob.pubkey(), 1_000_000_000),
        false,
    );
    run(&mut upgraded, &bob, deploy(1, first + 1), false);
    run(
        &mut upgraded,
        &alice,
        collect(1, Action::CollectPrincipal),
        true,
    );
    assert_eq!(balance(&upgraded, shares), 8 * ONE_ORE);
    // Reject a redirected collection, including a valid SPL account of a different wallet.
    let mut redirect = collect(1, Action::CollectAll);
    redirect
        .accounts
        .iter_mut()
        .find(|meta| meta.pubkey == shares)
        .unwrap()
        .pubkey = ata(&bob.pubkey(), &v.mint);
    run(&mut vm, &alice, redirect, false);
    let mut substituted = collect(1, Action::CollectAll);
    substituted
        .accounts
        .iter_mut()
        .find(|meta| meta.pubkey == receipt(1, user))
        .unwrap()
        .pubkey = receipt(1, bob.pubkey());
    run(&mut vm, &alice, substituted, false);
    let mut combined = vm.clone();
    let instructions = &batches(user, shares, &[1, 2, 3], Action::CollectAll)[0];
    let tx = Transaction::new_signed_with_payer(
        instructions,
        Some(&user),
        &[&alice],
        combined.latest_blockhash(),
    );
    let meta = combined.send_transaction(tx).unwrap();
    println!("three receipts {} CU", meta.compute_units_consumed);
    assert_eq!(balance(&combined, shares), 8 * ONE_ORE);
    run(&mut vm, &alice, collect(1, Action::CollectAll), true);
    assert_eq!(balance(&vm, shares), 8 * ONE_ORE);
    run(&mut vm, &alice, refund(1), false);
    run(&mut vm, &alice, finalize(1, None), false);
    run(&mut vm, &alice, deploy(1, first + 1), true);
    // Independent wallet burns between deployment and checkpoint must reprice
    // only the incoming award. Even burning every liquid token leaves 1 uORE.
    for bps in [9000, 9900, 9990, 10_000] {
        let mut burned = vm.clone();
        let amount = 8 * ONE_ORE * bps / 10_000;
        let burn =
            spl_token::instruction::burn(&TOKEN, &shares, &v.mint, &user, &[], amount).unwrap();
        run(&mut burned, &alice, burn, true);
        let remaining = 9 * ONE_ORE - amount;
        assert_eq!(supply(&burned), remaining);
        reset(&mut burned, first + 1, 10 * ONE_ORE);
        run(&mut burned, &alice, checkpoint(first + 1), true);
        run(&mut burned, &bob, settle(1), true);
        assert_eq!(balance(&burned, principal), remaining);
        assert_eq!(supply(&burned), 2 * remaining);
        assert_eq!(balance(&burned, permanent), ONE_ORE);
    }
    let mut last = vm.clone();
    let mut attempts = 0;
    loop {
        let bps = balance(&last, shares) * 10_000 / supply(&last);
        if bps == 0 {
            break;
        }
        run(&mut last, &alice, redeem(bps as u16, 1), true);
        attempts += 1;
        assert!(attempts < 10);
    }
    assert_eq!(balance(&last, permanent), ONE_ORE);
    assert!(balance(&last, shares) * 10_000 < supply(&last));
    println!("final wallet residual {} atoms", balance(&last, shares));
    run(&mut last, &alice, redeem(1, 1), false);
    let mut tiny = vm.clone();
    gain(&mut tiny);
    reset(&mut tiny, first + 1, 1);
    run(&mut tiny, &alice, checkpoint(first + 1), true);
    run(&mut tiny, &alice, settle(1), true);
    assert_eq!(decoded::<MiningEpoch>(&tiny, epoch(1)).dust_awards, 1);
    assert_eq!(decoded::<MiningEpoch>(&tiny, epoch(1)).weight, 0);
    run(&mut tiny, &alice, deploy(1, first + 2), true);
    run(&mut tiny, &alice, redeem(500, 1), true);
    run(&mut vm, &alice, redeem(500, u64::MAX), false);
    assert_eq!(balance(&vm, destination), 0);
    run(&mut vm, &alice, redeem(500, 1), true);
    assert_eq!(balance(&vm, destination), 45 * ONE_ORE / 100);
    // Previously received ORE sent back to the temporary account remains
    // excluded from both the output floor and the next holder's payout.
    let mut donated_ore = vm.clone();
    let unsolicited =
        spl_token::instruction::transfer(&TOKEN, &destination, &temporary, &user, &[], 7).unwrap();
    run(&mut donated_ore, &alice, unsolicited, true);
    let previous = balance(&donated_ore, destination);
    let mut clean = vm.clone();
    run(&mut clean, &alice, redeem(500, 1), true);
    let amount = balance(&clean, destination) - balance(&vm, destination);
    run(&mut donated_ore, &alice, redeem(500, amount + 1), false);
    run(&mut donated_ore, &alice, redeem(500, amount), true);
    assert_eq!(balance(&donated_ore, temporary), 7);
    assert_eq!(balance(&donated_ore, destination), previous + amount);
    assert_eq!(supply(&donated_ore), supply(&clean));
    gain(&mut vm);
    reset(&mut vm, first + 1, 5 * ONE_ORE);
    run(
        &mut vm,
        &bob,
        sdk::checkpoint(bob.pubkey(), auth, first + 1),
        true,
    );
    run(&mut vm, &alice, redeem(1, 1), false);
    let mut immediate = vm.clone();
    run(&mut immediate, &alice, settle(1), true);
    gain(&mut vm);
    run(&mut vm, &alice, settle(1), true);
    assert_eq!(supply(&vm), supply(&immediate));
    let e = decoded::<MiningEpoch>(&vm, epoch(1));
    assert!(e.weight > 0 && e.returned > 0);
    assert_eq!(e.remaining as u128 + e.deployed, 1_000_000_000 + e.returned);
    assert_eq!(balance(&vm, v.rebates), 0);
    // Keep a public two-receipt epoch for the emergency recovery test.
    let mut emergency = vm.clone();
    run(
        &mut emergency,
        &bob,
        commit(2, bob.pubkey(), 1_000_000_000),
        true,
    );
    board(&mut vm, first + 1000);
    run(
        &mut vm,
        &bob,
        commit(2, bob.pubkey(), MIN_COMMITMENT),
        false,
    );
    run(&mut vm, &bob, finalize(1, None), true);
    run(&mut vm, &alice, refund(1), true);
    run(&mut vm, &alice, refund(1), false);
    run(&mut vm, &alice, collect(1, Action::CollectAll), true);
    run(&mut vm, &alice, close(1), false);
    let pre = balance(&vm, shares);
    let mut patient = vm.clone();
    for bank in [&mut vm, &mut patient] {
        gain(bank);
        run(bank, &alice, sync(), true);
        let funded = balance(bank, v.rebates);
        assert!(funded > 0);
        run(bank, &bob, sync(), true);
        assert_eq!(balance(bank, v.rebates), funded);
    }
    let minted = supply(&vm);
    run(
        &mut vm,
        &alice,
        collect(1, Action::CollectMiningRewards),
        true,
    );
    let after = balance(&vm, shares);
    assert!(after > pre);
    run(&mut vm, &alice, collect(1, Action::CollectAll), true);
    assert_eq!(balance(&vm, shares), after);
    assert_eq!(supply(&vm), minted);
    for bank in [&mut vm, &mut patient] {
        gain(bank);
        run(bank, &bob, sync(), true);
        run(bank, &alice, collect(1, Action::CollectMiningRewards), true);
    }
    assert_eq!(balance(&vm, shares), balance(&patient, shares));
    assert!(balance(&vm, shares) > after);
    let paid = decoded::<MiningReceipt>(&vm, receipt(1, user)).collected_rebate_shares;
    assert_eq!(paid, balance(&vm, shares) - pre);
    // Repeated withdrawals include a portion of already collected rebates.
    // Observe actual post-claim fee income once. No new unrelated income here.
    let mut cycle = vm.clone();
    for _ in 0..8 {
        let pre = decoded::<Protocol>(&cycle, v.protocol);
        let before = balance(&cycle, destination);
        run(&mut cycle, &alice, redeem(10, 1), true);
        assert!(balance(&cycle, destination) > before);
        let post = decoded::<Protocol>(&cycle, v.protocol);
        assert_eq!(pre.funded, post.funded);
        let native = get::<Miner>(&cycle, v.miner);
        let treasury = get::<Treasury>(&cycle, TREASURY_ADDRESS);
        let live = uore::accounting::Snapshot::read(1, &native, &treasury, supply(&cycle)).unwrap();
        let gain = live.refined - post.recognized_refined;
        run(&mut cycle, &alice, sync(), true);
        let minted = decoded::<Protocol>(&cycle, v.protocol).funded - post.funded;
        assert!(minted * live.backing as u128 <= supply(&cycle) as u128 * (gain / 5) as u128);
        let s = supply(&cycle);
        run(
            &mut cycle,
            &alice,
            collect(1, Action::CollectMiningRewards),
            true,
        );
        run(&mut cycle, &bob, sync(), true);
        assert_eq!(supply(&cycle), s);
    }
    // Exercise FIFO links, an expired native round and a full refund.
    let mut next = vm.clone();
    let second = first + 1000;
    board(&mut emergency, second);
    run(&mut emergency, &bob, finalize(1, None), true);
    time(&mut emergency, 20_000);
    run(&mut emergency, &bob, deploy(2, second), true);
    let open = decoded::<MiningEpoch>(&emergency, epoch(2));
    let timeout = 20_000 + uore_epoch::HALT;
    time(&mut emergency, timeout - 1);
    run(&mut emergency, &bob, recover(2), false);
    time(&mut emergency, timeout);
    let mut offline = emergency.clone();
    // Unrelated native data can be absent during the entire local refund.
    for key in [ore_data, BOARD_ADDRESS, v.miner, TREASURY_ADDRESS] {
        offline.set_account(key, Account::default()).unwrap();
    }
    run(&mut offline, &bob, recover(2), true);
    let mut wrong_recipient = refund(2);
    wrong_recipient.accounts[0].pubkey = bob.pubkey();
    run(&mut offline, &bob, wrong_recipient, false);
    let mut wrong_budget = refund(2);
    wrong_budget.accounts[2].pubkey = budget(3);
    run(&mut offline, &bob, wrong_budget, false);
    assert_eq!(decoded::<MiningEpoch>(&offline, epoch(2)).refunded, 0);
    run(&mut offline, &bob, refund(2), true);
    run(&mut offline, &alice, refund(2), false);
    run(&mut offline, &bob, recover(3), true);
    run(&mut offline, &alice, refund(3), true);
    let mut resumed = emergency.clone();
    run(&mut resumed, &bob, recover(2), true);
    run(&mut resumed, &alice, refund(2), true);
    run(&mut resumed, &alice, close(2), false);
    let before = decoded::<MiningReceipt>(&resumed, receipt(2, user)).refunded_sol;
    assert_eq!(before, open.remaining / 2);
    reset(&mut resumed, second, ONE_ORE);
    run(&mut resumed, &alice, checkpoint(second), true);
    for bank in [&mut resumed, &mut emergency] {
        // Settlement may arrive before or after someone observes the timeout.
        if decoded::<Protocol>(bank, v.protocol).deployed_round == second
            && get::<Miner>(bank, v.miner).checkpoint_id != second
        {
            reset(bank, second, ONE_ORE);
            run(
                bank,
                &bob,
                sdk::checkpoint(bob.pubkey(), auth, second),
                true,
            );
        }
        run(bank, &bob, settle(2), true);
        run(bank, &bob, settle(2), false);
        run(bank, &bob, deploy(2, second + 1), false);
        run(bank, &alice, refund(2), true);
        run(bank, &alice, refund(2), false);
        let end = decoded::<MiningEpoch>(bank, epoch(2));
        assert!(end.recovering && end.remaining > open.remaining);
        assert_eq!(
            decoded::<MiningReceipt>(bank, receipt(2, user)).refunded_sol,
            end.remaining / 2
        );
        run(bank, &alice, collect(2, Action::CollectPrincipal), true);
        assert_eq!(
            decoded::<MiningReceipt>(bank, receipt(2, user)).collected_principal_shares,
            end.principal / 2
        );
        run(bank, &bob, finalize(2, Some(epoch(1))), true);
        run(bank, &bob, recover(3), true);
        run(bank, &alice, refund(3), true);
    }
    time(&mut next, 20_000);
    run(&mut next, &bob, deploy(2, second), true);
    reset(&mut next, second, ONE_ORE);
    run(&mut next, &alice, checkpoint(second), true);
    gain(&mut next);
    run(&mut next, &bob, settle(2), true);
    run(&mut next, &bob, deploy(2, second + 1), true);
    reset(&mut next, second + 1, ONE_ORE);
    let mut expired = get::<Round>(&next, round_pda(second + 1).0);
    expired.closes_at = 1;
    set(&mut next, round_pda(second + 1).0, expired);
    run(&mut next, &alice, checkpoint(second + 1), true);
    let snapshot = decoded::<MiningEpoch>(&next, epoch(2));
    run(&mut next, &bob, settle(2), true);
    let settled = decoded::<MiningEpoch>(&next, epoch(2));
    assert_eq!(
        (settled.remaining, settled.principal),
        (snapshot.remaining, snapshot.principal)
    );
    run(&mut next, &alice, deploy(2, second + 2), true);
    reset(&mut next, second + 2, 0);
    let mut void = get::<Round>(&next, round_pda(second + 2).0);
    void.entropy = [255; 32];
    void.sol = [0; 25];
    set(&mut next, round_pda(second + 2).0, void);
    run(&mut next, &alice, checkpoint(second + 2), true);
    run(&mut next, &bob, settle(2), true);
    assert_eq!(
        decoded::<MiningEpoch>(&next, epoch(2)).remaining,
        settled.remaining
    );
    board(&mut next, second + 1000);
    run(&mut next, &bob, finalize(2, None), false);
    run(&mut next, &bob, finalize(2, Some(epoch(1))), true);
    assert_eq!(decoded::<MiningEpoch>(&next, epoch(1)).next, 2);
    // A delayed settlement can have two reward observations. A checkpoint
    // before the deadline is not proof that later income all came after it.
    let mut late = next.clone();
    let deadline = 10_000 + TERM;
    time(&mut late, deadline - 1);
    run(&mut late, &alice, collect(2, Action::CollectAll), true);
    let bps = balance(&late, shares) * 10_000 / supply(&late);
    run(&mut late, &alice, redeem(bps as u16, 1), true);
    run(&mut late, &bob, sync(), true);
    run(&mut late, &alice, init(4), true);
    run(&mut late, &alice, commit(4, user, MIN_COMMITMENT), true);
    let fourth = second + 2000;
    board(&mut late, fourth);
    run(&mut late, &bob, deploy(4, fourth), true);
    reset(&mut late, fourth, ONE_ORE / 10);
    run(&mut late, &alice, checkpoint(fourth), true);
    gain(&mut late);
    let before = decoded::<Protocol>(&late, v.protocol);
    time(&mut late, deadline);
    run(
        &mut late,
        &alice,
        instruction(
            a::Expire {
                protocol: v.protocol,
                epoch: epoch(1),
            },
            ix::FinalizeRebate {},
        ),
        true,
    );
    run(&mut late, &bob, settle(4), true);
    let after_late = decoded::<Protocol>(&late, v.protocol);
    let live = uore::accounting::Snapshot::read(
        1,
        &get::<Miner>(&late, v.miner),
        &get::<Treasury>(&late, TREASURY_ADDRESS),
        supply(&late),
    )
    .unwrap();
    let income = (live.refined - before.recognized_refined) as u128;
    let max = income * after_late.active_weight as u128 / (5 * before.active_weight as u128);
    let funded = after_late.funded - before.funded;
    assert!(funded > 0 && max < income / 5);
    assert!(funded * live.backing as u128 <= max * live.supply as u128);
    assert_eq!(after_late.cutoff_weight, 0);
    time(&mut next, 10_000 + TERM);
    run(
        &mut next,
        &alice,
        instruction(
            a::Expire {
                protocol: v.protocol,
                epoch: epoch(1),
            },
            ix::FinalizeRebate {},
        ),
        true,
    );
    assert_eq!(decoded::<Protocol>(&next, v.protocol).head, 2);
    gain(&mut next);
    run(&mut next, &bob, sync(), true);
    run(&mut next, &alice, collect(2, Action::CollectAll), true);
    assert!(decoded::<MiningReceipt>(&next, receipt(2, user)).collected_rebate_shares > 0);
    // Sell the entire position. The receipt still receives its next distribution.
    let transfer = spl_token::instruction::transfer(
        &TOKEN,
        &shares,
        &ata(&bob.pubkey(), &v.mint),
        &user,
        &[],
        balance(&vm, shares),
    )
    .unwrap();
    run(&mut vm, &alice, transfer, true);
    gain(&mut vm);
    run(&mut vm, &bob, sync(), true);
    // A long native outage cannot block delivery of already minted SPL shares.
    let mut isolated = vm.clone();
    time(&mut isolated, 10_000 + TERM * 5);
    for key in [ore_data, BOARD_ADDRESS, v.miner, TREASURY_ADDRESS] {
        isolated.set_account(key, Account::default()).unwrap();
    }
    run(
        &mut isolated,
        &bob,
        instruction(
            a::Expire {
                protocol: v.protocol,
                epoch: epoch(1),
            },
            ix::FinalizeRebate {},
        ),
        true,
    );
    run(
        &mut isolated,
        &alice,
        collect(1, Action::CollectMiningRewards),
        true,
    );
    assert!(balance(&isolated, shares) > 0);
    run(&mut isolated, &alice, close(1), true);
    let before_end = decoded::<Protocol>(&vm, v.protocol);
    time(&mut vm, 10_000 + TERM);
    run(&mut vm, &alice, collect(1, Action::CollectAll), false);
    run(&mut vm, &bob, sync(), false);
    let expire = || {
        instruction(
            a::Expire {
                epoch: epoch(1),
                protocol: v.protocol,
            },
            ix::FinalizeRebate {},
        )
    };
    run(&mut vm, &bob, expire(), true);
    run(&mut vm, &alice, expire(), false);
    run(&mut vm, &alice, close(1), false);
    time(&mut vm, 10_000 + TERM * 10);
    gain(&mut vm);
    run(&mut vm, &alice, sync(), true);
    let p = decoded::<Protocol>(&vm, v.protocol);
    assert_eq!((p.active_weight, p.index), (0, before_end.index));
    run(
        &mut vm,
        &alice,
        collect(1, Action::CollectMiningRewards),
        true,
    );
    assert!(balance(&vm, shares) > 0);
    run(&mut vm, &alice, close(1), true);
    board(&mut vm, first + 2000);
    run(&mut vm, &alice, finalize(2, Some(epoch(2))), false);
    run(&mut vm, &alice, finalize(2, None), true);
    run(&mut vm, &alice, refund(2), true);
    assert_eq!(
        decoded::<MiningEpoch>(&vm, epoch(2)).refunded,
        1_000_000_000
    );
    let close_epoch = || {
        instruction(
            a::CloseEpoch {
                payer: user,
                epoch: epoch(2),
                budget: budget(2),
                system_program: SYSTEM,
            },
            ix::CloseEpoch {},
        )
    };
    run(&mut vm, &bob, close_epoch(), false);
    run(&mut vm, &alice, close(2), true);
    run(&mut vm, &bob, close_epoch(), true);
    assert_eq!(vm.get_balance(&epoch(2)).unwrap_or_default(), 0);
    assert_eq!(vm.get_balance(&budget(2)).unwrap_or_default(), 0);
}
