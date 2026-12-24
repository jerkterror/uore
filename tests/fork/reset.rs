//! Execute ORE's actual Deploy, Reset, Checkpoint and ClaimORE with captured
//! Entropy and ORE Mint programs. Only the starting round and entropy provider
//! inputs are local fixtures. No writes to round outcomes or miner rewards.
use super::*;
use entropy_api::state::Var;
use solana_program::{hash::Hash, keccak, slot_hashes::SlotHashes};
use uore::state::{PILOT_FUNDING_SLOTS, PILOT_MINING_SLOTS, PILOT_SPEND_CAP};

const PILOT_SO: &str = "target/pilot/uore.so";
const SEED: [u8; 32] = [42; 32];

fn build_pilot(sponsor: Option<Pubkey>) {
    // Only this fresh key's public half goes to the compiler.
    let mut cargo = std::process::Command::new("cargo");
    if let Some(key) = sponsor {
        cargo.env("UORE_PILOT_SPONSOR", key.to_string());
    } else {
        cargo.env_remove("UORE_PILOT_SPONSOR");
    }
    assert!(cargo
        .args([
            "build-sbf",
            "--tools-version",
            "v1.57",
            "--features",
            "pilot",
            "--sbf-out-dir",
            "target/pilot",
            "--",
            "--locked"
        ])
        .status()
        .unwrap()
        .success());
}

pub(super) fn open_round(vm: &mut LiteSVM, caller: &Keypair, slot: u64, seed: [u8; 32]) -> Board {
    // Start at a round boundary without touching a real miner's position.
    let mut board = read::<Board>(vm, BOARD_ADDRESS);
    board.start_slot = slot;
    board.end_slot = u64::MAX;
    set_ore(vm, BOARD_ADDRESS, board);
    set_ore(
        vm,
        round_pda(board.round_id).0,
        Round {
            id: board.round_id,
            closes_at: u64::MAX,
            rent_payer: caller.pubkey(),
            ..Round::zeroed()
        },
    );
    // Supply a completed prior Entropy variable with a local commitment.
    // The first outside miner invokes Entropy Next through ORE.
    let mut account = vm.get_account(&VAR_ADDRESS).unwrap();
    let mut var = read::<Var>(vm, VAR_ADDRESS);
    assert_eq!(var.authority, BOARD_ADDRESS);
    var.provider = caller.pubkey();
    var.start_at = slot - 2;
    var.end_at = slot - 1;
    var.seed = keccak::hash(&seed).to_bytes();
    var.value = [1; 32];
    var.slot_hash = [2; 32];
    var.samples = 10;
    account.data[8..].copy_from_slice(bytemuck::bytes_of(&var));
    vm.set_account(VAR_ADDRESS, account).unwrap();
    run(
        vm,
        caller,
        sdk::deploy(
            caller.pubkey(),
            caller.pubkey(),
            100,
            board.round_id,
            [true; 25],
        ),
    );
    let open = read::<Board>(vm, BOARD_ADDRESS);
    assert_eq!(
        open.end_slot,
        slot + read::<Config>(vm, CONFIG_ADDRESS).protocol.round_slots
    );
    assert_eq!(read::<Var>(vm, VAR_ADDRESS).value, [0; 32]);
    open
}

pub(super) fn reveal(vm: &mut LiteSVM, caller: &Keypair, end: u64, seed: [u8; 32]) {
    vm.warp_to_slot(end + 1);
    vm.set_sysvar(&SlotHashes::new(&[(end, Hash::new_from_array([7; 32]))]));
    run(
        vm,
        caller,
        entropy_api::sdk::sample(caller.pubkey(), VAR_ADDRESS),
    );
    run(
        vm,
        caller,
        entropy_api::sdk::reveal(caller.pubkey(), VAR_ADDRESS, seed),
    );
    let var = read::<Var>(vm, VAR_ADDRESS);
    assert_eq!(var.slot_hash, [7; 32]);
    assert_ne!(var.value, [0; 32]);
}

