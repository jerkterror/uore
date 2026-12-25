# Local uORE epoch prototype

This Anchor workspace runs in LiteSVM. Initialization requires a slot below 100. The account layouts have changed since the first epoch prototype. Start with a fresh bank. No production deployment, upgrade or migration is included.

## Rehearse locally

Use the original SPL program, Anchor CLI 0.32.1, Solana CLI 2.3.13 and SBF platform tools v1.57. Prepare dependencies with `cargo fetch --locked` in this directory. To run the full rehearsal with a saved 18-account capture, set `FORK_JSON` to an absolute path or put the capture at `anchor/target/fork/mainnet.json`.

```sh
cd anchor
cargo test --locked --test accounting
./check-native.sh
./test-local.sh
```

The full runner checks formatting and Clippy, runs the host tests, builds the SBF binary and IDL, verifies the capture and runs the fork lifecycle. It explicitly runs both tests marked ignored in the default Cargo suite. The bank uses disposable keys, synthetic round outcomes and controlled time and reward factors. Actual ORE and SPL binaries execute the transactions. The separate root `scripts/test-reset.sh` exercises native reset with Entropy and ORE Mint.

To fetch a fresh read-only compatibility snapshot and discard it after comparison, run `./check-native.sh --refresh`. To save a capture for repeat tests, run these commands from the repository root. No command sends a network transaction.

```sh
unset FORK_JSON
source scripts/fork-accounts.sh
anchor/test-local.sh
```

## Bootstrap and mining

1. Initialize the single miner authority, 11-decimal SPL mint and separate principal, reward and permanent accounts. The initializer funds its mining receipt and is the sole eligible participant until its mined principal has supplied 1 whole uORE to the permanent account. The initializer has no withdrawal privilege. There is no instruction to sign for the permanent account, transfer, delegate, close or burn its holdings. Program upgrade control remains a trust assumption.
2. Call `initialize_epoch` and `commit_sol` for future IDs 1–30 ahead of the current epoch. Each covers 1,000 native IDs from the genesis board ID. Commitments are immutable, one per participant per epoch. The provisional 0.01 SOL minimum per receipt limits sensitivity to rounding on thin epochs. It does not guarantee any output. The Rust client prepares equal commitments in batches of up to three. Reread the board after each transaction.
3. Externally fund the miner authority for rent and checkpoint costs. Each epoch has a separate SOL account. `deploy_round` activates mining in an open round, caps gross deployment at the original target and divides it equally across 25 tiles. It never borrows the next epoch's budget. Missed rounds do not extend the epoch.
4. Call `checkpoint_round` as soon as a native outcome is available. Check the live round's `closes_at` after reset. An external checkpoint also works. A successful CPI can be a no-op. Settlement requires the matching checkpoint ID, a consistent miner and verified lifetime returns covered by the authority's SOL. A closed or expired round may advance the checkpoint without paying anything.
5. Call `settle_round` before another deployment. Synchronize the old position at the checkpoint factor, issue principal against the net increase in backing at live SPL supply, then recognize any later income. Escrow and permanent shares count in supply. Independent SPL burns leave backing in the miner. Zero supply with positive backing fails closed. The native minimum fee can consume a first one-atom reward entirely.
6. Call `finalize_epoch` when the board passes the end and any deployment has settled. Provide the current queue tail when linking a positive-weight epoch. Fully missed epochs refund their budgets. No receipt is loaded during deployment or settlement.

## Rewards, refunds and exits

* Anyone can call `sync_rewards` between settlements, including with no active mining. A credited checkpoint must settle first. The 70% target applies to surrendered productive exposure. Only incremental verified refining income funds shares, capped at 20%. The native factor has 48 fractional bits. The share index uses 18 decimal places and carries division residue only across unchanged membership. A voluntary zero-mint observation with active weights leaves the prior baseline in place.
* Synchronize just before expirations. From the deadline onward `finalize_rebate` freezes the last funded index and removes one expired epoch per call, without native accounts. Drain overdue entries before further funding. For an interval crossing an unobserved cutoff, the cap is proportional to surviving weight divided by the weight before the first expiration. The balance stays with holders. Historical factors cannot be reconstructed from the current account.
* `collect` transfers existing principal, funded mining rewards or both to the signer's uORE account. Receipt totals use cumulative floors less prior collections. The 180 days govern earning only. Funded claims survive principal sales, redemptions, long absences and expiration. The client aggregates balances and expiry dates and prepares batches of up to three collections. Combine closed receipt events with open receipts for lifetime totals.
* Anyone may deliver `claim_sol_refund` to the original beneficiary after completion or recovery. Each receipt receives its cumulative proportional refund less prior payments. `close_receipt` requires complete settlement, finalized eligibility and all payouts. `close_epoch` returns rent to the original payer only after all receipts close and no SOL dust remains. Unallocated rounding dust stays in custody.
* `redeem` uses a holder's signature, native basis points, a burn ceiling, output floor and expiry slot. Create the miner authority's ORE associated token account and the holder's destination first. A pre-checkpoint redemption updates the mining baseline. After checkpoint, settlement comes first. A direct claim requires at least one basis point of live supply rounded up and positive native output. Small residuals remain transferable. Large native positions can require smaller claim fractions due to native integer limits.

