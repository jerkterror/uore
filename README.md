# uORE

**Current local development** — [v0.3 Anchor workspace](anchor/README.md) implements epoch mining, classic SPL shares and continuous collection of funded rebates. Run `anchor/test-local.sh` for the offline rehearsal. The root builds described below are earlier experiments.

uORE is a classic SPL token representing transferable shares in one ORE miner. The default build issues shares once and permanently revokes mint authority. This branch also contains a separate, opt-in experiment with continuous issuance.

**Refining rewards increase the ORE backing per share.** If you hold 100 uORE and the net backing grows from 1 to 1.2 ORE per share, your wallet still holds 100 uORE. Your estimated claim grows from 100 to 120 ORE. The market price can differ, backing can fall, and individual exits are subject to ORE's fees and rounding.

The vault divides live net backing by outstanding share supply to estimate ORE per uORE. A public `Sync` records this snapshot without writing to the mint or any token account. Redemption reads the current miner, treasury and mint directly, so accrued rewards count even before the next sync.

**Local testing only.** The default build uses synthetic slots. The optional pilot build is for a single-sponsor rehearsal. No public deployment, independently audited release, verified production binary or approved launch configuration exists. Do not send funds.

## Continuous issuance experiment

```sh
scripts/test-continuous.sh
# Repeat with the same captured programs and accounts
FORK_JSON=target/fork/mainnet.json scripts/test-continuous.sh
```

The [fork test](tests/fork/continuous.rs) builds with `--features continuous` into `target/continuous`. It reads finalized public accounts once and runs transactions locally in LiteSVM. The starting round, users, competition, entropy inputs and an external miner's allocation are fixtures. The captured Entropy, ORE Mint and ORE programs execute the resets, checkpoints, fee distributions and claims.

One participant pairs some of their redemption proceeds with uORE in a local Raydium CPMM pool. The test checks reserves, LP balances and identical swap output across the second issuance and sync. In a separate run it withdraws all available liquidity, consolidates and redeems all wallet shares, then issues again with only Raydium's 100 raw uORE units outstanding. At that scale a few base units of rounding can visibly change the rate used for the next issuance.

This build requires a new program ID and initializes only before slot 100. A dedicated program-derived address (PDA) retains mint authority for subsequent rounds. It is separate from the signer that controls the miner. There is no freeze authority or instruction to mint an arbitrary amount. The existing pilot, earlier test mints and vault accounts cannot be reused. Rebuild clients for the additional read-only issuer in `FinalizeRound`.

The continuous issuer signs only the checked SPL mint into share escrow in [round finalization](src/processor/rounds.rs). The program validates the checkpoint, live mint authority, supply and escrow balance. It verifies the resulting supply and escrow increases against the computed issuance. The issuer is absent from mining and redemption calls. Both PDAs are controlled by the same program, so upgrade control remains a trust assumption.

### One miner, one mint, separate SOL per round

| Operation | Rule |
| --- | --- |
| `InitializePool` | Create one vault, one signer, one share mint and the two classic SPL escrow accounts. |
| `FundRound` | During an open ORE round, subscribe SOL to the immediately following round. Each receipt is keyed by wallet and target round. |
| `MineRound` | Deploy once into the target round. A later round can accept funding while the prior round is mining. Deployments are sequential. |
| `ExpireRound` | A missed deployment becomes refundable after the target ends, the board passes it or the local deployment deadline elapses. Funds never roll over automatically. |
| ORE checkpoint | Any caller may checkpoint the miner directly through ORE. Verify the miner and checkpoint IDs. A transaction can succeed without progressing the checkpoint. |
| `RecordCheckpoint` | Optionally reconcile actual new unrefined ORE and returned SOL before issuance. Repeating this step cannot transfer SOL twice. |
| `FinalizeRound` | Anyone can record and finalize together. Price the award, mint once into escrow and save the post-issuance snapshot atomically. |
| `Sync` and `Redeem` | Use live backing and supply before checkpoint or after finalization. Once ORE checkpoints, both wait for finalization. Sync alone never mints. |
| `ClaimRoundSol` | The depositor can withdraw available SOL after deployment, even before checkpoint. The receipt tracks prior payments. |
| `CollectRound` and `CloseRound` | Collect remaining SOL and shares. After every receipt closes and totals reconcile, the first depositor can recover the batch account rent. |

Each round has a minimum of 0.1 SOL, a cap of 1 SOL, at most 64 receipts and a minimum contribution of 0.01 SOL. The local strategy spends 0.001 SOL on each of 25 squares with a 0.035 SOL gross debit limit including miner costs. The deployment deadline is 1,200 slots after the funding round's scheduled end. Each batch account holds its own SOL. The signer stages only the capped budget for the ORE call.