pub(super) fn reset_round(
    vm: &mut LiteSVM,
    caller: &Keypair,
    k: &Addresses,
    board: Board,
    slot: u64,
) -> Round {
    vm.warp_to_slot(slot);
    let id = board.round_id;
    let var = read::<Var>(vm, VAR_ADDRESS);
    let round = read::<Round>(vm, round_pda(id).0);
    assert_eq!(round.entropy, [0; 32]);
    // ORE checks the nominated miner against cumulative deployment intervals.
    let draw = Round {
        entropy: var.value,
        ..round
    };
    let rng = draw.rng().unwrap();
    let square = draw.winning_square(rng);
    let outside = read::<Miner>(vm, miner_pda(caller.pubkey()).0);
    let top = if draw.top_miner_sample(rng, square) < outside.sol[square] {
        caller.pubkey()
    } else {
        k.signer
    };
    let mint = |vm: &LiteSVM| {
        spl_token::state::Mint::unpack(&vm.get_account(&MINT_ADDRESS).unwrap().data)
            .unwrap()
            .supply
    };
    let supply_before = mint(vm);
    let tokens_before = token(vm, treasury_tokens_address()).amount;
    let ix = sdk::reset(caller.pubkey(), ADMIN_FEE_COLLECTOR, id, top);
    let meta =
        send(vm, caller, ix).unwrap_or_else(|e| panic!("{:?}\n{}", e.err, e.meta.pretty_logs()));
    let finished = read::<Round>(vm, round_pda(id).0);
    assert_eq!(finished.entropy, var.value);
    let minted = mint(vm) - supply_before;
    assert!(minted > 0 && finished.top_miner_reward() > 0);
    assert_eq!(
        minted,
        token(vm, treasury_tokens_address()).amount - tokens_before
    );
    assert_eq!(
        read::<ore_mint_api::state::Authority>(vm, ore_mint_api::state::authority_pda().0)
            .last_mint_at,
        slot
    );
    assert_eq!(read::<Board>(vm, BOARD_ADDRESS).round_id, id + 1);
    assert_eq!(read::<Round>(vm, round_pda(id + 1).0).id, id + 1);
    assert!(finished.closes_at >= slot + ONE_DAY_SLOTS);
    println!(
        "ORE reset round={id} slot={slot} minted={minted} closes_at={} CU={}",
        finished.closes_at, meta.compute_units_consumed
    );
    finished
}

