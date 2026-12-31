//! Reconcile a pair of overlapping reward periods from the native balances,
//! the SPL accounts and independent integer formulas for these small fixtures.
use super::*;
use liquore_accounting::Redemption;

fn reconcile_tokens(vm: &LiteSVM, a: &Keypair, b: &Keypair) {
    let locked = balance(vm, pda(&[b"permanent"]));
    assert_eq!(locked, ONE_ORE);
    let circulating = balance(vm, shares(a)) + balance(vm, shares(b));
    let principal = balance(vm, pda(&[b"principal"]));
    let rewards = balance(vm, vault().rebates);
    assert_eq!(supply(vm), locked + principal + rewards + circulating);
    let mut uncollected = 0;
    let mut paid = 0u128;
    for id in 1..=3 {
        let e = day(vm, id);
        uncollected += e.principal - e.collected_principal;
        paid += u128::from(e.collected_rebate_shares);
    }
    assert_eq!(principal, uncollected);
    assert_eq!(protocol(vm).funded, paid + u128::from(rewards));
}

fn funding_step(vm: &mut LiteSVM, k: &Keypair, binding: bool) {
    let p = protocol(vm);
    let v = vault();
    let m = get::<Miner>(vm, v.miner);
    let t = get::<Treasury>(vm, TREASURY_ADDRESS);
    let factor = t.rewards_factor.to_i80f48().to_bits() as u128;
    let seen = m.rewards_factor.to_i80f48().to_bits() as u128;
    let u = u128::from(m.ore_unrefined);
    let refined = u128::from(m.ore_refined) + (((factor - seen) * u) >> 48);
    let income = refined - u128::from(p.recognized_refined);
    assert!(m.ore_unrefined < t.total_unrefined && u >= 10);
    let net = u - u / 10 + refined;
    let weight = u128::from(p.active_weight);
    let prior = u128::from(p.cutoff_weight).max(weight);
    let target = ((factor - p.factor) * weight) >> 48;
    let ceiling = 3 * income * weight / (20 * prior);
    assert_eq!(target > ceiling, binding);
    let value = target.min(ceiling);
    let minted = value * u128::from(supply(vm)) / (net - value);
    assert!(minted > 0);
    let numerator = minted * SCALE + u128::from(p.remainder);
    let before = (supply(vm), balance(vm, v.rebates));
    send(vm, k, sync_instruction());
    let after = protocol(vm);
    assert_eq!(after.cutoff_weight, 0);
    assert_eq!(after.index, p.index + numerator / weight);
    assert_eq!(u128::from(after.remainder), numerator % weight);
    assert_eq!(after.funded, p.funded + minted);
    assert_eq!(u128::from(after.recognized_refined), refined);
    assert_eq!(after.factor, factor);
    assert_eq!(u128::from(supply(vm) - before.0), minted);
    assert_eq!(u128::from(balance(vm, v.rebates) - before.1), minted);

    let state = [v.protocol, v.mint, v.rebates].map(|key| vm.get_account(&key));
    send(vm, k, sync_instruction());
    assert_eq!(
        state,
        [v.protocol, v.mint, v.rebates].map(|key| vm.get_account(&key))
    );
}

