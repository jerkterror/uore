//! Compare unequal receipts against the same independently priced history.
use super::*;

#[derive(Clone, Copy)]
enum Collection {
    Early,
    Late,
    Mixed,
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn many_receipts_and_payment_orders() {
    let (mut vm, a, b, k, second) = pool();
    let v = vault();
    let id = DAY + 1;
    let round = second + LENGTH;
    const N: usize = 31;
    // B booked this day in pool(). Vary the other amounts deterministically
    // so proportional claims rarely divide evenly.
    let mut wallets = vec![(b, B)];
    commit(&mut vm, &a, id, 23_171_819);
    wallets.push((a, 23_171_819));
    for i in 2..N as u64 {
        let who = Keypair::new();
        fund(&mut vm, who.pubkey());
        user_tokens(&mut vm, &who);
        let amount = MIN_COMMITMENT + ((i * 39_779_213 + 31_301) % 890_999_993);
        commit(&mut vm, &who, id, amount);
        wallets.push((who, amount));
    }
    let committed: u64 = wallets.iter().map(|(_, amount)| amount).sum();
    let right = |pot: u64, amt: u64| -> u64 {
        (u128::from(pot) * u128::from(amt) / u128::from(committed)) as u64
    };
    open(&mut vm, round);
    send(&mut vm, &k, finish(DAY, None));
    assert_eq!(day(&vm, id).committed, committed);
    let initial: Vec<_> = wallets
        .iter()
        .map(|(who, _)| {
            (
                sol(&vm, who.pubkey()),
                sol(&vm, receipt(id, who.pubkey())),
                balance(&vm, shares(who)),
            )
        })
        .collect();
    let rent = sol(&vm, budget(id)) - committed;
    let held_before = balance(&vm, pda(&[b"principal"]));
    mine(&mut vm, &k, id, round, 3 * ONE_ORE);
    // A third party checkpoints the second award. Freeze all schedules at
    // recovery, before the keeper can recognize the extra SOL and principal.
    send(&mut vm, &k, deploy(id, round + 1));
    reset(&mut vm, round + 1, 2 * ONE_ORE);
    send(
        &mut vm,
        &k,
        ore_api::sdk::checkpoint(k.pubkey(), v.authority, round + 1),
    );
    let p = protocol(&vm);
    time(&mut vm, p.progress_at + HALT);
    let ore = vm.get_account(&v.ore_data).unwrap();
    change_ore_slot(&mut vm);
    send(&mut vm, &k, recover_instruction(id));
    let early = day(&vm, id);
    let mut previous = None;
    for schedule in [Collection::Early, Collection::Late, Collection::Mixed] {
        let mut bank = vm.clone();
        let order: Vec<_> = (0..N)
            .map(|n| match schedule {
                Collection::Early => n,
                Collection::Late => N - 1 - n,
                // Coprime stride visits each of the 31 wallets exactly once.
                Collection::Mixed => (n * 7 + 2) % N,
            })
            .collect();
        let collect_early = |step: usize, every: usize| match schedule {
            Collection::Early => true,
            Collection::Late => false,
            Collection::Mixed => step.is_multiple_of(every),
        };
        for (step, &i) in order.iter().enumerate() {
            let (who, amount) = &wallets[i];
            if collect_early(step, 2) {
                pay(&mut bank, &k, id, who, right(early.remaining, *amount));
                tx(
                    &mut bank,
                    &[&k, who],
                    &[collect(who, id, Action::CollectPrincipal)],
                    true,
                );
                assert_eq!(
                    balance(&bank, shares(who)) - initial[i].2,
                    right(early.principal, *amount)
                );
            }
        }
        check_budget(&bank, id, rent);
        bank.set_account(v.ore_data, ore.clone()).unwrap();
        send(&mut bank, &k, settle(id));
        send(&mut bank, &k, finish(id, None));
        gain(&mut bank);
        send(&mut bank, &k, sync_instruction());
        for (step, &i) in order.iter().enumerate() {
            if collect_early(step, 3) {
                let (who, _) = &wallets[i];
                tx(
                    &mut bank,
                    &[&k, who],
                    &[collect(who, id, Action::CollectMiningRewards)],
                    true,
                );
            }
        }
        gain(&mut bank);
        send(&mut bank, &k, sync_instruction());
        let e = day(&bank, id);
        time(&mut bank, e.expires + 10 * 365 * 86_400);
        change_ore_slot(&mut bank);
        send(&mut bank, &k, expire(id));
        let earned = accrued_at(&e, day(&bank, id).end_index);
        assert!(earned > 0 && e.principal > early.principal && e.remaining > early.remaining);
        let mut history = vec![(0, 0); N];
        for &i in order.iter().rev() {
            let (who, amount) = &wallets[i];
            let refund = right(e.remaining, *amount);
            let already = position(&bank, id, who).refunded_sol;
            pay(&mut bank, &k, id, who, refund - already);
            pay(&mut bank, &k, id, who, 0);
            let ix = collect(who, id, Action::CollectAll);
            tx(&mut bank, &[&k, who], &[ix.clone(), ix], true);
            let who_principal = right(e.principal, *amount);
            let who_rewards = right(earned, *amount);
            let rec = position(&bank, id, who);
            assert_eq!(rec.collected_principal_shares, who_principal);
            assert_eq!(rec.collected_rebate_shares, who_rewards);
            release_receipt(&mut bank, &k, who, id);
            assert_eq!(
                sol(&bank, who.pubkey()),
                initial[i].0 + initial[i].1 + refund
            );
            assert_eq!(
                balance(&bank, shares(who)),
                initial[i].2 + who_principal + who_rewards
            );
            history[i] = (sol(&bank, who.pubkey()), balance(&bank, shares(who)));
        }
        let done = day(&bank, id);
        assert_eq!(done.outstanding, 0);
        check_budget(&bank, id, rent);
        // Bound the three pools separately. Index truncation can leave a
        // further raw share here, before any per-receipt division.
        let dsol = done.remaining - done.refunded;
        let dp = done.principal - done.collected_principal;
        let dr = earned - done.collected_rebate_shares;
        let di = protocol(&bank).funded - u128::from(earned);
        assert!(dsol < N as u64 && dp < N as u64 && dr < N as u64 && di <= 1);
        assert_eq!(balance(&bank, pda(&[b"principal"])), held_before + dp);
        assert_eq!(u128::from(balance(&bank, v.rebates)), u128::from(dr) + di);
        let actual = (
            history,
            supply(&bank),
            done.refunded,
            done.collected_principal,
            done.collected_rebate_shares,
        );
        if let Some(ref reference) = previous {
            assert_eq!(reference, &actual);
        } else {
            previous = Some(actual)
        }
    }
}