## Recovery and keepers

After 14 days without wrapper mining progress, anyone can call `recover_unspent_capital` with the protocol and an affected epoch. Before first deployment, the fallback due time is first commitment time plus 144 seconds per remaining round until the start. This provisional wall-clock estimate only governs recovery. `mark_epoch_due` can move the estimate earlier with evidence from the native board. Verified deployment and timely settlement count as progress. Syncs, observation and new deposits cannot postpone an existing deadline.

Recovery freezes all previously committed epoch IDs through the recorded high-water mark. Open each affected epoch separately. Future unused budgets and active undeployed balances are refundable without ORE. Unresolved gross deployment stays separate. If settlement becomes possible, the same original weights receive verified returns and principal once. A subsequent refund pays the difference. A permanently unavailable or forfeited return cannot be guaranteed.

Use independent fee payers and RPC providers in production. The local client in [client.rs](programs/uore_epoch/src/client.rs) selects checkpoint, overdue expiration, settlement or standalone sync from a consistent snapshot. Reread after each transaction. Retry missing RPC data before treating an account as closed. The 14-day recovery window offers no protection against a shorter native checkpoint deadline. The test runner does not operate live keepers or continuous monitoring.

## Compatibility and release gates

| Program | Verified revision | Deployment slot | Upgrade authority present |
| --- | --- | ---: | --- |
| [ORE](https://verify.osec.io/status/oreV3EG1i9BEgiAJ8b177Z2S2rMarzak4NMv1kULvWv) | [eb203d5](https://github.com/regolith-labs/ore/tree/eb203d5bfe950058039bc1e5e7850b05074acd8a) | 477546227 | Yes |
| [Entropy](https://verify.osec.io/status/3jSkUuYBoJzQPMEzTvkDFXCZUBksPamrVhrnHR9igu2X) | [f26ae03](https://github.com/regolith-labs/entropy/tree/f26ae03cccab6188effb0a170b8123cf4bb54c94) | 428925245 | Yes |
| [ORE Mint](https://verify.osec.io/status/mintzxW6Kckmeyh1h6Zfdj9QcYgCzhPSGiC8ChZ6fCx) | [67cbf80](https://github.com/regolith-labs/ore-mint/tree/67cbf80dc5c20d78a44a5169473d806f284297d2) | 385580504 | No |

The snapshot test compares executable hashes after removing loader metadata and trailing zero padding. It checks upgrade authorities, ORE mint controls and the configuration hash. The on-chain guards check canonical loader accounts and deployment slots. A changed Entropy deployment or ORE configuration blocks new commitments and deployment. A changed ORE deployment also stops native CPIs, synchronization, settlement and redemption. Already funded collections, FIFO expiration and emergency SOL recovery remain independent.

Review every change before updating pins. Compare code and account layouts, replay outstanding obligations on a fresh bank, and independently review an in-place upgrade that preserves the program ID and PDA signers. Another program ID cannot sign for existing PDAs. An immutable wrapper with stale pins can strand native assets. Require a rehearsed exit or migration path before revoking upgrade authority.

After bootstrap, the 1 uORE floor and checked 3 million ORE backing ceiling bound principal issuance rounding below 0.00003 ORE per award. A sub-share award still loses up to its entire value. It records gross dust, grants zero weight and allows mining to continue. Historical changes to the native last-holder fee exception cannot be reconstructed from a later treasury snapshot. Independent security review, production recovery timing, sustained keeper operation, bootstrap identity controls and migration testing remain open.