// The same minimum-output check runs after native ClaimORE. First force a
// slippage failure and verify rollback of both programs, then redeem exactly.
fn measured_redemption(vm: &mut LiteSVM, k: &Keypair, user: &Keypair) {
    let v = vault();
    let m = get::<Miner>(vm, v.miner);
    let t = get::<Treasury>(vm, TREASURY_ADDRESS);
    let u = m.ore_unrefined;
    let r = protocol(vm).recognized_refined;
    let take_u = u * 4 / 5;
    let take_r = r * 4 / 5;
    assert!(take_u >= 10 && take_u < t.total_unrefined);
    let fee = take_u / 10;
    let output = take_u + take_r - fee;
    let supply_before = supply(vm);
    let burn = (supply_before * 4).div_ceil(5);
    let wallet = balance(vm, shares(user));
    let ore = ata(&user.pubkey(), &MINT_ADDRESS);
    let before = balance(vm, ore);
    let transient = ata(&v.authority, &MINT_ADDRESS);
    let treasury_ore = ata(&TREASURY_ADDRESS, &MINT_ADDRESS);
    let escrow_before = balance(vm, transient);
    let ix = |min_ore_out| {
        redemption(
            user.pubkey(),
            Redemption {
                bps: 8000,
                max_shares_in: burn,
                min_ore_out,
                expiry_slot: u64::MAX,
            },
        )
    };
    let keys = [
        v.protocol,
        v.miner,
        TREASURY_ADDRESS,
        treasury_ore,
        v.mint,
        v.rebates,
        shares(user),
        ore,
        transient,
    ];
    let saved = keys.map(|key| vm.get_account(&key));
    reject(vm, &[k, user], ix(output + 1), Fault::Price);
    assert_eq!(saved, keys.map(|key| vm.get_account(&key)));

    tx(vm, &[k, user], &[ix(output)], true);
    let left = get::<Miner>(vm, v.miner);
    let end = get::<Treasury>(vm, TREASURY_ADDRESS);
    assert_eq!(supply(vm), supply_before - burn);
    assert_eq!(balance(vm, shares(user)), wallet - burn);
    assert_eq!(balance(vm, ore), before + output);
    assert_eq!(balance(vm, transient), escrow_before);
    assert_eq!(left.ore_unrefined + left.ore_refined + output + fee, u + r);
    assert_eq!(end.total_unrefined, t.total_unrefined - take_u);
    assert_eq!(end.total_refined, t.total_refined - take_r + fee);
    // The remaining miner participates in its own fee only at a later sync.
    assert_eq!(protocol(vm).recognized_refined, left.ore_refined);
    assert_eq!(left.rewards_factor, t.rewards_factor);
    assert!(end.rewards_factor > t.rewards_factor);
}

// Each of A's three rights is positive, final and still unpaid. Exercise
// all eight payment subsets from exactly the same expired snapshot.
fn check_final_receipt(vm: &LiteSVM, k: &Keypair, a: &Keypair, refund: u64) {
    let key = receipt(DAY, a.pubkey());
    let day_before = day(vm, DAY);
    for mask in 0..8 {
        let mut bank = vm.clone();
        if mask & 1 != 0 {
            pay(&mut bank, k, DAY, a, refund);
        }
        for (flag, action) in [
            (2, Action::CollectPrincipal),
            (4, Action::CollectMiningRewards),
        ] {
            if mask & flag != 0 {
                tx(&mut bank, &[k, a], &[collect(a, DAY, action)], true);
            }
        }
        let r = position(&bank, DAY, a);
        assert_eq!(r.refunded_sol > 0, mask & 1 != 0);
        assert_eq!(r.collected_principal_shares > 0, mask & 2 != 0);
        assert_eq!(r.collected_rebate_shares > 0, mask & 4 != 0);
        if mask == 7 {
            release_receipt(&mut bank, k, a, DAY);
            assert_eq!(day(&bank, DAY).outstanding + 1, day_before.outstanding);
        } else {
            let saved = bank.get_account(&key);
            reject(
                &mut bank,
                &[k, a],
                close_receipt(DAY, a.pubkey()),
                Fault::Outstanding,
            );
            assert_eq!(bank.get_account(&key), saved);
            assert_eq!(day(&bank, DAY).outstanding, day_before.outstanding);
        }
    }
}

