//! Local executions with the real programs, controlled awards and clocks.
//! The keeper always pays fees so participant balance deltas are exact.
use super::*;
mod participants;
mod rewards;
use liquore_native_tests::LiteSVM;
use solana_sdk::{instruction::Instruction, pubkey::Pubkey, transaction::Transaction};
use uore_epoch::{Fault, MiningReceipt, HALT, TERM};

const DAY: u64 = 2;
const A: u64 = 300_000_000;
const B: u64 = 500_000_000;
const TOTAL: u64 = A + B;

const SCALE: u128 = 1_000_000_000_000_000_000;

fn accrued_at(e: &MiningEpoch, index: u128) -> u64 {
    (u128::from(e.weight) * (index - e.start_index) / SCALE) as u64
}

fn protocol(vm: &LiteSVM) -> Protocol {
    local(vm, vault().protocol)
}

fn day(vm: &LiteSVM, id: u64) -> MiningEpoch {
    local(vm, epoch(id))
}

fn position(vm: &LiteSVM, id: u64, user: &Keypair) -> MiningReceipt {
    local(vm, receipt(id, user.pubkey()))
}

fn sol(vm: &LiteSVM, key: Pubkey) -> u64 {
    vm.get_balance(&key).unwrap_or_default()
}

fn shares(user: &Keypair) -> Pubkey {
    ata(&user.pubkey(), &vault().mint)
}

fn collect(user: &Keypair, id: u64, action: Action) -> Instruction {
    batches(user.pubkey(), shares(user), &[id], action)[0][0].clone()
}

// A failure at account loading or signature verification would not test
// the accounting guard. Demand the specific program error on these paths.
fn reject(vm: &mut LiteSVM, keys: &[&Keypair], ix: Instruction, reason: Fault) {
    vm.expire_blockhash();
    let tx = Transaction::new_signed_with_payer(
        &[ix],
        Some(&keys[0].pubkey()),
        keys,
        vm.latest_blockhash(),
    );
    let failed = vm.send_transaction(tx).unwrap_err();
    let code = format!("Error Code: {reason:?}.");
    assert!(
        failed.meta.logs.iter().any(|line| line.contains(&code)),
        "expected {code}\n{}",
        failed.meta.pretty_logs()
    );
}

fn commit(vm: &mut LiteSVM, k: &Keypair, id: u64, amount: u64) {
    let round = get::<Board>(vm, BOARD_ADDRESS).round_id;
    let group = commit_batches(&protocol(vm), round, k.pubkey(), id, 1, amount).unwrap();
    tx(vm, &[k], &group[0], true);
}

fn mine(vm: &mut LiteSVM, k: &Keypair, id: u64, round: u64, award: u64) {
    send(vm, k, deploy(id, round));
    reset(vm, round, award);
    tx(vm, &[k], &[checkpoint(round, k.pubkey()), settle(id)], true);
}

// A first award fills the mandatory reserve. Two different users then join
// day 2 in a 3:5 ratio, and the second also has a future commitment.
fn pool() -> (LiteSVM, Keypair, Keypair, Keypair, u64) {
    let (mut vm, a, k, first) = demo();
    let b = Keypair::new();
    fund(&mut vm, b.pubkey());
    user_tokens(&mut vm, &b);
    book(&mut vm, &a, 1);
    open(&mut vm, first);
    mine(&mut vm, &k, 1, first, 10 * ONE_ORE);
    commit(&mut vm, &a, DAY, A);
    commit(&mut vm, &b, DAY, B);
    commit(&mut vm, &b, DAY + 1, B);
    let round = first + LENGTH;
    open(&mut vm, round);
    send(&mut vm, &k, finish(1, None));
    gain(&mut vm);
    (vm, a, b, k, round)
}

