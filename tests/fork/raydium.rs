//! Raydium CPMM instruction layouts from raydium-io/raydium-cp-swap
//! 4de13496fb3d80a69265cc9765f497f13a877908. Only used by local tests.
use super::*;
use solana_program::{hash::hash, instruction::AccountMeta, pubkey, sysvar};
use spl_associated_token_account_client::{
    address::get_associated_token_address_with_program_id as ata, program::ID as ATA,
};
use spl_token::ID as TOKEN;

pub const CPMM: Pubkey = pubkey!("CPMMoo8L3F4NbTegBCKVNunggL7H1ZpdTHKxQB5qKP1C");
pub const CONFIG: Pubkey = pubkey!("D4FPEruKEHrG5TenZ2mpDGEfu1iUvTiqBxvpU8HLBvC2");
pub const FEE: Pubkey = pubkey!("DNXgeM9EiiaAbaWvwjHj9fQQLAX5ZsfHyvmYUNRAdNC8");
// Raydium requires both program IDs for liquidity instructions even
// when the pool only holds classic SPL tokens.
const TOKEN_2022: Pubkey = pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");
const MEMO: Pubkey = pubkey!("MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr");

fn derive(seeds: &[&[u8]]) -> Pubkey {
    Pubkey::find_program_address(seeds, &CPMM).0
}
fn ro(key: Pubkey) -> AccountMeta {
    AccountMeta::new_readonly(key, false)
}
fn rw(key: Pubkey) -> AccountMeta {
    AccountMeta::new(key, false)
}
fn ix(name: &str, accounts: Vec<AccountMeta>, args: &[u64]) -> Instruction {
    let mut data = hash(format!("global:{name}").as_bytes()).to_bytes()[..8].to_vec();
    data.extend(args.iter().flat_map(|arg| arg.to_le_bytes()));
    Instruction {
        program_id: CPMM,
        accounts,
        data,
    }
}

#[derive(Clone, Copy)]
struct Asset {
    mint: Pubkey,
    vault: Pubkey,
}
impl Asset {
    fn account(self, user: Pubkey) -> Pubkey {
        ata(&user, &self.mint, &TOKEN)
    }
}

pub struct Pool {
    authority: Pubkey,
    state: Pubkey,
    lp: Pubkey,
    oracle: Pubkey,
    assets: [Asset; 2],
}

impl Pool {
    pub fn new(shares: Pubkey) -> Self {
        let mut pair = [shares, MINT_ADDRESS];
        pair.sort();
        let state = derive(&[b"pool", CONFIG.as_ref(), pair[0].as_ref(), pair[1].as_ref()]);
        let assets = pair.map(|mint| Asset {
            mint,
            vault: derive(&[b"pool_vault", state.as_ref(), mint.as_ref()]),
        });
        Self {
            state,
            assets,
            authority: derive(&[b"vault_and_lp_mint_auth_seed"]),
            lp: derive(&[b"pool_lp_mint", state.as_ref()]),
            oracle: derive(&[b"observation", state.as_ref()]),
        }
    }

    pub fn lp_account(&self, owner: Pubkey) -> Pubkey {
        ata(&owner, &self.lp, &TOKEN)
    }

    /// Always return [raw uORE, ORE], independently of Raydium mint ordering.
    pub fn reserves(&self, vm: &LiteSVM) -> [u64; 2] {
        let mut amounts = self.assets.map(|asset| {
            let t = token(vm, asset.vault);
            assert_eq!((t.mint, t.owner), (asset.mint, self.authority));
            t.amount
        });
        if self.assets[0].mint == MINT_ADDRESS {
            amounts.reverse();
        }
        amounts
    }

    pub fn initialize(&self, user: Pubkey, each: u64) -> Instruction {
        let [a, b] = self.assets;
        ix(
            "initialize",
            vec![
                AccountMeta::new(user, true),
                ro(CONFIG),
                ro(self.authority),
                rw(self.state),
                ro(a.mint),
                ro(b.mint),
                rw(self.lp),
                rw(a.account(user)),
                rw(b.account(user)),
                rw(self.lp_account(user)),
                rw(a.vault),
                rw(b.vault),
                rw(FEE),
                rw(self.oracle),
                ro(TOKEN),
                ro(TOKEN),
                ro(TOKEN),
                ro(ATA),
                ro(solana_system_interface::program::ID),
                ro(sysvar::rent::ID),
            ],
            &[each, each, 0],
        )
    }

    pub fn liquidity(&self, user: Pubkey, lp: u64, limit: u64, withdraw: bool) -> Instruction {
        let [a, b] = self.assets;
        let mut accounts = vec![
            AccountMeta::new_readonly(user, true),
            ro(self.authority),
            rw(self.state),
            rw(self.lp_account(user)),
            rw(a.account(user)),
            rw(b.account(user)),
            rw(a.vault),
            rw(b.vault),
            ro(TOKEN),
            ro(TOKEN_2022),
            ro(a.mint),
            ro(b.mint),
            rw(self.lp),
        ];
        let action = if withdraw {
            accounts.push(ro(MEMO));
            "withdraw"
        } else {
            "deposit"
        };
        ix(action, accounts, &[lp, limit, limit])
    }

    pub fn swap(&self, user: Pubkey, input: Pubkey, amount: u64, min: u64) -> Instruction {
        let [a, b] = self.assets;
        let (i, o) = if a.mint == input { (a, b) } else { (b, a) };
        assert_eq!(i.mint, input);
        ix(
            "swap_base_input",
            vec![
                AccountMeta::new_readonly(user, true),
                ro(self.authority),
                ro(CONFIG),
                rw(self.state),
                rw(i.account(user)),
                rw(o.account(user)),
                rw(i.vault),
                rw(o.vault),
                ro(TOKEN),
                ro(TOKEN),
                ro(i.mint),
                ro(o.mint),
                rw(self.oracle),
            ],
            &[amount, min],
        )
    }
}
