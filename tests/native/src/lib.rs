//! Dev-only bridge. Keep Anchor and ORE on their SDK. Confirm byte-for-byte
//! transaction identity before dispatch to the SBPF v3 capable VM.
use litesvm::{
    error::LiteSVMError,
    types::{FailedTransactionMetadata, SimulatedTransactionInfo, TransactionResult},
};
use solana_sdk::{
    account::Account, hash::Hash, pubkey::Pubkey, signature::Signature, sysvar::Sysvar,
    transaction::Transaction,
};
use solana_transaction::versioned::VersionedTransaction;
use std::path::Path;

fn key(k: &Pubkey) -> solana_address::Address {
    k.to_bytes().into()
}
fn transaction(t: Transaction) -> VersionedTransaction {
    let wire = bincode::serialize(&t).unwrap();
    let signed: VersionedTransaction = wincode::deserialize(&wire).unwrap();
    assert_eq!(wire, wincode::serialize(&signed).unwrap());
    signed
}

#[derive(Clone)]
pub struct LiteSVM(litesvm::LiteSVM);

impl Default for LiteSVM {
    fn default() -> Self {
        Self::new()
    }
}

impl LiteSVM {
    pub fn new() -> Self {
        Self(litesvm::LiteSVM::new())
    }
    pub fn set_account(&mut self, k: Pubkey, a: Account) -> Result<(), LiteSVMError> {
        self.0.set_account(
            key(&k),
            solana_account::Account {
                lamports: a.lamports,
                data: a.data,
                owner: key(&a.owner),
                executable: a.executable,
                rent_epoch: a.rent_epoch,
            },
        )
    }
    pub fn get_account(&self, k: &Pubkey) -> Option<Account> {
        self.0.get_account(&key(k)).map(|a| Account {
            lamports: a.lamports,
            data: a.data,
            owner: Pubkey::new_from_array(a.owner.to_bytes()),
            executable: a.executable,
            rent_epoch: a.rent_epoch,
        })
    }
    pub fn get_balance(&self, k: &Pubkey) -> Option<u64> {
        self.0.get_balance(&key(k))
    }
    pub fn add_program(&mut self, k: Pubkey, b: &[u8]) -> Result<(), LiteSVMError> {
        self.0.add_program(key(&k), b)
    }
    pub fn add_program_from_file(
        &mut self,
        k: Pubkey,
        p: impl AsRef<Path>,
    ) -> Result<(), LiteSVMError> {
        self.0.add_program_from_file(key(&k), p)
    }
    pub fn latest_blockhash(&self) -> Hash {
        Hash::new_from_array(self.0.latest_blockhash().to_bytes())
    }
    pub fn expire_blockhash(&mut self) {
        self.0.expire_blockhash()
    }
    pub fn warp_to_slot(&mut self, n: u64) {
        self.0.warp_to_slot(n)
    }
    pub fn minimum_balance_for_rent_exemption(&self, n: usize) -> u64 {
        self.0.minimum_balance_for_rent_exemption(n)
    }
    pub fn get_sysvar<T: Sysvar>(&self) -> T {
        bincode::deserialize(&self.get_account(&T::id()).unwrap().data).unwrap()
    }
    pub fn set_sysvar<T: Sysvar>(&mut self, s: &T) {
        let mut a = self.get_account(&T::id()).unwrap();
        let b = bincode::serialize(s).unwrap();
        a.data.fill(0);
        a.data[..b.len()].copy_from_slice(&b);
        self.set_account(T::id(), a).unwrap();
    }
    pub fn get_transaction(&self, id: &Signature) -> Option<&TransactionResult> {
        self.0
            .get_transaction(&solana_signature::Signature::try_from(id.as_ref()).unwrap())
    }
    pub fn with_sigverify(self, on: bool) -> Self {
        Self(self.0.with_sigverify(on))
    }
    #[allow(clippy::result_large_err)]
    pub fn airdrop(&mut self, k: &Pubkey, n: u64) -> TransactionResult {
        self.0.airdrop(&key(k), n)
    }
    #[allow(clippy::result_large_err)]
    pub fn send_transaction(&mut self, t: Transaction) -> TransactionResult {
        self.0.send_transaction(transaction(t))
    }
    #[allow(clippy::result_large_err)]
    pub fn simulate_transaction(
        &self,
        t: Transaction,
    ) -> Result<SimulatedTransactionInfo, FailedTransactionMetadata> {
        self.0.simulate_transaction(transaction(t))
    }
}
