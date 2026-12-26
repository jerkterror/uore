//! One round using the captured native executables. The local fixtures set
//! the opening board and Entropy provider inputs only. No synthetic awards.
use super::*;
use entropy_api::state::Var;
use solana_program::{hash::Hash, keccak, slot_hashes::SlotHashes};

pub(super) fn rehearse(
    mut vm: LiteSVM,
    keeper: &Keypair,
    deploy: Instruction,
    checkpoint: Instruction,
    settle: Instruction,
) {
    let payer = keeper.pubkey();
    let vault = vault();
    let mint = ore_mint_api::state::authority_pda().0;
    let start = get::<ore_mint_api::state::Authority>(&vm, mint).last_mint_at + 1_000;
    vm.warp_to_slot(start);
    let mut board = get::<Board>(&vm, BOARD_ADDRESS);
    let id = board.round_id;
    let address = round_pda(id).0;
    board.start_slot = start;
    board.end_slot = u64::MAX;
    set(&mut vm, BOARD_ADDRESS, board);
    set(
        &mut vm,
        address,
        Round {
            id,
            closes_at: u64::MAX,
            rent_payer: payer,
            ..Round::zeroed()
        },
    );
    let seed = [42; 32];
    let mut account = vm.get_account(&VAR_ADDRESS).unwrap();
    let mut var = get::<Var>(&vm, VAR_ADDRESS);
    assert_eq!(var.authority, BOARD_ADDRESS);
    var.provider = payer;
    var.start_at = start - 2;
    var.end_at = start - 1;
    var.seed = keccak::hash(&seed).to_bytes();
    var.value = [1; 32];
    var.slot_hash = [2; 32];
    var.samples = 10;
    account.data[8..].copy_from_slice(bytemuck::bytes_of(&var));
    vm.set_account(VAR_ADDRESS, account).unwrap();

    // Only an already open round can receive the wrapper's deployment.
    run(&mut vm, keeper, deploy.clone(), false);
    run(
        &mut vm,
        keeper,
        sdk::deploy(payer, payer, 100, id, [true; 25]),
        true,
    );
    let end = get::<Board>(&vm, BOARD_ADDRESS).end_slot;
    run(&mut vm, keeper, deploy, true);
    let pending = decoded::<Protocol>(&vm, vault.protocol);
    assert_eq!(pending.deployed_round, id);

    vm.warp_to_slot(end + 1);
    vm.set_sysvar(&SlotHashes::new(&[(end, Hash::new_from_array([7; 32]))]));
    run(
        &mut vm,
        keeper,
        entropy_api::sdk::sample(payer, VAR_ADDRESS),
        true,
    );
    run(
        &mut vm,
        keeper,
        entropy_api::sdk::reveal(payer, VAR_ADDRESS, seed),
        true,
    );
    let result = Round {
        entropy: get::<Var>(&vm, VAR_ADDRESS).value,
        ..get::<Round>(&vm, address)
    };
    let rng = result.rng().unwrap();
    let square = result.winning_square(rng);
    let outside = get::<Miner>(&vm, miner_pda(payer).0);
    let top = if result.top_miner_sample(rng, square) < outside.sol[square] {
        payer
    } else {
        vault.authority
    };
    let reset_slot = end
        + get::<Config>(&vm, CONFIG_ADDRESS)
            .protocol
            .intermission_slots;
    vm.warp_to_slot(reset_slot);
    run(
        &mut vm,
        keeper,
        sdk::reset(payer, ADMIN_FEE_COLLECTOR, id, top),
        true,
    );
    let finished = get::<Round>(&vm, address);
    assert_eq!(finished.entropy, result.entropy);
    assert!(finished.top_miner_reward() > 0);
    assert_eq!(
        get::<ore_mint_api::state::Authority>(&vm, mint).last_mint_at,
        reset_slot
    );
    assert_eq!(get::<Board>(&vm, BOARD_ADDRESS).round_id, id + 1);
    assert!(finished.closes_at >= reset_slot + ONE_DAY_SLOTS);

    run(&mut vm, keeper, checkpoint, true);
    let miner = get::<Miner>(&vm, vault.miner);
    assert_eq!(miner.checkpoint_id, id);
    let returned = miner.lifetime_returned_sol;
    assert!(returned > 0 && returned < pending.gross);
    assert_eq!(
        vm.get_balance(&vault.authority).unwrap(),
        pending.authority_after_deploy + returned
    );
    run(&mut vm, keeper, settle, true);
    let e = decoded::<MiningEpoch>(&vm, epoch(1));
    assert_eq!(e.returned, u128::from(returned));
    assert_eq!(e.remaining, e.committed - pending.gross + returned);
    assert_eq!(
        vm.get_balance(&vault.authority).unwrap(),
        pending.authority_after_deploy
    );
    let treasury = get::<Treasury>(&vm, TREASURY_ADDRESS);
    let backing = uore::accounting::Snapshot::read(reset_slot, &miner, &treasury, 0)
        .unwrap()
        .backing;
    assert_eq!(supply(&vm), backing);
    assert_eq!(e.locked + e.principal, backing);
    println!(
        "native reset round={id} gross={} returned={returned} backing={backing}",
        pending.gross
    );
}