fn pay(vm: &mut LiteSVM, k: &Keypair, id: u64, who: &Keypair, due: u64) {
    let before = sol(vm, who.pubkey());
    let budget_before = sol(vm, budget(id));
    let paid = position(vm, id, who).refunded_sol;
    let ix = refund_instruction(id, who.pubkey());
    if due == 0 {
        let e = day(vm, id);
        let reason = if e.complete || e.recovering {
            Fault::Outstanding
        } else {
            Fault::Phase
        };
        reject(vm, &[k], ix, reason);
    } else {
        send(vm, k, ix);
    }
    assert_eq!(sol(vm, who.pubkey()), before + due);
    assert_eq!(sol(vm, budget(id)), budget_before - due);
    assert_eq!(position(vm, id, who).refunded_sol, paid + due);
}

fn check_budget(vm: &LiteSVM, id: u64, extra: u64) {
    let e = day(vm, id);
    assert_eq!(
        e.deployed - e.returned,
        u128::from(e.committed - e.remaining)
    );
    assert_eq!(sol(vm, budget(id)), extra + e.remaining - e.refunded);
}

fn change_ore_slot(vm: &mut LiteSVM) {
    // Change the local loader header only. Already-funded claims must have
    // no dependency on approval of a subsequent native deployment.
    let key = vault().ore_data;
    let mut data = vm.get_account(&key).unwrap();
    data.data[4..12].copy_from_slice(&(uore_epoch::ORE_SLOT + 1).to_le_bytes());
    vm.set_account(key, data).unwrap();
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn late_credit_and_refund_orders_reconcile() {
    let (mut vm, a, b, k, round) = pool();
    let v = vault();
    let initial_supply = supply(&vm);
    let rent = sol(&vm, budget(DAY)) - TOTAL;
    send(&mut vm, &k, deploy(DAY, round));
    let p = protocol(&vm);
    let remaining = TOTAL - p.gross;
    assert!(remaining > 0 && p.gross > 0);
    reset(&mut vm, round, 3 * ONE_ORE);
    // The native checkpoint happens on time. The wrapper then goes offline.
    send(
        &mut vm,
        &k,
        ore_api::sdk::checkpoint(k.pubkey(), v.authority, round),
    );
    let returned = get::<Miner>(&vm, v.miner).lifetime_returned_sol - p.returned_before;
    assert!(returned > 0 && returned < p.gross);
    let final_pool = remaining + returned;
    let deadline = p.progress_at + HALT;
    // Extra lamports at either address must not turn into new refund rights.
    fund(&mut vm, v.authority);
    fund(&mut vm, budget(DAY));
    let excess = sol(&vm, budget(DAY)) - remaining;
    assert!(excess > rent);
    time(&mut vm, deadline - 1);
    for id in [DAY, DAY + 1] {
        reject(&mut vm, &[&k], recover_instruction(id), Fault::Recovery);
    }
    pay(&mut vm, &k, DAY, &a, 0);
    assert_eq!(supply(&vm), initial_supply);
    time(&mut vm, deadline);
    // Compare early recovery, future-day recovery first and automatic
    // recovery during late settlement. Each starts at the same checkpoint.
    let mut reference = None;
    for first in [Some(DAY), Some(DAY + 1), None] {
        let mut bank = vm.clone();
        let early = if let Some(id) = first {
            let ore_data = bank.get_account(&v.ore_data).unwrap();
            change_ore_slot(&mut bank);
            reject(&mut bank, &[&k], settle(DAY), Fault::Version);
            send(&mut bank, &k, recover_instruction(id));
            send(
                &mut bank,
                &k,
                recover_instruction(if id == DAY { DAY + 1 } else { DAY }),
            );
            assert_eq!(protocol(&bank).recovery_through, DAY + 1);
            pay(&mut bank, &k, DAY + 1, &b, B);
            let amount = remaining * 3 / 8;
            pay(&mut bank, &k, DAY, &a, amount);
            pay(&mut bank, &k, DAY, &a, 0);
            check_budget(&bank, DAY, excess);
            assert_eq!(protocol(&bank).deployed_round, round);
            assert_eq!(protocol(&bank).gross, p.gross);
            reject(
                &mut bank,
                &[&k, &a],
                close_receipt(DAY, a.pubkey()),
                Fault::Outstanding,
            );
            bank.set_account(v.ore_data, ore_data).unwrap();
            reject(&mut bank, &[&k], finish(DAY, None), Fault::Pending);
            amount
        } else {
            0
        };

        send(&mut bank, &k, settle(DAY));
        let e = day(&bank, DAY);
        assert!(e.recovering && !e.complete);
        assert_eq!(e.committed, TOTAL);
        assert_eq!(
            (e.remaining, e.returned),
            (final_pool, u128::from(returned))
        );
        assert!(e.principal > 0 && e.weight > 0);
        assert_eq!(supply(&bank), initial_supply + e.principal);
        assert_eq!(protocol(&bank).deployed_round, 0);
        assert_eq!(protocol(&bank).last_settled, round);
        assert_eq!(protocol(&bank).recovery_through, DAY + 1);
        if first.is_none() {
            send(&mut bank, &k, recover_instruction(DAY + 1));
            pay(&mut bank, &k, DAY + 1, &b, B);
        }
        for ix in [
            settle(DAY),
            recover_instruction(DAY),
            deploy(DAY, round + 1),
        ] {
            tx(&mut bank, &[&k], &[ix], false);
        }
        send(&mut bank, &k, finish(DAY, None));
        pay(&mut bank, &k, DAY, &b, final_pool * 5 / 8);
        pay(&mut bank, &k, DAY, &a, final_pool * 3 / 8 - early);
        for (user, lots) in [(&a, 3), (&b, 5)] {
            pay(&mut bank, &k, DAY, user, 0);
            let before = balance(&bank, shares(user));
            let ix = collect(user, DAY, Action::CollectPrincipal);
            tx(&mut bank, &[&k, user], &[ix.clone(), ix], true);
            assert_eq!(
                balance(&bank, shares(user)),
                before + e.principal * lots / 8
            );
        }
        check_budget(&bank, DAY, excess);
        assert!(sol(&bank, budget(DAY)) - excess <= 1);
        let accounts = [
            v.protocol,
            v.mint,
            pda(&[b"principal"]),
            epoch(DAY),
            budget(DAY),
            epoch(DAY + 1),
            receipt(DAY, a.pubkey()),
            receipt(DAY, b.pubkey()),
            shares(&a),
            shares(&b),
            a.pubkey(),
            b.pubkey(),
        ]
        .map(|key| bank.get_account(&key));
        if let Some(ref expected) = reference {
            assert_eq!(expected, &accounts);
        } else {
            reference = Some(accounts);
        }
    }
}

fn release_receipt(vm: &mut LiteSVM, k: &Keypair, user: &Keypair, id: u64) {
    let key = receipt(id, user.pubkey());
    let rent = sol(vm, key);
    let before = sol(vm, user.pubkey());
    assert!(rent > 0);
    tx(vm, &[k, user], &[close_receipt(id, user.pubkey())], true);
    assert!(vm.get_account(&key).is_none());
    assert_eq!(sol(vm, user.pubkey()), before + rent);
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn expired_checkpoint_and_native_refund_have_distinct_cash_flows() {
    let (mut vm, a, b, k, round) = pool();
    let rent = sol(&vm, budget(DAY)) - TOTAL;
    let before = supply(&vm);
    send(&mut vm, &k, deploy(DAY, round));
    let p = protocol(&vm);
    let initial = TOTAL - p.gross;
    let mut incomplete = vm.clone();
    open(&mut incomplete, round + 1);
    // The board has advanced but ORE has no result yet. Its CPI can return
    // success without updating the miner. The wrapper must still refuse.
    reject(
        &mut incomplete,
        &[&k],
        checkpoint(round, k.pubkey()),
        Fault::Pending,
    );
    reject(&mut incomplete, &[&k], settle(DAY), Fault::Pending);
    assert_eq!(protocol(&incomplete).deployed_round, round);

    for expired in [false, true] {
        let mut bank = vm.clone();
        let key = round_pda(round).0;
        let result = get::<Round>(&bank, key);
        if expired {
            // The result is known but native ORE will forfeit it.
            reset(&mut bank, round, 4 * ONE_ORE);
            bank.warp_to_slot(result.closes_at);
        } else {
            // Supply only the no-slot-hash Entropy input. Let the pinned
            // ORE reset instruction determine the refund and clear the tiles.
            let mut var = get::<entropy_api::state::Var>(&bank, VAR_ADDRESS);
            var.seed = [1; 32];
            var.slot_hash = [2; 32];
            var.value = [u8::MAX; 32];
            let mut account = bank.get_account(&VAR_ADDRESS).unwrap();
            account.data[8..].copy_from_slice(bytemuck::bytes_of(&var));
            bank.set_account(VAR_ADDRESS, account).unwrap();
            let end = get::<Board>(&bank, BOARD_ADDRESS).end_slot;
            let delay = get::<Config>(&bank, CONFIG_ADDRESS)
                .protocol
                .intermission_slots;
            bank.warp_to_slot(end + delay);
            send(
                &mut bank,
                &k,
                ore_api::sdk::reset(k.pubkey(), ADMIN_FEE_COLLECTOR, round, vault().authority),
            );
            let cleared = get::<Round>(&bank, key);
            assert_eq!(cleared.total_deployed(), 0);
            assert_eq!(cleared.total_returned, p.gross);
            send(&mut bank, &k, checkpoint(round, k.pubkey()));
        }
        time(&mut bank, p.progress_at + HALT);
        send(&mut bank, &k, recover_instruction(DAY));
        pay(&mut bank, &k, DAY, &a, initial * 3 / 8);
        pay(&mut bank, &k, DAY, &b, initial * 5 / 8);
        check_budget(&bank, DAY, rent);
        send(&mut bank, &k, checkpoint(round, k.pubkey()));
        send(&mut bank, &k, settle(DAY));
        send(&mut bank, &k, finish(DAY, None));
        let e = day(&bank, DAY);
        let credited = if expired { 0 } else { p.gross };
        assert!(e.complete && e.rebate_finalized && e.recovering);
        assert_eq!(e.returned, u128::from(credited));
        assert_eq!((e.principal, e.weight, e.dust_awards), (0, 0, 0));
        assert_eq!(supply(&bank), before);
        assert_eq!(protocol(&bank).unrefined, p.unrefined);
        for (user, weight) in [(&a, 3), (&b, 5)] {
            let delta = (initial + credited) * weight / 8 - initial * weight / 8;
            if delta > 0 {
                reject(
                    &mut bank,
                    &[&k, user],
                    close_receipt(DAY, user.pubkey()),
                    Fault::Outstanding,
                );
            }
            pay(&mut bank, &k, DAY, user, delta);
            release_receipt(&mut bank, &k, user, DAY);
        }
        check_budget(&bank, DAY, rent);
        let closed = day(&bank, DAY);
        assert_eq!(closed.outstanding, 0);
        let residue = closed.remaining - closed.refunded;
        assert_eq!(residue, u64::from(expired));
        let before_payer = sol(&bank, a.pubkey());
        let epoch_rent = sol(&bank, epoch(DAY));
        assert_eq!(rent, bank.minimum_balance_for_rent_exemption(0));
        let data_len = bank.get_account(&epoch(DAY)).unwrap().data.len();
        assert_eq!(
            epoch_rent,
            bank.minimum_balance_for_rent_exemption(data_len)
        );
        let close = close_epoch(DAY, a.pubkey());
        if expired {
            reject(&mut bank, &[&k], close, Fault::Outstanding);
            assert_eq!(sol(&bank, epoch(DAY)), epoch_rent);
            eprintln!(
                "Unallocated {residue} lamport retains {} lamports of rent",
                rent + epoch_rent
            );
            // Neither the last claimant nor the account payer gets dust.
            assert_eq!(sol(&bank, a.pubkey()), before_payer);
            assert_eq!(sol(&bank, budget(DAY)), rent + 1);
        } else {
            send(&mut bank, &k, close);
            assert_eq!(sol(&bank, a.pubkey()), before_payer + rent + epoch_rent);
            assert_eq!(sol(&bank, budget(DAY)), 0);
            assert!(bank.get_account(&epoch(DAY)).is_none());
        }
    }
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn capacity_pause_and_stalled_service_have_different_recovery_paths() {
    let (mut vm, a, b, k, round) = pool();
    let initial = protocol(&vm);
    let mut t = get::<Treasury>(&vm, TREASURY_ADDRESS);
    t.total_unrefined = initial.unrefined * 10_000 / u64::from(uore_epoch::CAPACITY_BPS);
    set(&mut vm, TREASURY_ADDRESS, t);
    let booking = commit_batches(&initial, round, a.pubkey(), DAY + 1, 1, A).unwrap()[0][0].clone();
    reject(&mut vm, &[&k, &a], booking.clone(), Fault::Capacity);
    reject(&mut vm, &[&k], deploy(DAY, round), Fault::Capacity);
    assert_eq!(day(&vm, DAY).remaining, TOTAL);
    assert_eq!(day(&vm, DAY + 1).committed, B);
    assert!(vm.get_account(&receipt(DAY + 1, a.pubkey())).is_none());

    // The native board proves the day has begun. Repeated observations,
    // blocked deployments and voluntary syncs must never reset the timer.
    send(&mut vm, &k, mark_due(DAY));
    let due = day(&vm, DAY).due_at;
    let mut failed = vm.clone();
    open(&mut vm, round + LENGTH);
    send(&mut vm, &k, finish(DAY, None));
    let e = day(&vm, DAY);
    assert!(e.complete && e.rebate_finalized && !e.recovering);
    assert_eq!(
        (e.principal, e.weight, e.deployed, e.returned),
        (0, 0, 0, 0)
    );
    pay(&mut vm, &k, DAY, &a, A);
    pay(&mut vm, &k, DAY, &b, B);
    // Much later a missed day can still be finalized normally while closed.
    time(&mut vm, due + 2 * HALT);
    open(&mut vm, round + 2 * LENGTH);
    send(&mut vm, &k, finish(DAY + 1, None));
    pay(&mut vm, &k, DAY + 1, &b, B);
    assert_eq!(protocol(&vm).recovery_through, 0);
    assert_eq!(protocol(&vm).last_completed_epoch, DAY + 1);
    assert_eq!(protocol(&vm).progress_at, initial.progress_at);
    assert_eq!(supply(&vm), supply(&failed));

    // Same commitments but now the board stalls and the native pin changes.
    time(&mut failed, due + HALT - 1);
    send(&mut failed, &k, mark_due(DAY));
    send(&mut failed, &k, sync_instruction());
    reject(&mut failed, &[&k], deploy(DAY, round), Fault::Capacity);
    assert_eq!(day(&failed, DAY).due_at, due);
    assert_eq!(protocol(&failed).progress_at, initial.progress_at);
    let key = vault().ore_data;
    let approved = failed.get_account(&key).unwrap();
    change_ore_slot(&mut failed);
    reject(
        &mut failed,
        &[&k],
        recover_instruction(DAY),
        Fault::Recovery,
    );
    time(&mut failed, due + HALT);
    send(&mut failed, &k, recover_instruction(DAY));
    send(&mut failed, &k, recover_instruction(DAY + 1));
    assert_eq!(protocol(&failed).recovery_through, DAY + 1);
    pay(&mut failed, &k, DAY, &a, A);
    pay(&mut failed, &k, DAY, &b, B);
    pay(&mut failed, &k, DAY + 1, &b, B);
    for address in [a.pubkey(), b.pubkey(), budget(DAY), budget(DAY + 1)] {
        assert_eq!(sol(&failed, address), sol(&vm, address));
    }
    // Reopening cannot restore a refunded booking or accept a stale request.
    failed.set_account(key, approved).unwrap();
    t.total_unrefined += 1;
    set(&mut failed, TREASURY_ADDRESS, t);
    reject(&mut failed, &[&k, &a], booking, Fault::Recovery);
    reject(&mut failed, &[&k], deploy(DAY, round), Fault::Phase);
    pay(&mut failed, &k, DAY, &a, 0);
}
