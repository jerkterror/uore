//! Opt-in local transactions with disposable signers. Run scripts/check-native.sh --lifecycle.
mod flows;
mod support;
use anchor_spl::token::{spl_token, ID as TOKEN};
use liquore_ops::{calls::*, envelope::*, keeper::Work, runner::*, wallet::*};
use ore_api::{consts::*, state::*};
use solana_sdk::signature::{Keypair, Signer};
use spl_associated_token_account_client::address::get_associated_token_address as ata;
use support::*;
use uore_epoch::{client::*, MiningEpoch, Protocol, LENGTH, MIN_COMMITMENT};

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn native_round() {
    let (mut vm, owner, _, first) = demo();
    book(&mut vm, &owner, 1);
    open(&mut vm, first);
    native_reset::rehearse(
        vm,
        &owner,
        deploy(1, first),
        checkpoint(first, owner.pubkey()),
        settle(1),
    );
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn bootstrap_dust_stays_with_the_original_miner() {
    let (mut vm, owner, keeper, first) = demo();
    book(&mut vm, &owner, 1);
    open(&mut vm, first);

    // The first raw unit is entirely offset by the native minimum fee.
    send(&mut vm, &keeper, deploy(1, first));
    reset(&mut vm, first, 1);
    tx(
        &mut vm,
        &[&keeper],
        &[checkpoint(first, keeper.pubkey()), settle(1)],
        true,
    );
    let p: Protocol = local(&vm, vault().protocol);
    let day: MiningEpoch = local(&vm, epoch(1));
    assert_eq!((p.unrefined, day.dust_awards), (1, 1));
    assert_eq!(
        (supply(&vm), p.locked, day.principal, day.weight),
        (0, 0, 0, 0)
    );
    let other = commit_batches(&p, first + 1, keeper.pubkey(), 2, 1, MIN_COMMITMENT).unwrap();
    tx(&mut vm, &[&keeper], &other[0], false);
    assert!(vm.get_account(&receipt(2, keeper.pubkey())).is_none());

    // Settlement has a zero-net bootstrap path separate from admission().
    // The next award funds the reserve first, then the original receipt.
    send(&mut vm, &keeper, deploy(1, first + 1));
    reset(&mut vm, first + 1, 2 * ONE_ORE);
    send(&mut vm, &keeper, checkpoint(first + 1, keeper.pubkey()));

    // In a separate snapshot, give the old position one positive net unit.
    // This must fail the price check and leave the pending round untouched.
    let mut orphan = vm.clone();
    let mut miner = get::<Miner>(&orphan, vault().miner);
    let mut treasury = get::<Treasury>(&orphan, TREASURY_ADDRESS);
    miner.ore_refined += 1;
    treasury.total_refined += 1;
    set(&mut orphan, vault().miner, miner);
    set(&mut orphan, TREASURY_ADDRESS, treasury);
    let attempt = solana_sdk::transaction::Transaction::new_signed_with_payer(
        &[settle(1)],
        Some(&keeper.pubkey()),
        &[&keeper],
        orphan.latest_blockhash(),
    );
    let err = orphan.send_transaction(attempt).unwrap_err();
    assert!(err
        .meta
        .logs
        .iter()
        .any(|l| l.contains("Error Code: Price.")));
    assert_eq!(supply(&orphan), 0);
    assert_eq!(
        orphan.get_account(&vault().protocol),
        vm.get_account(&vault().protocol)
    );
    assert_eq!(orphan.get_account(&epoch(1)), vm.get_account(&epoch(1)));

    send(&mut vm, &keeper, settle(1));
    let raw = 2 * ONE_ORE + 1;
    let net = raw - raw / 10;
    let day: MiningEpoch = local(&vm, epoch(1));
    assert_eq!(supply(&vm), net);
    assert_eq!(balance(&vm, pda(&[b"permanent"])), ONE_ORE);
    assert_eq!(balance(&vm, pda(&[b"principal"])), net - ONE_ORE);
    assert_eq!((day.principal, day.weight), (net - ONE_ORE, 0));
    assert_eq!(day.outstanding, 1);
    tx(&mut vm, &[&keeper], &other[0], true);
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn minimum_commitment_covers_a_full_mining_day() {
    let (mut vm, owner, keeper, first) = demo();
    let p: Protocol = local(&vm, vault().protocol);
    let booking = commit_batches(&p, p.genesis, owner.pubkey(), 1, 1, MIN_COMMITMENT).unwrap();
    tx(&mut vm, &[&owner], &booking[0], true);
    let target = local::<MiningEpoch>(&vm, epoch(1)).target;
    assert_eq!(target, 85_875);
    open(&mut vm, first);
    for i in 0..LENGTH {
        let round = first + i;
        // Neither the former boundary nor the last eligible round permits early refunds.
        if i == 1_000 || i == LENGTH - 1 {
            tx(&mut vm, &[&keeper], &[finish(1, None)], false);
            tx(
                &mut vm,
                &[&keeper],
                &[refund_instruction(1, owner.pubkey())],
                false,
            );
        }
        send(&mut vm, &keeper, deploy(1, round));
        let gross = local::<Protocol>(&vm, vault().protocol).gross;
        assert!(gross > 0 && gross <= target && gross.is_multiple_of(25));
        reset(&mut vm, round, ONE_ORE / 100);
        tx(
            &mut vm,
            &[&keeper],
            &[checkpoint(round, keeper.pubkey()), settle(1)],
            true,
        );
    }
    send(&mut vm, &keeper, finish(1, None));
    let day: MiningEpoch = local(&vm, epoch(1));
    assert!(day.complete && day.deployed > u128::from(MIN_COMMITMENT));
    assert_eq!(
        day.deployed - day.returned,
        u128::from(MIN_COMMITMENT - day.remaining)
    );
    let before = vm.get_balance(&owner.pubkey()).unwrap();
    send(&mut vm, &keeper, refund_instruction(1, owner.pubkey()));
    assert_eq!(
        vm.get_balance(&owner.pubkey()).unwrap(),
        before + day.remaining
    );
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn resume_booking_collect_and_refund() {
    let (vm, owner, payer, first) = demo();
    let user = owner.pubkey();
    let mut rpc = Endpoint::new(vm);
    let ids = [1, 2, 3, 4, 5, 6, 7];
    let request = Request {
        owner: user,
        payer: payer.pubkey(),
        ids: &ids,
        action: Intent::Book {
            lamports: 1_000_000_000,
        },
        memo: None,
        limits: Limits::default(),
    };
    let memo = "M".repeat(220);
    let small = Request {
        memo: Some(&memo),
        ..request
    }
    .next(&mut rpc, 0)
    .unwrap();
    assert!(small.batch.len() < 4 && !small.batch.is_empty());
    let batch = request.next(&mut rpc, 0).unwrap();
    assert_eq!(batch.batch.len(), 4);
    assert_eq!(batch.total_commitment().unwrap(), 4_000_000_000);
    assert_eq!(batch.remaining, [5, 6, 7]);
    let costs = batch.pending_funding.as_ref().unwrap();
    assert_eq!((costs.epochs, costs.openings, costs.shared), (7, 0, 0));
    assert_eq!(costs.commitment, 7_000_000_000);
    assert_eq!(
        costs.receipts,
        7 * (batch.total_account_funding().unwrap() / 4)
    );
    assert_eq!(costs.debit_before_fees, costs.commitment + costs.receipts);
    let four = batch.envelope.unwrap();
    sign(&mut rpc, &four, &[&owner, &payer]);
    // Resume the original IDs after a lost UI session. A changed amount or missed
    // ID must never silently alter the requested schedule.
    assert!(Request {
        action: Intent::Book {
            lamports: 2_000_000_000
        },
        ..request
    }
    .next(&mut rpc, 1)
    .is_err());
    assert!(Request {
        ids: &[1, 1],
        ..request
    }
    .next(&mut rpc, 0)
    .is_err());
    let mut late = Endpoint::new(rpc.vm.clone());
    open(&mut late.vm, first + 4 * LENGTH);
    assert!(request.next(&mut late, 0).is_err());
    let batch = request.next(&mut rpc, 1).unwrap();
    assert_eq!(batch.already_booked, [1, 2, 3, 4]);
    assert_eq!(batch.batch.len(), 3);
    sign(&mut rpc, &batch.envelope.unwrap(), &[&owner, &payer]);
    assert!(request.next(&mut rpc, 1).unwrap().envelope.is_none());
    for &id in &ids {
        let round = first + LENGTH * (id - 1);
        open(&mut rpc.vm, round);
        send(&mut rpc.vm, &payer, deploy(id, round));
        reset(&mut rpc.vm, round, 4 * ONE_ORE);
        tx(
            &mut rpc.vm,
            &[&payer],
            &[checkpoint(round, payer.pubkey()), settle(id)],
            true,
        );
        open(&mut rpc.vm, round + LENGTH);
        let tail = local::<Protocol>(&rpc.vm, vault().protocol).tail;
        send(&mut rpc.vm, &payer, finish(id, (tail > 0).then_some(tail)));
        gain(&mut rpc.vm);
        send(&mut rpc.vm, &payer, sync_instruction());
    }
    let dest = ata(&user, &vault().mint);
    let collect = Request {
        action: Intent::Collect {
            destination: dest,
            principal: true,
            rewards: true,
        },
        ..request
    };
    let mut singles = rpc.vm.clone();
    for &id in &ids {
        send(
            &mut singles,
            &owner,
            batches(user, dest, &[id], Action::CollectAll)[0][0].clone(),
        )
    }
    let group = collect.next(&mut rpc, 1).unwrap();
    let payout = group
        .batch
        .iter()
        .map(|i| i.principal + i.rewards)
        .sum::<u64>();
    let env = group.envelope.unwrap();
    assert!(group.batch.iter().any(|item| item.rewards > 0));
    assert_eq!(group.batch.len(), 7);
    sign(&mut rpc, &env, &[&owner, &payer]);
    assert_eq!(balance(&rpc.vm, dest), payout);
    assert!(collect.next(&mut rpc, 1).unwrap().envelope.is_none());
    let refund = Request {
        action: Intent::Refund,
        ..request
    };
    let group = refund.next(&mut rpc, 1).unwrap();
    assert_eq!(group.batch.len(), 7);
    let env = group.envelope.unwrap();
    assert_eq!(env.tx.signatures.len(), 1);
    sign(&mut rpc, &env, &[&payer]);
    assert!(refund.next(&mut rpc, 1).unwrap().envelope.is_none());
    for id in ids {
        send(&mut singles, &payer, refund_instruction(id, user));
        for key in [
            receipt(id, user),
            epoch(id),
            budget(id),
            dest,
            vault().mint,
            vault().protocol,
            vault().rebates,
            pda(&[b"principal"]),
        ] {
            assert_eq!(singles.get_account(&key), rpc.vm.get_account(&key));
        }
    }
    assert!(group.batch.iter().all(|item| item.refund > 0));
    assert!(local::<Protocol>(&rpc.vm, vault().protocol).active_weight > 0);
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn keeper_handoff_and_external_checkpoint() {
    let (mut primary, user, key, round) = prepared();
    let d = tempfile::tempdir().unwrap();
    let run1 = || Runner::open(&d.path().join("one"), "test", &key, policy()).unwrap();
    let mut a = run1();
    assert!(Runner::open(&d.path().join("one"), "test", &key, policy()).is_err());
    assert!(matches!(
        a.tick(&mut primary, &key, false).unwrap(),
        Outcome::Simulated(Work::Deploy { .. })
    ));
    assert_eq!(primary.sends, 0);
    primary.lost_response = true;
    assert!(a.tick(&mut primary, &key, true).is_err());
    drop(a);
    let mut a = run1();
    assert!(matches!(
        a.tick(&mut primary, &key, true).unwrap(),
        Outcome::Observed(Work::Deploy { .. })
    ));
    assert_eq!(primary.sends, 1);
    reset(&mut primary.vm, round, 10 * ONE_ORE);
    let mut board = get::<Board>(&primary.vm, BOARD_ADDRESS);
    board.end_slot = u64::MAX;
    set(&mut primary.vm, BOARD_ADDRESS, board);
    let mut backup = Endpoint::new(primary.vm.clone());
    primary.offline = true;
    assert!(a.tick(&mut primary, &key, true).is_err());
    let cold = Keypair::new();
    fund(&mut backup.vm, cold.pubkey());
    let mut b = Runner::open(&d.path().join("two"), "test", &cold, policy()).unwrap();
    assert_eq!(
        step(&mut b, &mut backup, &cold),
        Work::Pair { round, epoch: 1 }
    );
    let p: Protocol = local(&backup.vm, vault().protocol);
    assert_eq!((p.last_settled, p.deployed_round), (round, 0));
    assert_eq!(supply(&backup.vm), 9 * ONE_ORE);
    assert!(matches!(
        b.tick(&mut backup, &cold, true).unwrap(),
        Outcome::Quiet(_)
    ));
    assert_eq!(backup.sends, 1);
    primary.offline = false;
    primary.lost_response = false;
    primary.vm = backup.vm.clone();
    assert!(matches!(
        a.tick(&mut primary, &key, true).unwrap(),
        Outcome::Quiet(_)
    ));
    assert_eq!(primary.sends, 1);
    open(&mut backup.vm, round + 1);
    assert!(matches!(
        step(&mut b, &mut backup, &cold),
        Work::Deploy { .. }
    ));
    reset(&mut backup.vm, round + 1, 0);
    backup.reject_pair = true;
    assert_eq!(
        step(&mut b, &mut backup, &cold),
        Work::Checkpoint(round + 1)
    );
    assert_eq!(
        step(&mut b, &mut backup, &cold),
        Work::Settle {
            round: round + 1,
            epoch: 1
        }
    );
    assert_eq!(supply(&backup.vm), 9 * ONE_ORE);
    backup.reject_pair = false;
    step(&mut b, &mut backup, &cold);
    reset(&mut backup.vm, round + 2, 2 * ONE_ORE);
    send(
        &mut backup.vm,
        &user,
        ore_api::sdk::checkpoint(user.pubkey(), vault().authority, round + 2),
    );
    assert!(matches!(
        step(&mut b, &mut backup, &cold),
        Work::Settle { .. }
    ));
    assert_eq!(supply(&backup.vm), 108 * ONE_ORE / 10);
}
#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn independent_holder_quote() {
    let (mut vm, owner, op, first) = demo();
    let v = vault();
    let holder = op.pubkey();
    user_tokens(&mut vm, &op);
    book(&mut vm, &owner, 1);
    open(&mut vm, first);
    send(&mut vm, &op, deploy(1, first));
    reset(&mut vm, first, 4 * ONE_ORE);
    send(&mut vm, &op, checkpoint(first, holder));
    let mut rpc = Endpoint::new(vm);
    let at = rpc.slot();
    assert!(preview_redemption(&mut rpc, holder, 10, at + 100, at)
        .err()
        .unwrap()
        .to_string()
        .contains("settle credited"));
    send(&mut rpc.vm, &op, settle(1));
    let origin = ata(&owner.pubkey(), &v.mint);
    let shares = ata(&holder, &v.mint);
    let ore = ata(&holder, &MINT_ADDRESS);
    send(
        &mut rpc.vm,
        &owner,
        batches(owner.pubkey(), origin, &[1], Action::CollectAll)[0][0].clone(),
    );
    send(
        &mut rpc.vm,
        &owner,
        spl_token::instruction::transfer(&TOKEN, &origin, &shares, &owner.pubkey(), &[], ONE_ORE)
            .unwrap(),
    );
    assert!(rpc.vm.get_account(&receipt(1, holder)).is_none());
    let original = rpc.vm.get_account(&receipt(1, owner.pubkey())).unwrap();
    assert!(preview_redemption(&mut rpc, holder, 10, at - 1, at).is_err());
    assert!(preview_redemption(&mut rpc, holder, 0, at + 100, at).is_err());
    assert!(preview_redemption(&mut rpc, holder, 10_000, at + 100, at).is_err());
    let mut altered = Endpoint::new(rpc.vm.clone());
    let mut invalid = altered.vm.get_account(&ore).unwrap();
    invalid.data[32..64].copy_from_slice(owner.pubkey().as_ref());
    altered.vm.set_account(ore, invalid).unwrap();
    assert!(preview_redemption(&mut altered, holder, 10, at + 100, at).is_err());
    let e = preview_redemption(&mut rpc, holder, 10, at + 100, at).unwrap();
    assert_eq!(
        (e.source, e.destination, e.slot, e.funded),
        (shares, ore, at, 0)
    );
    let before = supply(&rpc.vm);
    let reserve = balance(&rpc.vm, pda(&[b"permanent"]));
    assert_eq!(reserve, ONE_ORE);
    let liquid = balance(&rpc.vm, ore);
    sign(&mut rpc, &e.envelope, &[&op]);
    assert_eq!(balance(&rpc.vm, ore), liquid + e.quote.ore_out);
    assert_eq!(supply(&rpc.vm), before - e.quote.shares_in);
    assert_eq!(balance(&rpc.vm, shares), ONE_ORE - e.quote.shares_in);
    assert_eq!(balance(&rpc.vm, pda(&[b"permanent"])), reserve);
    assert_eq!(
        rpc.vm.get_account(&receipt(1, owner.pubkey())).unwrap(),
        original
    );
}
