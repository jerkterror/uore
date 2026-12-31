# Formal checks for liquORE accounting

These checks answer specific questions about integer accounting and state transitions. [Kani](https://model-checking.github.io/kani/usage.html) calls the Rust methods in the Anchor program and the shared accounting crate. A separate [Z3 integer model](https://microsoft.github.io/z3guide/docs/theories/Arithmetic/) checks the underlying formulas across larger domains. Neither run requires a wallet, a Solana node or access to a live deployment.

## Run

From the workspace root, with Rust, rustup, Bash, awk and uv available, install [Kani 0.69.0](https://github.com/model-checking/kani/releases/tag/kani-0.69.0) in a development environment.

```sh
cargo install --locked kani-verifier --version 0.69.0
cargo kani setup
./verification/check.sh
```

The runner uses uv to supply Z3 5.5.0 for both Python and the Kani harnesses that select it. The first run downloads dependencies. Use `KANI_JOBS=1` on memory-constrained hosts. For one Rust check, run

```sh
uv run --no-project --with z3-solver==5.5.0.0 cargo kani -p uore-epoch --lib \
  --harness zero_supply_cannot_assign_old_assets
```

[The runner](check.sh) checks that Kani reports all harnesses successful and reaches all declared `cover!` examples. A reachable example helps detect an accidentally empty input set. It cannot establish that every useful case was specified. The runner reads Kani's terse output, so review its counting logic when upgrading Kani. Compilation can warn about unsupported foreign functions and caller location in dependencies. Kani rejects paths that reach unsupported constructs. Keep all default checks enabled.

## What the Rust harnesses establish

[Source and assumptions](../programs/uore_epoch/src/math/proofs.rs) · [Program methods](../programs/uore_epoch/src/math.rs) · [Receipt custody](../programs/uore_epoch/src/positions.rs) · [Pricing](../crates/accounting/src/lib.rs)

The harnesses compile under `cfg(kani)` only. They use the normal program methods and dependencies without stubs. Inputs span their Rust types unless the harness fixes a field or constrains it with `assume`. Every row refers to the given function calls. The harnesses exercise Rust methods directly. They skip Anchor account validation and token transfers.

| Rule | Scope and assumptions |
| --- | --- |
| SOL custody | For arbitrary ledger amounts, the guard accepts exactly balanced net spending with enough lamports for unpaid refunds and the supplied rent floor. |
| Zero supply in the shared pricing helper | With a shared native reward factor and consistent balances, `admission` succeeds only from an empty old miner and issues exactly net backing. Settlement has a separate bootstrap path described below. |
| Principal split | For any issuance and consistent locked amounts, successful splits conserve the award and respect the reserve. A positive lock requires a sole receipt. Principal overflow rejects the split. |
| Capacity | For all `u64` balances at 250 and 500 basis points, the guard rejects vault balances above the global amount and otherwise implements the strict cross-product test. Equality and zero global supply close capacity. |
| Burn quote | Every successful pre-claim quote respects the slot deadline, wallet balance and maximum burn. A partial quote cannot use up supply. The reserve and actual minimum output are enforced later in the redemption instruction. |
| Reward weight | At fixed backing of 2³² raw units, all awards and refined amounts from zero through that backing give the floored 100% exposure. A positive fraction below one raw unit earns zero weight. |
| Ordinary funding limit | All `u64` gains and positive active weights with no prior cutoff give `floor(gain × 1500 / 10000)`. |
| Missed expiry | Gains 0–255 and weights `1 ≤ active < cutoff ≤ 15` satisfy the exact single-floor inequality. The wider-domain result below comes from the separate integer model. |
| New income | A binding example uses 100 new raw units, weight 30, backing 1,000 and supply 985, with varying prior income and factor. Funding mints 15 shares and updates the index and baselines. |
| Replayed observation | Both voluntary and mandatory sync with unchanged factor and refined balance, positive supply and weight, no cutoff and zero carry produce no new shares or index change. |
| Activation and expiry | Two positive weights activate one second apart at ordered symbolic indices. Early, duplicate and out-of-order expiry fail. Two expiries without an intervening sync preserve the first denominator. |
| Collection after expiry | With a finalized index increase of one full index unit per weight, later growth of the global index cannot change the day’s funded entitlement, even at the maximum timestamp. |
| Repeated collection | For a one-quarter receipt and any two ordered pool totals, two collections equal a single late one. Repeating the second calculation yields zero. |
| Recovery | With one pending deployment and one later booking, the 14-day boundary controls recovery. Recovery preserves the round, deployment and budgets. Only the undeployed booking completes immediately. |

### Where settlement differs from the pricing helper

[Settlement](../programs/uore_epoch/src/native.rs) uses `admission` for positive supply. At zero supply it checks that old **net backing** and locked supply are both zero. A single raw unit of unrefined ORE can have zero value after the native minimum fee. This allows the original bootstrap miner to continue after that award. A new participant still cannot book until the reserve is funded.

The [local SBF regression](../tests/native/tests/lifecycle.rs) exercises this distinction with controlled native awards. It checks the first zero-net award, rejects another wallet, then verifies the next award funds the reserve before the original participant and permits the same booking. A cloned bank with one extra unit of positive old backing must return the price error without settling the pending round. This is a concrete integration test.

## Independent arithmetic checks

[The model](arithmetic.py) uses exact integers. Each check first requires a satisfiable domain, then asks for a counterexample. A counterexample, unknown result or timeout fails the run. The model checks bounds on specific intermediates and states where stronger assumptions, such as backing covering supply, apply. It does not translate the Rust automatically.

Three important results are worth distinguishing.

- **The 15% limit applies to realized income.** For gain `G`, surviving weight `W` and larger pre-expiry weight `C`, the split calculation yields `floor(3 × G × W / (20 × C))` for all admissible `u64` values. For `G = 9`, `W = 3`, `C = 4`, this pays one raw unit. Flooring the ordinary cap before applying the survivor fraction pays zero.
- **Issuing reward shares preserves the holder floor.** With positive backing `B` including the gain, positive supply `S`, and allocation `0 ≤ Q ≤ 0.15 G ≤ 0.15 B`, issuing `floor(Q × S / (B − Q))` gives the new shares at most `Q` of backing. Pre-existing shares retain at least 85% of this gain at issuance. This says nothing about future income or market price.
- **The index cannot allocate more than funding under the model.** Starting at zero, cumulative gross earnings in index units plus carry stay within cumulative funded shares times the index scale. This assumes the active weight equals the sum of eligible weights, arrivals start at the current index, exits freeze it, and membership changes clear carry. The proof checks one inductive funding step and the effect of discarding carry. It also checks that flooring individual allocations cannot increase aggregate claims.

Other checks cover the factor threshold, proportional payments and receipt splitting, principal pricing, ceiling burns, ownership limits and equal 25-tile budget planning. The budget result uses the planning rate. Only observed native outcomes determine actual spending.

## Review boundaries

[Kani's bounds](https://model-checking.github.io/kani/tutorial-loop-unwinding.html) and the harness assumptions matter. A two-day sequence does not establish correctness for every transaction ordering or queue length. The separate model does not prove that the Rust maintains its assumptions or that the Solana executable matches the model.

Keep the [native snapshot and LiteSVM lifecycle checks](../docs/development.md) for account identity, signer and mint authorities, transfers, actual ORE proceeds, rollback and checkpoint behavior. Independent review should cover those boundaries, queue membership across arbitrary histories, keeper liveness and changes to native programs. A passing run alone cannot establish deployment readiness.