#[test]
#[ignore = "requires captured ORE, Entropy and ORE Mint programs and the SBF compiler"]
fn sponsor_pilot() {
    let sponsor = Keypair::new();
    let caller = Keypair::new();
    let k = Addresses::new(PROGRAM);
    let wallet = Some(sponsor.pubkey());
    build_pilot(None);
    let (mut unconfigured, slot) = fork(PILOT_SO, true);
    unconfigured.warp_to_slot(slot);
    unconfigured
        .airdrop(&sponsor.pubkey(), 2_000_000_000)
        .unwrap();
    let denied = send(
        &mut unconfigured,
        &sponsor,
        k.instruction(Initialize, wallet).unwrap(),
    )
    .unwrap_err();
    assert_eq!(
        denied.err,
        solana_sdk::transaction::TransactionError::InstructionError(
            0,
            solana_program::instruction::InstructionError::Custom(
                uore::Error::SponsorRequired as u32
            )
        )
    );

    build_pilot(wallet);
    let (mut vm, slot) = fork(PILOT_SO, true);
    vm.warp_to_slot(slot);
    for u in [&sponsor, &caller] {
        vm.airdrop(&u.pubkey(), 2_000_000_000).unwrap();
    }
    assert!(send(
        &mut vm,
        &caller,
        k.instruction(Initialize, Some(caller.pubkey())).unwrap()
    )
    .is_err());
    run(
        &mut vm,
        &sponsor,
        k.instruction(Initialize, wallet).unwrap(),
    );
    let rent = vm.get_balance(&k.signer).unwrap();
    let setup_rent: u64 = [
        k.vault,
        k.signer,
        k.mint,
        k.shares(k.signer),
        k.ore(k.signer),
    ]
    .into_iter()
    .map(|key| vm.get_balance(&key).unwrap())
    .sum();
    let t = vault(&vm, &k).terms;
    assert_eq!(t.sponsor, wallet);
    assert_eq!(t.funding_start, slot);
    assert_eq!(t.funding_end, slot + PILOT_FUNDING_SLOTS);
    assert_eq!(t.mining_end, t.funding_end + PILOT_MINING_SLOTS);
    assert_eq!(t.spend_cap(), PILOT_SPEND_CAP);
    let subscribe = |u: &Keypair, lamports| {
        k.instruction(Subscribe { lamports }, Some(u.pubkey()))
            .unwrap()
    };
    assert!(send(&mut vm, &caller, subscribe(&caller, MINIMUM)).is_err());
    for amount in [MINIMUM - 1, MINIMUM + 1] {
        assert!(send(&mut vm, &sponsor, subscribe(&sponsor, amount)).is_err());
    }
    let mut unfunded = vm.clone();
    unfunded.warp_to_slot(t.funding_end);
    assert!(send(&mut unfunded, &sponsor, subscribe(&sponsor, MINIMUM)).is_err());
    run(&mut unfunded, &caller, k.instruction(Settle, None).unwrap());
    assert_eq!(supply(&unfunded, &k), 0);
    vm.warp_to_slot(t.funding_end - 1);
    run(&mut vm, &sponsor, subscribe(&sponsor, MINIMUM));
    let receipt_rent = vm.get_balance(&k.receipt(sponsor.pubkey())).unwrap();
    println!("pilot setup_rent={setup_rent} receipt_rent={receipt_rent}");
    assert!(send(&mut vm, &sponsor, subscribe(&sponsor, MINIMUM)).is_err());
    let mut skipped = vm.clone();
    skipped.warp_to_slot(t.mining_end);
    run(&mut skipped, &caller, k.instruction(Settle, None).unwrap());
    run(
        &mut skipped,
        &sponsor,
        k.instruction(Collect, wallet).unwrap(),
    );
    assert_eq!(vault(&skipped, &k).refunds_paid, MINIMUM);
    assert_eq!(skipped.get_balance(&k.signer).unwrap(), rent);
    assert_eq!(vm.get_balance(&k.signer).unwrap(), rent + MINIMUM);

    vm.warp_to_slot(t.funding_end);
    let board = open_round(&mut vm, &caller, t.funding_end, SEED);
    let id = board.round_id;
    run(
        &mut vm,
        &caller,
        k.instruction(Deploy { round: id }, None).unwrap(),
    );
    let spent = vault(&vm, &k).spent;
    assert!(spent > 25_000_000 && spent <= PILOT_SPEND_CAP);
    assert_eq!(vm.get_balance(&k.signer).unwrap(), rent + MINIMUM - spent);
    reveal(&mut vm, &caller, board.end_slot, SEED);
    let reset_at = board.end_slot
        + read::<Config>(&vm, CONFIG_ADDRESS)
            .protocol
            .intermission_slots;
    let mut delayed = vm.clone();
    let round = reset_round(&mut vm, &caller, &k, board, reset_at);
    let mut expired = vm.clone();
    let checkpoint = sdk::checkpoint(caller.pubkey(), k.signer, id);
    let settle = k.instruction(Settle, None).unwrap();
    let claim = k.instruction(ClaimSol, wallet).unwrap();
    let collect = k.instruction(Collect, wallet).unwrap();
    let miner = |vm: &LiteSVM| read::<Miner>(vm, miner_pda(k.signer).0);
    run(&mut vm, &caller, checkpoint.clone());
    assert_eq!(miner(&vm).checkpoint_id, id);
    let returned = vm.get_balance(&k.signer).unwrap() - (rent + MINIMUM - spent);
    assert!(returned > 0);
    let expected = MINIMUM - spent + returned;
    // Start the next round while the mining window is still open. The
    // pilot must refuse a second deployment even after a good checkpoint.
    let mut next = vm.clone();
    assert!(reset_at + 1 < t.mining_end);
    next.warp_to_slot(reset_at + 1);
    run(
        &mut next,
        &caller,
        sdk::checkpoint(caller.pubkey(), caller.pubkey(), id),
    );
    run(
        &mut next,
        &caller,
        sdk::deploy(caller.pubkey(), caller.pubkey(), 100, id + 1, [true; 25]),
    );
    let attempt = send(
        &mut next,
        &caller,
        k.instruction(Deploy { round: id + 1 }, None).unwrap(),
    )
    .unwrap_err();
    assert_eq!(
        attempt.err,
        solana_sdk::transaction::TransactionError::InstructionError(
            0,
            solana_program::instruction::InstructionError::Custom(uore::Error::WrongPhase as u32)
        )
    );
    assert_eq!(next.get_balance(&k.signer), vm.get_balance(&k.signer));
    vm.warp_to_slot(t.mining_end - 1);
    assert!(send(&mut vm, &sponsor, claim.clone()).is_err());
    assert!(send(&mut vm, &caller, settle.clone()).is_err());
    vm.warp_to_slot(t.mining_end);
    run(&mut vm, &caller, settle.clone());
    let issued = supply(&vm, &k);
    if round.winner == k.signer || round.winner == SPLIT_ADDRESS {
        assert!(issued > 0);
    }
    assert_eq!(vault(&vm, &k).refund_pool, expected);
    println!("pilot spent={spent} checkpoint_return={returned} refund={expected} shares={issued}");
    // Missed checkpoint forfeits returns. Unspent SOL remains claimable.
    expired.warp_to_slot(round.closes_at);
    run(&mut expired, &sponsor, claim.clone());
    run(&mut expired, &caller, checkpoint.clone());
    run(&mut expired, &caller, settle.clone());
    run(&mut expired, &sponsor, collect.clone());
    assert_eq!(vault(&expired, &k).refunds_paid, MINIMUM - spent);
    assert_eq!(supply(&expired, &k), 0);
    assert_eq!(expired.get_balance(&k.signer).unwrap(), rent);

    // Even after the original expiry, a delayed reset extends the deadline.
    delayed.warp_to_slot(t.mining_end);
    run(&mut delayed, &caller, checkpoint.clone());
    assert_ne!(miner(&delayed).checkpoint_id, id);
    assert!(send(&mut delayed, &caller, settle.clone()).is_err());
    run(&mut delayed, &sponsor, claim.clone());
    assert_eq!(delayed.get_balance(&k.signer).unwrap(), rent);
    assert_eq!(vault(&delayed, &k).refunds_paid, MINIMUM - spent);
    assert!(send(&mut delayed, &sponsor, claim).is_err());
    let late = round.closes_at + 100;
    reset_round(&mut delayed, &caller, &k, board, late);
    run(&mut delayed, &caller, checkpoint.clone());
    assert_eq!(miner(&delayed).checkpoint_id, id);
    run(&mut delayed, &caller, checkpoint);
    assert_eq!(delayed.get_balance(&k.signer).unwrap(), rent + returned);
    run(&mut delayed, &caller, settle);
    assert_eq!(supply(&delayed, &k), issued);
    assert_eq!(vault(&delayed, &k).refund_pool, expected);

    for bank in [&mut vm, &mut delayed] {
        atas(bank, &k, &sponsor);
        run(bank, &sponsor, collect.clone());
        assert_eq!(bank.get_balance(&k.signer).unwrap(), rent);
        assert_eq!(vault(bank, &k).refunds_paid, expected);
        assert_eq!(shares(bank, &k, sponsor.pubkey()), issued);
        if issued > 0 {
            let redeem = Redeem(Redemption {
                bps: 10_000,
                max_shares_in: issued,
                min_ore_out: issued,
                expiry_slot: bank.get_sysvar::<Clock>().slot + 10,
            });
            run(bank, &sponsor, k.instruction(redeem, wallet).unwrap());
            assert_eq!(token(bank, k.ore(sponsor.pubkey())).amount, issued);
        }
        assert_eq!(vault(bank, &k).status, Status::Closed);
        assert_eq!(supply(bank, &k), 0);
    }
}