### Pricing and exits

[Admission accounting](src/continuous.rs) values the incumbent position and the combined position at the same live reward factor. For the incumbent calculation, remove the new award from both the miner and global unrefined balances. Preserve settled refining rewards and calculate pending rewards on the remaining old principal. This accounts for the fee exception when no global unrefined ORE would remain.

```text
award = checkpointed unrefined − remaining old unrefined
increment = combined net backing − incumbent net backing
new shares = floor(increment × live supply / incumbent net backing)
```

An empty miner starts at one raw share per net ORE base unit. No award means no issuance. A positive increment worth less than one raw share rounds down to zero. Cumulative contribution intervals split the issuance and refunds independently. Uncollected shares count toward supply immediately.

The [redemption path](src/processor/active.rs) uses the same basis-point exits and holder protections in both builds. During mining, a successful exit also updates remaining old principal. A clean full exit permits a fresh issuance. Destroying all shares outside redemption can strand the miner. A pending batch can still recover available SOL through `RecordCheckpoint` and `ClaimRoundSol`.

This pricing rule targets current net redemption value per share. It does not price future yield. Direct burns, tiny balances, an impaired position or an incompatible ORE upgrade can prevent fair issuance or delay exits. Independent review of these cases and the ongoing mint authority is required before considering a funded release.

### Simulate long-term economics

```sh
mkdir -p target
cargo run --locked --example economics > target/economics.csv
```

The [offline simulator](examples/economics.rs) starts empty and runs seven paths of 500,000 rounds. It uses the continuous admission function, ORE's reward and claim arithmetic, and integer supply checks. It samples every 5,000 rounds and at the first award. No wallet or network is needed.

The steady path assumes 0.001745 ORE per round, 113,400 unrefined ORE held by other miners and 0.09072 ORE in external fees per round. Other paths vary the fees, stop awards after 100,000 rounds, group awards into bursts, or redeem 10% of the vault every 25,000 rounds. These are illustrative inputs. The model assumes timely settlement and constant outside principal. It excludes mining costs, price changes, trades, direct burns and missed checkpoints.

