# Formal checks for liquORE accounting

These checks answer specific questions about integer accounting and state transitions. [Kani](https://model-checking.github.io/kani/usage.html) calls the Rust methods in the Anchor program and the shared accounting crate. A separate [Z3 integer model](https://microsoft.github.io/z3guide/docs/theories/Arithmetic/) checks the underlying formulas across larger domains. Neither run requires a wallet, a Solana node or access to a live deployment.

## Run

From the workspace root, with Rust, rustup, Bash, awk and uv available, install [Kani 0.69.0](https://github.com/model-checking/kani/releases/tag/kani-0.69.0) in a development environment.

```sh
cargo install --locked kani-verifier --version 0.69.0
cargo kani setup
./verification/check.sh
```

The same runner can include the [native compatibility and LiteSVM checks](../docs/development.md#verify-native-compatibility). Supply a previously saved, trusted snapshot and the Solana build tools. This option performs no RPC requests.

```sh
FORK_JSON=/path/to/native.json ./verification/check.sh --lifecycle
```

The runner uses uv to supply Z3 5.5.0 for both Python and the Kani harnesses that select it. The first run downloads dependencies. Use `KANI_JOBS=1` on memory-constrained hosts. For one Rust check, run

```sh
uv run --no-project --with z3-solver==5.5.0.0 cargo kani -p uore-epoch --lib \
  --harness zero_supply_cannot_assign_old_assets
```

The receipt-close harness initializes Anchor account buffers larger than CBMC’s default field sensitivity limit of 64 bytes. The runner passes `-Z unstable-options --cbmc-args --max-field-sensitivity-array-size 512` at the end of the Kani command so the solver can track individual bytes efficiently. Include those options when running the close harness alone. This changes the representation of arrays during verification. The safety and unwinding checks stay enabled.

[The runner](check.sh) checks that Kani reports all harnesses successful and reaches all declared `cover!` examples. A reachable example helps detect an accidentally empty input set. It cannot establish that every useful case was specified. Keep harness function names unique across modules. The runner compares them with Kani's terse output, so review the parser when upgrading Kani. Compilation can warn about unsupported foreign functions and caller location in dependencies. Kani rejects paths that reach unsupported constructs. Keep all default checks enabled.

## What the Rust harnesses establish

[Source and assumptions](../programs/uore_epoch/src/math/proofs.rs) · [Program methods](../programs/uore_epoch/src/math.rs) · [Receipt custody](../programs/uore_epoch/src/positions.rs) · [Pricing](../crates/accounting/src/lib.rs)

The harnesses compile under `cfg(kani)` only. They use the normal program methods and dependencies without stubs. Inputs span their Rust types unless the harness fixes a field or constrains it with `assume`. Every row refers to the given function calls. They exercise Rust methods directly. Generated transaction-level account validation and transfers are outside the Rust harnesses.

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

### Solvency and recovery across calls

The [transition harnesses](../programs/uore_epoch/src/math/proofs/flows.rs) connect several of these rules. The scope column matters when interpreting a passing result.

| Rust behavior | Scope |
| --- | --- |
| Early refund followed by late native SOL | Two receipts own 3/8 and 5/8 of 2³⁰ lamports. For each positive deployment up to the budget and each return from zero through that deployment, the first recipient can take the increase. Both payments plus net spending and at most one lamport of dust exhaust the budget. |
| Receipt validation | A 3/8 receipt, arbitrary pool, day ID and prior payment. The due calculation rejects a different day or an excess prior payment. |
| [Closing a receipt](../programs/uore_epoch/src/math/proofs/close.rs) | Call `CloseReceipt::finish` on a 1/4 receipt with a 2³⁰ lamport budget, variable remaining SOL, full-width principal, weight, counters and receipt day, and an index increase of four units. The reward pot must fit in `u64`. Success requires a matching day, both finality flags, a positive receipt count and exact payment of all three floored rights. Only success decrements the count. |
| Joining the reward queue | Arbitrary prior weight and positive tail with room for the new weight. Appending a positive day records the current index, keeps the head and clears carry. Adding zero weight leaves the queue and carry intact. |
| Leaving the queue | One valid head with arbitrary surviving weight, index, carry and consistent prior cutoff. Removing it freezes its end index and preserves its start, previous collections, surviving weight and original cap denominator. |
| Historical recovery | Recovering a missed day after later service has started or finished preserves the later service and the earlier day’s original balance. Repeating recovery fails. |
| Stalled first deployment | A later booking made during day two with any of 1,100 round offsets and any of 1–30 days of advance notice. If the board stops, the fallback deadline uses the original estimate of 144 seconds per remaining round plus 14 days. The earlier on-chain proof of arrival is exercised separately in the VM. |
| Delayed funding | Seven units of active weight survive from ten. Two separate gains of 100 units use the original denominator once, then the ordinary limit. The index and remainder must reflect 10 and 12 issued shares respectively. |
| Overdue expiry | At or after the head deadline, both types of synchronization must fail before recognizing new income. |
| Admission | With positive old backing of 2⁴⁰ raw units, supply equal to 3/4 of that backing, a common native factor and another global holder, vary the win up to the backing ceiling less the old backing. The issue equals the floor of 3/4 of the net addition. |

The closure harness constructs Anchor account wrappers with the real discriminators, then sets the symbolic account contents. Its unwind bound of 33 covers the 32-byte key comparisons. LiteSVM separately exercises the instruction constraints, transfers and return of rent.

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

## What stays covered over time

[The transition model](transitions.py) checks an initial state and preservation under the modeled operations. Induction allows any finite number of those operations. The model uses mathematical integers and assumes successful checked updates, authentic inputs, valid queue membership and atomic transactions. The proof variables below add no fields to the program.

**SOL.** For a single mining day with a frozen contribution total, the model partitions the money after every deployment, return, recovery, completion and refund.

```text
net spent on settled rounds = deployed − returned − still deployed
unpaid budget               = remaining − already refunded
committed                   = net spent + still deployed + unpaid budget + already refunded
budget account              = rent and unsolicited funds + unpaid budget
```

Pending exposure includes any native credit awaiting financial settlement. A pending deployment can return anything from zero to its gross amount. Only the verified return re-enters the refundable balance. The model disallows a second deployment with unresolved exposure and keeps recovered capital out of future deployments.

**Receipts.** For each pool of size `P`, a receipt with contribution `A` out of total `T` is entitled to `floor(P × A / T)`. The proof adds a receipt to an arbitrary prefix. The gap between the prefix’s exact and floored rights stays below one unit per receipt. Prior payments against a smaller pool stay covered. When contributions sum to `T`, at most `n − 1` raw units remain after paying all `n` receipts. Apply this separately to refundable lamports, principal shares and the day’s funded reward shares. A receipt can satisfy the modeled closure condition only after finalization and exact payment of all three rights.

**Finishing a receipt.** Once the day and rewards are final, count the positive unpaid balances among SOL, principal and rewards. This count is between zero and three. If it is positive, there is a covered payment. Any full payment of one outstanding balance decreases the count by one and preserves coverage of every other claim. Once it reaches zero the payment conditions for receipt closure hold. This gives a path with at most three payments plus closure, assuming correct accounts, authorization, a positive outstanding receipt count and successful local execution. It places no time bound on native settlement.

**Reward escrow.** Let `W` be the sum of active weights, `I` the current index, `O` the sum of each active weight times its opening index, and `X` the cumulative frozen earnings in index units. Include historical paid and closed receipts in the lifetime totals. With `F` lifetime funded shares, the invariant is

```text
0 ≤ W × I − O + X + carry ≤ F × 10¹⁸
```

Activation adds the new weight times the current index to `O`. Expiry moves the departing day’s earnings into `X`. Neither operation creates past earnings. A funding step accounts for the quotient and remainder. Flooring by day and then by receipt can only decrease total rights. Subtracting prior payments leaves enough funded inventory for all outstanding claims.

**SPL supply.** The model checks both supply identities across principal and reward issuance, collections, gifts, redemptions and independent burns. Accounts are classified by their tracked balances. Any gift into a vault is counted once as surplus.

```text
supply = reserve + uncollected principal + uncollected rewards + wallets + surplus
supply = gross principal minted + rewards minted − all burns
```

The first identity includes unallocated rounding dust in the respective uncollected balances. Subtract the permanent reserve from gross principal issuance before splitting participant rights. After full reserve funding the modeled circulating debits cannot consume it.

**Redemption.** Before subsequent fee redistribution, gross native ORE equals remaining gross ORE plus measured output plus the native fee. For a vault with another global holder, splitting a claim changes the sum of output and remaining net backing by at most one raw ORE unit in either direction. If the vault holds all global unrefined ORE, full exit is fee-exempt and a partial claim can instead reduce this sum by the full fee until redistribution.

For supported fractions, the holder receives less than the exact pro rata value of the rounded-up burn plus one raw ORE unit. Remaining backing is greater than its corresponding pro rata value less one raw unit. These are per-claim bounds. A wallet’s largest affordable fraction is `floor(10,000 × wallet / supply)` basis points. A successful maximum claim leaves less than one basis point of the original supply in that wallet. A zero fraction, a zero-output quote, arithmetic limits or unavailable native processing can still prevent direct redemption.

## Local execution evidence

[The recovery scenarios](../tests/native/tests/flows/mod.rs) and [the reward and redemption scenarios](../tests/native/tests/flows/rewards.rs) use disposable LiteSVM banks, the locally built liquORE program and the ORE executable from a checked snapshot. Tests control the board, clock, award, factor or entropy as needed. They use live account deltas and independent integer calculations. The keeper pays transaction fees when measuring recipient balances.

| Exercise | Required outcome |
| --- | --- |
| Pay the active day first, the future day first, or wait for late settlement | Identical final balances, receipt records and issuance. A changed ORE deployment slot blocks settlement while local recovery still works. Late credit needs a compatible native program. |
| Incomplete, forfeited and fully refunded checkpoints | No credit for a missing result. Forfeiture returns zero. A native refund returns the full deployment. Neither zero-output path mints principal or creates reward weight. |
| Capacity closure and a stalled board | Normal day-end refunds work while capacity stays closed, including after 28 days. When service actually stalls, repeated observations cannot reset the fallback. Reopening cannot reuse refunded funds. |
| Overlapping rewards and an 80% redemption | An owner who transfers their shares retains the receipt. The cap binds after a large redemption. A rejected minimum output rolls back ORE and SPL changes. An overdue combined collection also rolls back the principal leg. |
| Checkpoint before expiry, settlement afterward | The checkpoint and live income segments both use the original cap denominator. The survivor receives only its fraction. Replaying the observation mints nothing. |
| Independent burn after native credit | A holder can redeem before credit. Settlement is required after credit and prices the new award using actual surviving supply. Escrow donations change no entitlement. |
| Final circulating holder | Exercise exact exit, a sub-basis-point remainder and a burn of all circulating shares. Subsequent mining uses the existing price and preserves the reserve. |
| [31 unequal wallets](../tests/native/tests/flows/participants.rs) with early, late and mixed collection | All three orders yield identical balances per wallet after late settlement, repeated collection and expiry. All receipts close and each pool retains less than one raw unit per receipt after allocation. |
| All eight payment subsets on one expired receipt | Ten simulated years after expiry, with the native version check blocking further synchronization, only the fully paid receipt closes. Its owner recovers receipt rent. |

**Cleanup cost.** In the forfeiture case, the 3/8 and 5/8 refunds leave one lamport unallocated. Both participants receive their full floored amounts and recover receipt rent. The [day closure guard](../programs/uore_epoch/src/lib.rs) requires exact equality of remaining and refunded SOL, so that lamport keeps both the mining day and its budget open with their rent. In the full-return case the two final top-ups together include that earlier lamport. Both rents then return to the original payer. A reconciliation must include the prior residual when comparing new payments with new funding. No test or instruction allocates the residual to the last claimant.

## Review boundaries

[Kani's bounds](https://model-checking.github.io/kani/tutorial-loop-unwinding.html) and the harness assumptions matter. A two-day sequence does not establish correctness for every transaction ordering or queue length. The separate model does not prove that the Rust maintains its assumptions or that the Solana executable matches the model.

Recoverability here means the modeled accounts retain the right to collect, and the tested local transactions can deliver it. This requires valid accounts, the appropriate signers, transaction inclusion and any necessary queue processing. The tests cannot guarantee that someone will submit a transaction, a native claim will remain available or a missed native award will be recovered. The Kani receipt check covers the handler body for its stated inputs. Z3 checks the general payment condition, and LiteSVM exercises the compiled instruction.

Keep the [native snapshot and LiteSVM lifecycle checks](../docs/development.md) for account identity, signer and mint authorities, transfers, actual ORE proceeds, rollback and checkpoint behavior. Independent review should cover those boundaries, queue membership across arbitrary histories, keeper liveness and changes to native programs. A passing run alone cannot establish deployment readiness.
