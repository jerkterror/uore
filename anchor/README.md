# Local epoch prototype

This workspace runs in a disposable LiteSVM bank. Initialization is disabled at slot 100 and later. It has its own program address and state. No production deployment or migration is provided.

## Accounting decisions to test

* Genesis is the native board ID at initialization. Enrollment covers the following 1–30 epochs, with one immutable receipt per signer and epoch. The local minimum funds at least two lamports per tile on the initial schedule. The first deployment activates mining. A fully missed epoch can refund its entire budget.
* Keepers fund rent, miner creation and checkpoint costs separately. Fund the system-owned miner authority before mining. An epoch has its own system-owned SOL account. Only verified native lifetime returns replenish its ledger. Leave participant dust in custody. The prototype only mines in already-open native rounds.
* Use the native checkpoint factor for pre-award income, then price principal, then recognize pending income at the later factor. A redemption before checkpoint updates the unrefined baseline. A redemption after checkpoint waits for settlement. A full legitimate exit preserves active earning rights across a fresh bootstrap. A direct burn to zero with remaining backing fails closed.
* Conservative cutoff applies at or after expiration. Freeze the last funded index, remove overdue epochs in FIFO order before further funding, and preserve their share of the cap for holders for the unresolved interval. There is no historical factor oracle. A missed synchronization can reduce earned compensation. A fresh activation requires synchronization first.
* Funding uses raw ORE amounts and the native Q48 factor. The share index uses 18 fractional decimal places with division residue carried only across identical membership. Fractional unallocated residue stays in the vault. Per-event target and cap round down. Collection never synchronizes or issues tokens. A zero-weight epoch is final at mining completion.
* A verified unchanged native board for 14 days is a local exercise of a halt policy. A pending deployment must settle first. Production timing, recovery of a permanently unresolved deployment, dust disposition, forced burns, very small positive awards, and synchronization timing require further review. No discretionary rescue key exists.

## Run locally

The test runner uses a local Solana program binary, Anchor IDL generation, disposable wallets and an account capture. The SBF build uses Solana platform tools v1.57. The tested environment has Anchor CLI 0.32.1 and Solana CLI 2.3.13.

```sh
cd anchor
cargo test --locked --test accounting
./test-local.sh
```

The full runner expects cached dependencies and an installed SBF toolchain. It never sends a transaction to a network. Supply a saved bank at `anchor/target/fork/mainnet.json` or set `FORK_JSON` to its absolute path. The workspace excludes binaries, generated keys, captures and IDLs from Git. To prepare another machine, run `cargo fetch --locked` from this workspace. To obtain a different capture, the parent repository's `scripts/fork-accounts.sh` performs a read-only RPC fetch when sourced from the repository root without `FORK_JSON` set. Its output is in the root target directory.

The fork test loads ORE program data and native accounts, advances the board, simulates reset outcomes and changes the native reward factor. Deployment, checkpoint, ORE claims, SPL issuance, collection and burning run through the programs. The artificial schedule exercises timing and arithmetic. It cannot attest that a source build matches a live deployment.

## Program and wallet flow

1. Initialize the protocol and mint in a disposable bank. Pre-fund the miner authority with sufficient rent and checkpoint reserves. Create the canonical ORE account for the authority and the user's destination token accounts before redeeming. The original SPL program is required throughout. Anchor's IDL generator also needs its token interface types at build time.
2. Call `initialize_epoch` once per funded ID and `commit_sol` once per participant. The Rust client’s `commit_batches` prepares equal commitments for up to 30 consecutive initialized epochs in groups of three. Check the live board again between transactions. The immutable denominator applies for all 1,000 round IDs. No receipt account is loaded during deployment or settlement.
3. Execute `deploy_round`, `checkpoint_round` and `settle_round`. An external native checkpoint can substitute for the middle instruction. The next deployment waits for settlement. The round snapshot lives in the protocol PDA and is reused.
4. Call `finalize_epoch` after the last round ID passes. Supply the current positive-weight queue tail if linking another positive epoch. Finalization also handles fully missed epochs and the local board halt rule. Anyone may record a new board ID with `observe_board`. Calling it again on the same ID cannot restart the timer. Epoch refunds use `claim_sol_refund`.
5. Call `sync_rewards` to fund eligible rewards at the fixed 70% compensation target, capped at one fifth of incremental native refining income. Each `finalize_rebate` advances one expired queue entry. Collection of previously funded rewards remains available indefinitely after finalization.
6. The `collect` instruction accepts principal and rewards flags for **Collect Principal**, **Collect Mining Rewards** or **Collect All**. The destination must belong to the signer. A participant selling or redeeming all principal retains the same reward receipt. The 180 days control only new earnings. Tokens are liquid on collection.
7. The Rust client in `programs/uore_epoch/src/client.rs` aggregates open receipts, flags overdue entries, reports next and final expirations and prepares batches of up to three collections. For lifetime history, combine open receipt totals with archived `Collection` events for closed receipts. Use a consistent snapshot and deduplicate receipts. Current earnings exclude forecasts.
8. Any holder can call `redeem` with native basis points, a burn ceiling, an output floor and an expiry slot. The direct minimum is one basis point of live supply rounded up, subject to positive native output and final burn checks. A receipt is unnecessary.
9. Close receipts only after complete payout and expiry. Recover the original epoch sponsor's rent with `close_epoch` after all receipts close and no SOL dust remains. The principal and rebate vaults retain allocation dust.

## Local safety limits

A positive award below a raw share receives zero principal and zero rebate weight. It stops additional deployments until a complete exit. This keeps redemptions and settlement available in the tested case. The first such award can still benefit existing holders, and residual escrow dust can prevent a complete exit. A direct burn to zero with remaining backing can also prevent admission of an outstanding award. Both cases need a recovery design before real deposits. Delayed settlement reconstructs the checkpoint factor but cannot reconstruct a historical change to the global last-holder exception. Timing around missed expirations, forced rounding boundaries, sustained keeper operation and production halt criteria remain open. No production authority policy or independent audit is implied.