Only unrefined ORE earns [additional refining rewards](https://github.com/regolith-labs/ore/blob/eb203d5bfe950058039bc1e5e7850b05074acd8a/api/src/state/miner.rs#L99-L114). The CSV field `fresh_reward_fraction` compares the next reward on newly issued shares with the reward on an equivalent unrefined award held separately. With a 10% fee, it is approximately 0.9 times unrefined principal divided by net backing. At 500,000 rounds the steady example has about 1.492 net ORE per uORE and 81.9% of fresh earning exposure. A holder who enters later still receives the same estimated immediate net value per contributed ORE, subject to rounding.

To compare entry dates, divide 0.9 by the ORE per share at entry and multiply by the later ORE per share. A separate unrefined unit is worth 0.9 plus the change in `factor` under the same network conditions. The `minimum_shares` field tracks the smallest direct exit, which grows with total share supply.

## Run the fixed-issuance prototype

The standard build uses classic SPL Token with 11 decimals and needs no feature flags. The earlier `classic-shares` flag remains accepted for existing build commands.

The host tests use Rust and Cargo. The full suite also needs Git, Bash and the Solana SBF compiler. Development used Rust 1.98.1, Agave 2.3.13 and platform tools v1.57.

```sh
cargo test --locked --test accounting
scripts/test-sbf.sh
```

The script fetches [ORE at the pinned revision](https://github.com/regolith-labs/ore/tree/0dcb5c73efff8aecffccbcdfbc04d59faafb671c) in a temporary directory, builds ORE and uORE, and runs the local accounting and lifecycle suites. Pass `--nocapture` for per-instruction compute usage. For repeat runs, set `ORE_SO` to an existing build of the same revision. Plain `cargo test` skips tests that require both SBF binaries.

[The integration tests](tests/lifecycle.rs) run in LiteSVM. ORE genesis accounts, global round resets, and external changes to rewards or account state are simulated. The actual compiled programs handle deployment, checkpointing, claims, token operations and vault state transitions. No RPC endpoint, wallet or validator is required.

## Rehearse a capped series and ORE round reset

```sh
scripts/test-reset.sh
# Reuse the same finalized account capture for either fork test
FORK_JSON=target/fork/mainnet.json scripts/test-reset.sh
FORK_JSON=target/fork/mainnet.json scripts/test-lp.sh
```

The [reset test](tests/fork/reset.rs) makes a single read of public mainnet accounts unless you supply a capture. It loads the deployed ORE, Entropy and ORE Mint programs in LiteSVM. All signers are disposable and every transaction executes locally. Older 11-account captures support only the LP test.

The test creates a local round at the captured board's round number and supplies a local entropy commitment, seed and slot hash. An outside miner opens the round. The deployed programs handle entropy sampling and reveal, [ORE reset](https://github.com/regolith-labs/ore/blob/0dcb5c73efff8aecffccbcdfbc04d59faafb671c/program/src/reset.rs), treasury minting, checkpoint and redemption. The harness compares an on-time reset with a reset delayed past the original checkpoint deadline. It also checks an expired checkpoint, a skipped round, unsuccessful funding and rejection of a second deployment. The small simulated competition and controlled entropy make the payouts unsuitable for estimating returns.

The runner compiles the `pilot` feature into `target/pilot` with a fresh public key in `UORE_PILOT_SPONSOR`. The private key stays in memory. A pilot build without a sponsor cannot initialize. The sponsor can initialize and fund one series. Anyone can trigger the fixed mining policy and settlement. Transfers and redemptions remain open to holders.

| Rehearsal parameter | Limit |
| --- | --- |
| Subscription | One payment of exactly 0.1 SOL by the designated sponsor |
| Funding | 300 slots starting with initialization |
| Mining | The following 600 slots, at most one already-open round |
| Mining amount | 0.001 SOL on each of 25 squares |
| Gross signer debit | 0.035 SOL maximum including miner rent and checkpoint costs |

Program deployment, account setup, receipt rent, network fees and any LP capital have separate costs. The test build uses a disposable sponsor and is unsuitable for deployment.

## Test a uORE/ORE pool on a local fork

```sh
scripts/test-lp.sh
# Replay the same capture without another RPC read
FORK_JSON=target/fork/mainnet.json scripts/test-lp.sh
```

The [fork test](tests/fork/mod.rs) uses curl and a single finalized `getMultipleAccounts` read from mainnet (override with `RPC_URL`). It loads the deployed [Raydium CPMM](https://docs.raydium.io/products/cpmm/overview) and ORE programs, Raydium config 0 and fee receiver, and ORE mint, treasury, token account, board and config. The test runs in a fresh LiteSVM instance with the captured state, bundled token programs and disposable signers. No transactions go to the RPC endpoint.

The test adjusts board timing for local slots, supplies a synthetic winning round, funds the LP locally and assigns part of the global unrefined balance to a simulated external miner. ORE handles the checkpoint and claims. Raydium creates a new pool and executes deposits, swaps and withdrawals. The test checks that a sync preserves the mint, pool reserves, LP supply held by the provider and raw swap output. It also checks a redemption before sync. This covers program behavior only. Wallet displays, routing, price discovery and a live round reset still need independent tests.

**Residual liquidity.** Raydium [locks a minimum amount of initial liquidity](https://github.com/raydium-io/raydium-cp-swap/blob/4de13496fb3d80a69265cc9765f497f13a877908/programs/cp-swap/src/instructions/initialize.rs). In the test pool with 45 uORE and 45 ORE, withdrawing all issued LP tokens before any trades leaves 0.000000001 of each token in the pool. The sole depositor can redeem all personally held shares through successive partial exits. The vault stays open to back the remaining pool shares. There is no administrative sweep.

## Inspect an exit offline

```sh
cargo run --locked --example quote -- 502 20000 1000 0 40000 6500 35184372088832 18000 2700 1000
```

[The example](examples/quote.rs) takes fields from a single observation in this order.

| Input | Values in the example |
| --- | --- |
| Slot | 502 |
| Miner unrefined, settled refined, last factor bits | 20000, 1000, 0 |
| Treasury total unrefined, total refined, current factor bits | 40000, 6500, 35184372088832 |
| Live raw supply, raw shares held, exit basis points | 18000, 2700, 1000 |

Amounts are integer base units. Factor inputs are the signed integer bits of Steel I80F48 values. The example recognizes 2,500 pending units, giving 21,500 units of estimated backing. A 10% exit costs 1,800 raw shares and returns an estimated 2,150 ORE base units. The example trusts the input fields and never submits a transaction.

The [accounting module](src/accounting.rs) uses integer ratios for entitlements and rounds the burn up. It mirrors [ORE's reward and fee arithmetic](https://github.com/regolith-labs/ore/blob/0dcb5c73efff8aecffccbcdfbc04d59faafb671c/api/src/state/miner.rs), including the one-unit minimum fee and the fee exception when no global unrefined ORE remains. It rejects a claim if ORE's own intermediate multiplication would overflow.

## Program flow

Use [`Addresses::instruction`](src/instruction.rs) to construct the Borsh instructions. The vault and receipt layouts changed to record funding terms and prior SOL payments. Rebuild clients and initialize a new series. There is no migration for earlier accounts. Derive both token accounts with the classic SPL Token program. The program derives a single vault, signer and mint from its program ID. It checks account addresses and permissions against the same builder. The signer is a separate system wallet. The wrapper exposes no arbitrary signing or withdrawal instruction.

| Action | Caller and effect |
| --- | --- |
| `Initialize` | A sponsor creates the vault, mint, escrow and ORE account. The sponsor covers setup rent, including the signer wallet's rent floor. |
| `Subscribe` | Each depositor signs once. The receipt records a cumulative contribution interval. |
| `Deploy` | Anyone can trigger the fixed square selection for an already open round. The wrapper checks the actual SOL debit, including miner rent and checkpoint costs. |
| ORE checkpoint | Anyone can call `ore_api::sdk::checkpoint` directly for the signer. The last deployment must be checkpointed before the next deployment or settlement. Expired rounds can forfeit rewards. |
| `ClaimSol` | The depositor can withdraw available SOL after mining ends or funding fails, including while the last checkpoint is pending. No token account is required. The receipt stays open. |
| `Settle` | Anyone can finalize after mining or after a failed funding window. The vault verifies the last checkpoint, fixes total refunds including prior payments, mints against positive backing and revokes mint authority atomically. Zero proceeds close the series without shares. |
| `Collect` | After settlement the depositor signs for remaining SOL and escrowed shares. Closing the receipt returns its rent. No earlier SOL withdrawal is required. |
| `Sync` | Anyone can refresh the backing snapshot. Zero backing with positive supply flags impairment. A sync after backing recovers restores active status. |
| `Redeem` | The holder signs with a basis-point amount, maximum raw cost, minimum ORE payout and expiry slot. The program measures the claim, burns shares, pays only the measured increase and reloads the miner and supply. |

Create the holder's associated uORE token account before collecting shares and their associated ORE token account before redeeming. Both use classic SPL Token and 11 decimals. A direct token burn pays nothing. Burning the final shares outside the wrapper permanently orphans the position. Small balances may be below the minimum one-basis-point exit.

### Recover SOL during a delayed round

1. Check the vault's funding and mining deadlines. Once spending has ended, call `ClaimSol` with the depositor's signature. The program pays the available portion above the signer's rent floor. Repeating the call without additional entitlement returns `NothingDue`.
2. Check the actual ORE miner after each checkpoint attempt. A successful transaction can leave the round pending. Monitor the board, the round's `closes_at`, and the miner's `checkpoint_id`. Have a second caller retry after the board advances. Expiry can forfeit the deployed SOL returns and ORE rewards.
3. When the last deployment is checkpointed and the miner has no outstanding SOL return, call `Settle` and then `Collect`. If a share account is missing, the depositor can still use `ClaimSol` first and collect shares later.

The [refund arithmetic](src/accounting.rs) adds prior payouts back to the current distributable balance. While the pool can still grow, each depositor may withdraw up to the floor of their own proportional amount. Settlement uses the difference of cumulative floors to allocate every remaining lamport precisely. Both paths deduct the amount already paid on that receipt. This leaves at most a rounding remainder before settlement. If ORE never finalizes, shares and any unresolved round proceeds remain unavailable.

## Test parameters and limits

[Fixture constants](src/state.rs) allow subscriptions in slots 1–99 and deployments in slots 100–499. Funding requires 100 million lamports with a one billion cap, at least 10 million per wallet and at most 64 receipts. Each round deploys one million lamports on each of 25 squares. The cumulative debit cap is 90 million lamports. There is no executor fee, auto-reload or operating reserve. Settlement allocates the signer balance above its rent floor. Setup rent stays locked.

The wrapper signs one [ORE deployment](https://github.com/regolith-labs/ore/blob/0dcb5c73efff8aecffccbcdfbc04d59faafb671c/program/src/deploy.rs) per trigger. A funded permissionless automation account would allow direct ORE calls outside the wrapper's slot checks. This implementation keeps automation empty and skips rounds waiting for their first deployment.

Before a funded pilot, approve the sponsor and limits, record the program ID and upgrade authority policy, verify the release binary and external program identities, and repeat the reset and recovery tests with the release settings. Confirm wallet behavior, transaction limits, checkpoint monitoring and a backup caller. Obtain independent program and economic review. The local tests do not establish production compatibility or liquidity.
