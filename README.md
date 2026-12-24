# uORE

uORE is a Solana prototype for transferable shares in one ORE miner. A subscription funds a bounded set of mining rounds. After settlement the vault issues Token-2022 shares once, revokes mint authority and updates the displayed balance as refining rewards accrue.

**Local testing only.** The program uses synthetic slots and funding limits. There is no public deployment, audit, verified production binary or approved launch configuration. Do not send funds.

## Run the prototype

The host tests use Rust and Cargo. The full suite also needs Git, Bash and the Solana SBF compiler. Development used Rust 1.98.1, Agave 2.3.13 and platform tools v1.57.

```sh
cargo test --locked --test accounting
scripts/test-sbf.sh
```

The script fetches [ORE at the pinned revision](https://github.com/regolith-labs/ore/tree/0dcb5c73efff8aecffccbcdfbc04d59faafb671c) in a temporary directory, builds both programs and runs all tests. Pass `--nocapture` for per-instruction compute usage. For repeat runs, set `ORE_SO` to an existing build of the same revision. Plain `cargo test` skips tests that require both SBF binaries.

[The integration tests](tests/lifecycle.rs) run in LiteSVM. ORE genesis accounts, global round resets, and external changes to rewards or account state are simulated. The actual compiled programs handle deployment, checkpointing, claims, token operations and vault state transitions. No RPC endpoint, wallet or validator is required.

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

Use [`Addresses::instruction`](src/instruction.rs) to construct the Borsh instructions. The program derives a single vault, signer and mint from its program ID. It checks account addresses and permissions against the same builder. The signer is a separate system wallet. The wrapper exposes no arbitrary signing or withdrawal instruction.

| Action | Caller and effect |
| --- | --- |
| `Initialize` | A sponsor creates the vault, mint, escrow and ORE account. The sponsor covers setup rent, including the signer wallet's rent floor. |
| `Subscribe` | Each depositor signs once. The receipt records a cumulative contribution interval. |
| `Deploy` | Anyone can trigger the fixed square selection for an already open round. The wrapper checks the actual SOL debit, including miner rent and checkpoint costs. |
| ORE checkpoint | Anyone can call `ore_api::sdk::checkpoint` directly for the signer. The last deployment must be checkpointed before the next deployment or settlement. Expired rounds can forfeit rewards. |
| `Settle` | Anyone can finalize after mining or after a failed funding window. The vault fixes the refund pool, mints against positive backing and revokes mint authority atomically. Zero proceeds close the series without shares. |
| `Collect` | The depositor signs for their SOL and escrowed shares. Each allocation uses cumulative floors, so collection order cannot change payouts. Closing the receipt returns its rent. |
| `Sync` | Anyone can refresh the backing snapshot and [Scaled UI Amount](https://solana.com/developers/docs/tokens/extensions/scaled-ui-amount) multiplier. A zero backing value flags impairment. |
| `Redeem` | The holder signs with a basis-point amount, maximum raw cost, minimum ORE payout and expiry slot. The program measures the claim, burns shares, pays only the measured increase and reloads the miner and supply. |

The prototype uses associated token accounts. Create the holder's Token-2022 share account before collecting shares and their original SPL Token ORE account before redeeming. Both mints use 11 decimals. Wallets may show raw or scaled amounts. A direct token burn pays nothing. Burning the final shares outside the wrapper permanently orphans the position. Small balances may be below the minimum one-basis-point exit.

## Test parameters and limits

[Fixture constants](src/state.rs) allow subscriptions in slots 1–99 and deployments in slots 100–499. Funding requires 100 million lamports with a one billion cap, at least 10 million per wallet and at most 64 receipts. Each round deploys one million lamports on each of 25 squares. The cumulative debit cap is 90 million lamports. There is no executor fee, auto-reload or operating reserve. Settlement allocates the signer balance above its rent floor. Setup rent stays locked.

The wrapper signs one [ORE deployment](https://github.com/regolith-labs/ore/blob/0dcb5c73efff8aecffccbcdfbc04d59faafb671c/program/src/deploy.rs) per trigger. A funded permissionless automation account would allow direct ORE calls outside the wrapper's slot checks. This implementation keeps automation empty and skips rounds waiting for their first deployment.

Before any pilot, verify the deployed ORE binary and layouts, exercise global resets and expiry on a fork, select real funding terms, measure redemption rounding and transaction limits, test wallet support, and obtain independent program and economic review. The current tests do not establish production compatibility or liquidity.
