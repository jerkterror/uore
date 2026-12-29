//! Disposable test banks only. No external RPC and no real wallets.
use anchor_lang::AccountDeserialize;
use anchor_spl::token::{spl_token, ID as TOKEN};
use anyhow::{bail, ensure, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use bytemuck::{Pod, Zeroable};
use liquore_native_tests::LiteSVM;
use liquore_ops::{
    bank::{Bank, Read},
    calls::*,
    envelope::*,
};
use liquore_ops::{keeper::Work, runner::*};
use ore_api::sdk;
use ore_api::{consts::*, state::*};
use solana_sdk::{
    account::Account,
    clock::Clock,
    instruction::Instruction,
    program_pack::Pack,
    pubkey::Pubkey,
    signature::{Keypair, Signer},
    transaction::Transaction,
};
use solana_sdk::{message::Message, signature::Signature};
use spl_associated_token_account_client::{
    address::get_associated_token_address as ata,
    instruction::create_associated_token_account as create_ata,
};
use std::path::Path;
use steel::{Discriminator, Numeric};
use uore_epoch::{client::*, program_data, MiningEpoch, Protocol, ID, LENGTH};

fn fork() -> LiteSVM {
    let bytes = std::fs::read(std::env::var("FORK_JSON").unwrap()).unwrap();
    let bank: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let values = &bank["result"]["value"];
    let account = |idx: usize| {
        let v = &values[idx];
        Account {
            data: B64.decode(v["data"][0].as_str().unwrap()).unwrap(),
            lamports: v["lamports"].as_u64().unwrap(),
            owner: v["owner"].as_str().unwrap().parse().unwrap(),
            executable: v["executable"].as_bool().unwrap(),
            rent_epoch: v["rentEpoch"].as_u64().unwrap(),
        }
    };
    let mut vm = LiteSVM::new();
    let ore = account(0);
    assert_eq!(
        &ore.data[4..],
        Pubkey::find_program_address(&[ore_api::ID.as_ref()], &ore.owner)
            .0
            .as_ref()
    );
    // Load both halves of each actual upgradeable program. add_program
    // would synthesize a new ProgramData header and replace the recorded slot.
    for (i, key) in [
        (0, ore_api::ID),
        (7, entropy_api::ID),
        (9, ore_mint_api::ID),
    ] {
        let pd = program_data(key);
        vm.set_account(pd, account(i + 1)).unwrap();
        vm.set_account(key, account(i)).unwrap();
        assert_eq!(vm.get_account(&pd).unwrap(), account(i + 1));
    }
    vm.add_program_from_file(ID, Path::new(&std::env::var_os("LIQUORE_PROGRAM").unwrap()))
        .unwrap();
    for (n, key) in [
        (2, MINT_ADDRESS),
        (3, TREASURY_ADDRESS),
        (4, ata(&TREASURY_ADDRESS, &MINT_ADDRESS)),
        (5, BOARD_ADDRESS),
        (6, CONFIG_ADDRESS),
        (11, VAR_ADDRESS),
        (12, ore_mint_api::state::authority_pda().0),
        (13, ADMIN_FEE_COLLECTOR),
    ] {
        vm.set_account(key, account(n)).unwrap();
    }
    vm.warp_to_slot(1);
    vm
}

pub(super) fn get<T: Pod>(vm: &LiteSVM, key: Pubkey) -> T {
    bytemuck::pod_read_unaligned(&vm.get_account(&key).unwrap().data[8..])
}

pub(super) fn local<T: AccountDeserialize>(vm: &LiteSVM, key: Pubkey) -> T {
    T::try_deserialize(&mut &vm.get_account(&key).unwrap().data[..]).unwrap()
}

pub(super) fn balance(vm: &LiteSVM, key: Pubkey) -> u64 {
    spl_token::state::Account::unpack(&vm.get_account(&key).unwrap().data)
        .unwrap()
        .amount
}

pub(super) fn supply(vm: &LiteSVM) -> u64 {
    let m = spl_token::state::Mint::unpack(&vm.get_account(&vault().mint).unwrap().data).unwrap();
    assert!(m.freeze_authority.is_none());
    assert_eq!(m.mint_authority.unwrap(), vault().issuer);
    assert_eq!(m.decimals, 11);
    m.supply
}

pub(super) fn set<T: Pod + Discriminator>(vm: &mut LiteSVM, key: Pubkey, val: T) {
    let mut data = vec![0; 8];
    data[0] = T::discriminator();
    data.extend_from_slice(bytemuck::bytes_of(&val));
    vm.set_account(
        key,
        Account {
            data,
            lamports: vm.get_balance(&key).unwrap_or(100_000_000),
            owner: ore_api::ID,
            ..Default::default()
        },
    )
    .unwrap()
}

pub(super) fn time(vm: &mut LiteSVM, unix: i64) {
    let mut c = vm.get_sysvar::<Clock>();
    c.unix_timestamp = unix;
    vm.set_sysvar(&c);
}

pub(super) fn open(vm: &mut LiteSVM, id: u64) {
    let slot = vm.get_sysvar::<Clock>().slot;
    let mut b = get::<Board>(vm, BOARD_ADDRESS);
    b.round_id = id;
    b.start_slot = slot;
    b.end_slot = slot + 100;
    set(vm, BOARD_ADDRESS, b);
    set(
        vm,
        round_pda(id).0,
        Round {
            id,
            closes_at: slot + ONE_DAY_SLOTS,
            ..Round::zeroed()
        },
    );
}

/// Set a deterministic award while retaining the native checkpoint and claim logic.
pub(super) fn reset(vm: &mut LiteSVM, id: u64, won: u64) {
    let mut r = get::<Round>(vm, round_pda(id).0);
    r.entropy = [1; 32];
    r.winner = SPLIT_ADDRESS;
    r.rewards[0] = won;
    set(vm, round_pda(id).0, r);
    open(vm, id + 1)
}

pub(super) fn gain(vm: &mut LiteSVM) {
    let mut t = get::<Treasury>(vm, TREASURY_ADDRESS);
    t.rewards_factor += Numeric::from_fraction(1, 8);
    t.total_refined += t.total_unrefined / 8 + 1;
    set(vm, TREASURY_ADDRESS, t)
}

pub(super) fn tx(vm: &mut LiteSVM, keys: &[&Keypair], ix: &[Instruction], ok: bool) -> u64 {
    vm.expire_blockhash();
    let t = Transaction::new_signed_with_payer(
        ix,
        Some(&keys[0].pubkey()),
        keys,
        vm.latest_blockhash(),
    );
    assert!(bincode::serialized_size(&t).unwrap() <= WIRE_LIMIT as u64);
    match vm.send_transaction(t) {
        Ok(m) => {
            assert!(ok, "unexpected acceptance");
            m.compute_units_consumed
        }
        Err(e) => {
            assert!(!ok, "{:?}\n{}", e.err, e.meta.pretty_logs());
            e.meta.compute_units_consumed
        }
    }
}

pub(super) fn send(vm: &mut LiteSVM, k: &Keypair, ix: Instruction) {
    tx(vm, &[k], &[ix], true);
}

pub(super) fn fund(vm: &mut LiteSVM, key: Pubkey) {
    vm.airdrop(&key, 30_000_000_000).unwrap();
}

pub(super) fn book(vm: &mut LiteSVM, k: &Keypair, id: u64) {
    let round = get::<Board>(vm, BOARD_ADDRESS).round_id;
    let p = local(vm, vault().protocol);
    let ix = commit_batches(&p, round, k.pubkey(), id, 1, 1_000_000_000)
        .unwrap()
        .remove(0)
        .remove(0);
    send(vm, k, ix)
}

pub(super) fn user_tokens(vm: &mut LiteSVM, k: &Keypair) {
    let user = k.pubkey();
    let v = vault();
    for (owner, mint) in [
        (user, v.mint),
        (user, MINT_ADDRESS),
        (v.authority, MINT_ADDRESS),
    ] {
        if vm.get_account(&ata(&owner, &mint)).is_none() {
            send(vm, k, create_ata(&user, &owner, &mint, &TOKEN));
        }
    }
}

pub(super) fn demo() -> (LiteSVM, Keypair, Keypair, u64) {
    let mut vm = fork();
    let u = Keypair::new();
    let backup = Keypair::new();
    for k in [u.pubkey(), backup.pubkey(), vault().authority] {
        fund(&mut vm, k)
    }
    let first = get::<Board>(&vm, BOARD_ADDRESS).round_id + LENGTH;
    time(&mut vm, 1_800_000_000);
    send(&mut vm, &u, initialize(u.pubkey(), None));
    user_tokens(&mut vm, &u);
    for id in 1..=7 {
        send(&mut vm, &u, create_epoch(id, u.pubkey()))
    }
    (vm, u, backup, first)
}

pub(super) struct Endpoint {
    pub(super) vm: LiteSVM,
    pub(super) reject_pair: bool,
    pub(super) lost_response: bool,
    pub(super) offline: bool,
    pub(super) sends: usize,
    height: u64,
    fee: u64,
}

impl Endpoint {
    pub(super) fn new(vm: LiteSVM) -> Self {
        Self {
            vm,
            reject_pair: false,
            lost_response: false,
            offline: false,
            sends: 0,
            height: 1,
            fee: 5000,
        }
    }
    pub(super) fn slot(&self) -> u64 {
        self.vm.get_sysvar::<Clock>().slot
    }
}

impl Read for Endpoint {
    fn accounts(&mut self, keys: &[Pubkey], min: u64) -> Result<Bank> {
        ensure!(
            !self.offline && self.slot() >= min,
            "unavailable or stale RPC"
        );
        Bank::new(
            self.slot(),
            keys,
            keys.iter().map(|k| self.vm.get_account(k)).collect(),
        )
    }
}

impl Preflight for Endpoint {
    fn block(&mut self, min: u64) -> Result<Block> {
        assert!(min <= self.slot());
        self.vm.expire_blockhash();
        Ok(Block {
            slot: self.slot(),
            hash: self.vm.latest_blockhash(),
            last_valid_height: self.height + 150,
        })
    }

    fn simulate(&mut self, t: &Transaction, _: u64) -> Result<Simulation> {
        if self.reject_pair && t.message.instructions.len() == 4 {
            return Ok(Simulation::Rejected("simulated pair budget".into()));
        }
        match self
            .vm
            .clone()
            .with_sigverify(false)
            .simulate_transaction(t.clone())
        {
            Ok(info) => Ok(Simulation::Success(info.meta.compute_units_consumed)),
            Err(e) => Ok(Simulation::Rejected(format!(
                "{:?} {}",
                e.err,
                e.meta.pretty_logs()
            ))),
        }
    }

    fn fee(&mut self, msg: &Message, _: u64) -> Result<u64> {
        let limit = u32::from_le_bytes(msg.instructions[0].data[1..].try_into().unwrap());
        let price = u64::from_le_bytes(msg.instructions[1].data[1..].try_into().unwrap());
        let priority = (u128::from(limit) * u128::from(price)).div_ceil(1_000_000);
        Ok(self.fee * u64::from(msg.header.num_required_signatures) + u64::try_from(priority)?)
    }
}

impl Submit for Endpoint {
    fn submit(&mut self, tx: &Transaction, _: u64) -> Result<Signature> {
        self.sends += 1;
        self.vm
            .send_transaction(tx.clone())
            .unwrap_or_else(|e| panic!("{}", e.meta.pretty_logs()));
        if self.lost_response {
            bail!("response lost after send")
        }
        Ok(tx.signatures[0])
    }

    fn status(&mut self, id: &Signature, _: u64) -> Result<Status> {
        Ok(match self.vm.get_transaction(id) {
            None => Status::Unknown,
            Some(Ok(_)) => Status::Confirmed(self.slot()),
            Some(Err(_)) => Status::Failed(self.slot()),
        })
    }

    fn finalized_height(&mut self, _: u64) -> Result<u64> {
        Ok(self.height)
    }
}

pub(super) fn policy() -> Policy {
    Policy {
        max_cu: 500_000,
        max_fee: 7_000,
        daily_fees: 1_000_000,
        protected_fees: 140_000,
        max_attempts: 2,
        standby_seconds: 0,
        micro_price: 0,
        minimum_balance: 1_000_000,
        deploy_before_slot: u64::MAX,
    }
}

pub(super) fn sign(r: &mut Endpoint, env: &Envelope, keys: &[&Keypair]) {
    let mut tx = env.tx.clone();
    tx.try_sign(keys, env.block.hash).unwrap();
    env.verify_signed(&tx).unwrap();
    assert_eq!(bincode::serialized_size(&tx).unwrap() as usize, env.bytes);
    let mut changed = tx.clone();
    changed.message.instructions.pop();
    assert!(env.verify_signed(&changed).is_err());
    r.submit(&tx, env.block.slot).unwrap();
}

pub(super) fn prepared() -> (Endpoint, Keypair, Keypair, u64) {
    let (mut vm, user, op, first) = demo();
    book(&mut vm, &user, 1);
    open(&mut vm, first);
    send(&mut vm, &op, mark_due(1));
    (Endpoint::new(vm), user, op, first)
}

pub(super) fn step(r: &mut Runner, rpc: &mut Endpoint, key: &Keypair) -> Work {
    let Outcome::Submitted(work, _) = r.tick(rpc, key, true).unwrap() else {
        panic!("expected submission {:?}", r.observation)
    };
    assert!(matches!(r.tick(rpc,key,true).unwrap(),Outcome::Observed(ref w) if *w==work));
    work
}

fn run(vm: &mut LiteSVM, key: &Keypair, ix: Instruction, expected: bool) {
    tx(vm, &[key], &[ix], expected);
}

#[path = "reset.rs"]
pub mod native_reset;