fn after_large_exit() -> (LiteSVM, Keypair, Keypair, Keypair, u64) {
    let (mut vm, a, b, k, round) = pool();
    mine(&mut vm, &k, DAY, round, 3 * ONE_ORE);
    open(&mut vm, round + LENGTH);
    send(&mut vm, &k, finish(DAY, None));
    let first = day(&vm, DAY);
    assert!(first.weight > 0);
    assert_eq!(first.expires, first.activated_at + TERM);
    assert_eq!(balance(&vm, vault().rebates), 0);
    gain(&mut vm);
    funding_step(&mut vm, &k, false);
    let first_index = protocol(&vm).index;
    assert!(first_index > 0);

    time(&mut vm, first.activated_at + 86_400);
    mine(&mut vm, &k, 3, round + LENGTH, 3 * ONE_ORE);
    open(&mut vm, round + 2 * LENGTH);
    send(&mut vm, &k, finish(3, Some(DAY)));
    let next = day(&vm, 3);
    assert_eq!(next.start_index, first_index);
    assert!(next.weight > 0 && next.expires > first.expires);
    let total_weight = first.weight + next.weight;
    assert_eq!(protocol(&vm).active_weight, total_weight);
    gain(&mut vm);
    funding_step(&mut vm, &k, false);

    // A leaves the day 2 principal in escrow. B transfers the entire
    // liquid position, then continues to collect on the original receipt.
    tx(
        &mut vm,
        &[&k, &a],
        &[collect(&a, 1, Action::CollectPrincipal)],
        true,
    );
    tx(
        &mut vm,
        &[&k, &b],
        &[
            collect(&b, DAY, Action::CollectPrincipal),
            collect(&b, 3, Action::CollectPrincipal),
        ],
        true,
    );
    let sold = balance(&vm, shares(&b));
    assert_eq!(sold, first.principal * 5 / 8 + next.principal);
    let transfer =
        spl_token::instruction::transfer(&TOKEN, &shares(&b), &shares(&a), &b.pubkey(), &[], sold)
            .unwrap();
    tx(&mut vm, &[&k, &b], &[transfer], true);
    assert_eq!(balance(&vm, shares(&b)), 0);
    let b_early = accrued_at(&first, protocol(&vm).index) * 5 / 8;
    assert!(b_early > 0);
    tx(
        &mut vm,
        &[&k, &b],
        &[collect(&b, DAY, Action::CollectMiningRewards)],
        true,
    );
    assert_eq!(balance(&vm, shares(&b)), b_early);
    pay(&mut vm, &k, DAY, &b, first.remaining * 5 / 8);
    reject(
        &mut vm,
        &[&k, &b],
        close_receipt(DAY, b.pubkey()),
        Fault::Outstanding,
    );
    reconcile_tokens(&vm, &a, &b);

    measured_redemption(&mut vm, &k, &a);
    reconcile_tokens(&vm, &a, &b);
    (vm, a, b, k, round)
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn overlapping_days_keep_funded_claims_after_transfer_redemption_and_expiry() {
    let (mut vm, a, b, k, _) = after_large_exit();
    let first = day(&vm, DAY);
    let next = day(&vm, 3);
    let total_weight = first.weight + next.weight;
    let b_early = position(&vm, DAY, &b).collected_rebate_shares;
    gain(&mut vm);
    // Less productive ORE now backs exactly the same active weights.
    assert_eq!(protocol(&vm).active_weight, total_weight);
    funding_step(&mut vm, &k, true);
    let end = protocol(&vm).index;
    let earned = accrued_at(&first, end);
    assert!(earned * 5 / 8 > b_early);

    time(&mut vm, first.expires);
    gain(&mut vm);
    let accounts = [
        vault().protocol,
        vault().mint,
        epoch(DAY),
        receipt(DAY, a.pubkey()),
        pda(&[b"principal"]),
        vault().rebates,
        shares(&a),
    ];
    let saved = accounts.map(|key| vm.get_account(&key));
    reject(&mut vm, &[&k], sync_instruction(), Fault::Expired);
    reject(&mut vm, &[&k], expire(3), Fault::Queue);
    // collect_all tries principal before rewards. An overdue reward must
    // roll back the principal transfer and both receipt counters.
    reject(
        &mut vm,
        &[&k, &a],
        collect(&a, DAY, Action::CollectAll),
        Fault::Expired,
    );
    assert_eq!(saved, accounts.map(|key| vm.get_account(&key)));
    send(&mut vm, &k, expire(DAY));
    assert_eq!(day(&vm, DAY).end_index, end);
    assert_eq!(protocol(&vm).active_weight, next.weight);
    assert_eq!(protocol(&vm).cutoff_weight, total_weight);
    funding_step(&mut vm, &k, true);
    let last = protocol(&vm).index;
    assert!(last > end);
    assert_eq!(day(&vm, DAY).end_index, end);

    // With native execution unavailable, no new income can be recognized.
    // Expiration, collection and refunds still work far past both deadlines.
    change_ore_slot(&mut vm);
    time(&mut vm, next.expires + 10 * 365 * 86_400);
    reject(&mut vm, &[&k], sync_instruction(), Fault::Version);
    send(&mut vm, &k, expire(3));
    assert_eq!(protocol(&vm).active_weight, 0);
    assert_eq!(day(&vm, 3).end_index, last);
    assert_eq!(
        protocol(&vm).funded,
        u128::from(balance(&vm, vault().rebates) + b_early)
    );
    check_final_receipt(&vm, &k, &a, first.remaining * 3 / 8);
    pay(&mut vm, &k, DAY, &a, first.remaining * 3 / 8);
    pay(&mut vm, &k, 3, &b, next.remaining);
    let fixed_supply = supply(&vm);
    for (user, id, principal, rewards, already) in [
        (&b, DAY, 0, earned * 5 / 8, b_early),
        (&a, DAY, first.principal * 3 / 8, earned * 3 / 8, 0),
        (&b, 3, 0, accrued_at(&next, last), 0),
    ] {
        let before = balance(&vm, shares(user));
        assert!(rewards > already);
        reject(
            &mut vm,
            &[&k, user],
            close_receipt(id, user.pubkey()),
            Fault::Outstanding,
        );
        let claim = collect(user, id, Action::CollectAll);
        tx(&mut vm, &[&k, user], &[claim.clone(), claim], true);
        assert_eq!(position(&vm, id, user).collected_rebate_shares, rewards);
        assert_eq!(
            balance(&vm, shares(user)),
            before + principal + rewards - already
        );
        assert_eq!(supply(&vm), fixed_supply);
        release_receipt(&mut vm, &k, user, id);
        reconcile_tokens(&vm, &a, &b);
    }
    assert_eq!(
        balance(&vm, pda(&[b"principal"])),
        u64::from(!first.principal.is_multiple_of(8))
    );
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn settlement_uses_surviving_supply_and_the_checkpoint_price() {
    let (mut vm, a, b, k, round) = pool();
    let v = vault();
    let principal = pda(&[b"principal"]);
    tx(
        &mut vm,
        &[&k, &a],
        &[collect(&a, 1, Action::CollectPrincipal)],
        true,
    );
    assert_eq!(balance(&vm, principal), 0);
    send(&mut vm, &k, deploy(DAY, round));
    let win = 3 * ONE_ORE;
    reset(&mut vm, round, win);
    // Before native credit the holder can exit while the round is pending.
    measured_redemption(&mut vm, &k, &a);
    let old = protocol(&vm).unrefined;
    assert_eq!(old, 2 * ONE_ORE);
    send(
        &mut vm,
        &k,
        ore_api::sdk::checkpoint(k.pubkey(), v.authority, round),
    );
    let m = get::<Miner>(&vm, v.miner);
    assert_eq!(m.ore_unrefined, old + win);
    // Now new principal is unissued. No holder can include it in a claim.
    let redeem = redemption(
        a.pubkey(),
        Redemption {
            bps: 1,
            max_shares_in: u64::MAX,
            min_ore_out: 1,
            expiry_slot: u64::MAX,
        },
    );
    reject(&mut vm, &[&k, &a], redeem, Fault::Pending);

    let initial = supply(&vm);
    let lost = ONE_ORE / 10;
    let burn =
        spl_token::instruction::burn(&TOKEN, &shares(&a), &v.mint, &a.pubkey(), &[], lost).unwrap();
    let gift = |key, amount| {
        spl_token::instruction::transfer(&TOKEN, &shares(&a), &key, &a.pubkey(), &[], amount)
            .unwrap()
    };
    tx(
        &mut vm,
        &[&k, &a],
        &[burn, gift(principal, 11), gift(v.rebates, 13)],
        true,
    );
    let surviving = supply(&vm);
    assert_eq!(surviving, initial - lost);
    let backing = |u: u64| u - u / 10 + m.ore_refined;
    let before = backing(old);
    let after = backing(old + win);
    let issued = (u128::from(after - before) * u128::from(surviving) / u128::from(before)) as u64;
    let weight = (u128::from(win) * u128::from(m.ore_refined) / u128::from(after)) as u64;
    assert!(issued > 0 && weight > 0);

    // Later income belongs to old and newly issued shares alike. Moving
    // settlement across this gain must leave the same price and receipts.
    let mut prompt = vm.clone();
    send(&mut prompt, &k, settle(DAY));
    gain(&mut prompt);
    send(&mut prompt, &k, sync_instruction());
    gain(&mut vm);
    send(&mut vm, &k, settle(DAY));
    for key in [
        v.protocol,
        v.mint,
        v.rebates,
        principal,
        epoch(DAY),
        budget(DAY),
        v.miner,
    ] {
        assert_eq!(vm.get_account(&key), prompt.get_account(&key));
    }
    let e = day(&vm, DAY);
    assert_eq!((e.principal, e.weight), (issued, weight));
    assert_eq!(
        protocol(&vm).recognized_refined,
        m.ore_refined + m.ore_unrefined / 8
    );
    assert_eq!(supply(&vm), surviving + issued);
    assert_eq!(balance(&vm, pda(&[b"permanent"])), ONE_ORE);
    assert_eq!(balance(&vm, principal), issued + 11);
    for (user, lots) in [(&b, 5), (&a, 3)] {
        let start = balance(&vm, shares(user));
        tx(
            &mut vm,
            &[&k, user],
            &[collect(user, DAY, Action::CollectAll)],
            true,
        );
        assert_eq!(balance(&vm, shares(user)) - start, issued * lots / 8);
    }
    assert_eq!(balance(&vm, v.rebates), 13);
    assert_eq!(
        balance(&vm, principal),
        11 + u64::from(!issued.is_multiple_of(8))
    );
    assert_eq!(protocol(&vm).funded, 0);
    assert_eq!(supply(&vm), surviving + issued);
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn last_holder_is_limited_by_basis_points_and_the_permanent_reserve() {
    let (mut vm, a, _, k, round) = pool();
    let v = vault();
    let wallet = shares(&a);
    let ore = ata(&a.pubkey(), &MINT_ADDRESS);
    tx(
        &mut vm,
        &[&k, &a],
        &[collect(&a, 1, Action::CollectPrincipal)],
        true,
    );
    assert_eq!(balance(&vm, wallet), 8 * ONE_ORE);
    // 8 of 9 shares, 1 of 2 shares, and all circulating shares burned.
    // In each case every other share belongs to the permanent reserve.
    for (burned, steps) in [(0, 2), (7, 1), (8, 0)] {
        let mut bank = vm.clone();
        if burned > 0 {
            let burn = spl_token::instruction::burn(
                &TOKEN,
                &wallet,
                &v.mint,
                &a.pubkey(),
                &[],
                burned * ONE_ORE,
            )
            .unwrap();
            tx(&mut bank, &[&k, &a], &[burn], true);
        }
        let claim = |bps| {
            redemption(
                a.pubkey(),
                Redemption {
                    bps,
                    max_shares_in: u64::MAX,
                    min_ore_out: 1,
                    expiry_slot: u64::MAX,
                },
            )
        };
        for _ in 0..steps {
            send(&mut bank, &k, sync_instruction());
            let p = protocol(&bank);
            let s = supply(&bank);
            let held = balance(&bank, wallet);
            let bps = held * 10_000 / s;
            assert!(bps > 0 && bps < 10_000);
            let due = (s * bps).div_ceil(10_000);
            let u = p.unrefined * bps / 10_000;
            let r = p.recognized_refined * bps / 10_000;
            let before = balance(&bank, ore);
            tx(&mut bank, &[&k, &a], &[claim((bps + 1) as u16)], false);
            tx(&mut bank, &[&k, &a], &[claim(bps as u16)], true);
            assert_eq!(balance(&bank, ore) - before, u + r - u / 10);
            assert_eq!(balance(&bank, wallet), held - due);
            assert_eq!(supply(&bank), s - due);
            assert!((held - due) * 10_000 < s);
        }
        let dust = balance(&bank, wallet);
        let s = supply(&bank);
        assert_eq!(s, ONE_ORE + dust);
        assert_eq!(dust, if burned == 0 { 9_944_000 } else { 0 });
        assert!(dust * 10_000 < s);
        tx(&mut bank, &[&k, &a], &[claim(1)], false);

        // The next award must enter at the live price even when there
        // are no user balances left. No fresh one-to-one bootstrap.
        send(&mut bank, &k, sync_instruction());
        let p = protocol(&bank);
        let old = p.unrefined - p.unrefined / 10 + p.recognized_refined;
        mine(&mut bank, &k, DAY, round, 3 * ONE_ORE);
        let expected = u128::from(27 * ONE_ORE / 10) * u128::from(s) / u128::from(old);
        assert!(expected > 0 && expected < u128::from(27 * ONE_ORE / 10));
        assert_eq!(u128::from(day(&bank, DAY).principal), expected);
        assert_eq!(supply(&bank), s + expected as u64);
        assert_eq!(balance(&bank, pda(&[b"permanent"])), ONE_ORE);
    }
}

#[test]
#[ignore = "needs the native snapshot and local SBF build"]
fn delayed_checkpoint_uses_the_original_cap_on_both_sides_of_the_win() {
    let (mut vm, a, _, k, second) = after_large_exit();
    let v = vault();
    let first = day(&vm, DAY);
    let survivor = day(&vm, 3);
    let round = second + 3 * LENGTH;
    time(&mut vm, first.expires - 3_600);
    commit(&mut vm, &a, 5, A);
    open(&mut vm, round);
    send(&mut vm, &k, deploy(5, round));
    let prior = protocol(&vm);
    let shares = u128::from(supply(&vm));
    let rewards = u128::from(balance(&vm, v.rebates));
    gain(&mut vm);
    reset(&mut vm, round, ONE_ORE / 10);
    send(
        &mut vm,
        &k,
        ore_api::sdk::checkpoint(k.pubkey(), v.authority, round),
    );
    let credited = get::<Miner>(&vm, v.miner);
    time(&mut vm, first.expires);
    gain(&mut vm);
    reject(&mut vm, &[&k], settle(5), Fault::Expired);
    assert_eq!(protocol(&vm).deployed_round, round);
    send(&mut vm, &k, expire(DAY));
    let frozen = day(&vm, DAY).end_index;
    assert_eq!(frozen, prior.index);
    let old_w = u128::from(prior.active_weight);
    let live_w = u128::from(survivor.weight);
    assert_eq!(old_w, live_w + u128::from(first.weight));

    // Each controlled factor increase is 1/8. Both segments are capped.
    // Shares from the first enter the supply used for principal pricing.
    let issue = |income: u64, backing: u64, supply: u128| {
        let q = 3 * u128::from(income) * live_w / (20 * old_w);
        assert!(q > 0 && q < live_w / 8 && q < 3 * u128::from(income) / 20);
        q * supply / (u128::from(backing) - q)
    };
    let before = prior.unrefined - prior.unrefined / 10 + credited.ore_refined;
    let after = credited.ore_unrefined - credited.ore_unrefined / 10 + credited.ore_refined;
    let earlier = issue(
        credited.ore_refined - prior.recognized_refined,
        before,
        shares,
    );
    let principal = u128::from(after - before) * (shares + earlier) / u128::from(before);
    let gain_after = credited.ore_unrefined / 8;
    let later = issue(gain_after, after + gain_after, shares + earlier + principal);
    assert!(earlier > 0 && principal > 0 && later > 0);
    send(&mut vm, &k, settle(5));
    let p = protocol(&vm);
    let funded = earlier + later;
    assert_eq!(p.active_weight, survivor.weight);
    assert_eq!(p.cutoff_weight, 0);
    assert_eq!(p.funded, prior.funded + funded);
    assert_eq!(u128::from(balance(&vm, v.rebates)), rewards + funded);
    assert_eq!(u128::from(day(&vm, 5).principal), principal);
    assert_eq!(u128::from(supply(&vm)), shares + funded + principal);
    assert_eq!(p.index, frozen + funded * SCALE / live_w);
    assert_eq!(u128::from(p.remainder), funded * SCALE % live_w);
    assert_eq!(day(&vm, DAY).end_index, frozen);
    send(&mut vm, &k, sync_instruction());
    assert_eq!(protocol(&vm).funded, p.funded);
}
