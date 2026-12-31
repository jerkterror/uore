# liquORE technical guide

[Overview](../README.md) · [Build and test](development.md) · [Anchor entry points](../programs/uore_epoch/src/lib.rs)

This guide describes the local `uore_epoch` 0.3 program, its Rust clients and the [TypeScript SDK](../sdk/README.md). The numbers below are the settings in this source tree. They do not imply a launch, a deployed council, an approved risk limit or an audited release.

A **mining day** spans 1,100 consecutive native ORE rounds, usually about 24 hours. The program and SDK call this interval an `epoch`. Solana epoch boundaries and calendar dates have no effect on it.

| If you want to check | Start here |
| --- | --- |
| What a share buys and what stays with the miner | [Ownership](#ownership) · [Redemption](#redemption) |
| Who holds each asset and who can sign | [Account map](#account-map) · [Initialization](#initialization) · [Upgrades and trust](#upgrades-and-trust) |
| How spending and issuance work | [Mining days](#mining-days) · [Round execution](#round-execution) · [Share pricing](#share-pricing) |
| Where rewards and refunds come from | [Mining rewards](#mining-rewards) · [Collection and refunds](#collection-and-refunds) |
| What happens if mining stops | [Capacity and recovery](#capacity-and-recovery) · [Keepers](#keepers) |
| How to integrate or review the program | [Wallet transactions](#wallet-transactions) · [Instruction reference](#instruction-reference) · [Review checklist](#review-checklist) |

## Ownership

ORE records mining output and refining rewards against a miner account. liquORE controls **one** such account. It starts empty. Participants supply SOL for future mining, and verified output becomes backing for one fungible mint. The program has no instruction for depositing an existing personal ORE position or exchanging liquid ORE for newly issued shares.

Two records serve different purposes.

| Record | Belongs to | Rights |
| --- | --- | --- |
| A liquORE balance | Current SPL token holder | Transfer shares or burn a supported quantity for a native ORE claim against the pool |
| A mining receipt | Original participant | Collect that mining day’s share of mining output, funded mining rewards and unused SOL, less previous payments |

If Alice mines and transfers her entire collected balance to Bob, Bob can redeem without a receipt. Alice keeps her receipt. Bob’s redemption reduces the pooled position. Neither party can choose whose ORE to claim or withdraw only its unrefined portion. The program asks ORE to claim the same proportion of the pooled miner’s unrefined and refined balances.

```mermaid
flowchart TD
    Participant[Participant] -->|Commit SOL| Budget[Mining day SOL account]
    Budget -->|25 equal deployments| Miner[One native ORE miner]
    Miner -->|Verified SOL return| Budget
    Budget -->|Unused SOL| Participant
    Miner -->|Mining output| Principal[Principal shares]
    Miner -->|Eligible refining income| Rewards[Funded reward shares]
    Principal -->|Collect with receipt| Wallet[Participant wallet]
    Rewards -->|Collect with receipt| Wallet
    Wallet -->|SPL transfer| Holder[Another holder]
    Holder -->|Burn shares| Redeem[Proportional native claim]
    Miner -->|Liquid ORE| Redeem
    Redeem -->|ORE| Holder
```

The mining and income arrows describe **accounting**. Unrefined ORE and accrued refining rewards remain in the native miner until claimed. The two distribution accounts hold newly minted liquORE. SOL never backs those tokens.

## Account map

A program-derived address (PDA) identifies an account or a signing authority without a private key. The [program address](../programs/uore_epoch/src/lib.rs) is for development. Unless marked otherwise, the seeds below are under that program. String seeds are literal bytes, `id` is a little-endian `u64`, and `owner` is the participant’s 32-byte public key. Use the canonical bump.

| Seeds or address | Owner or authority | Purpose |
| --- | --- | --- |
| `protocol` | liquORE | Singleton state, the unresolved round, recognition baselines and reward queue |
| `epoch, id` | liquORE | Aggregate commitment, spending, returns, issued principal, reward indices and receipt count |
| `receipt, id, owner` | liquORE | One immutable contribution per wallet per mining day plus cumulative amounts paid |
| `epoch_sol, id` | System Program | Physically isolated lamports for one mining day, including its rent reserve |
| `miner_authority` | System Program, zero data | Signs narrowly defined native calls and holds the external operating reserve |
| ORE miner derived from `miner_authority` | ORE | One pooled mining position with the native authority set to the PDA |
| `mint` | Original SPL Token Program | 11-decimal liquORE mint, no freeze authority |
| `mint_authority` | liquORE signer | Issues verified principal and funded reward shares |
| `principal` and `principal_authority` | SPL account and liquORE signer | Settled, uncollected principal for all mining days |
| `rebates` and `rebate_authority` | SPL account and liquORE signer | Funded, uncollected reward shares for all mining days |
| `permanent` | SPL account | Backed reserve shares included in supply |
| `liquore-reserve-v1, mint` under the **SPL Token Program** | Authority of the new permanent token account | Outside the wrapper’s signing namespace |
| `miner_authority`’s associated account for the ORE mint | SPL account | Temporarily receives the measured native claim |

The [state definitions](../programs/uore_epoch/src/math.rs) allocate 256 bytes for `Protocol`, 243 for `MiningEpoch` and 80 for `MiningReceipt`, including each eight-byte Anchor discriminator. The [token and receipt constraints](../programs/uore_epoch/src/positions.rs) bind the mint, authorities, signer and payout destinations. The [native adapter](../programs/uore_epoch/src/native.rs) checks the selected ORE accounts, their layouts, owners and results. The [instruction builders](../ops/src/calls.rs) derive the expected account lists.

### External state

| Account | Why the program reads it |
| --- | --- |
| ORE Board and Round | Current round ID, open slots, native round evidence and checkpoint deadline |
| ORE Miner and Treasury | Authority, actual tiles, checkpoint ID, cumulative SOL returned, reward factor and global totals |
| ORE Automation | Must be empty on the controlled paths so independent automation cannot change deployment or direct returns |
| ORE configuration and Entropy ProgramData | Check the mining configuration and supported Entropy deployment before new spending |
| ORE ProgramData | Check native deployment identity before interpreting version-sensitive state |
| ORE mint and treasury token account | Verify the native redemption route |
| Solana Clock, Rent, loader and token programs | Slots, timestamps, account minimums, version checks and asset operations |

## Initialization

[Initialization](../programs/uore_epoch/src/initialization.rs) is a one-time operation. It records the current ORE board ID as genesis, creates the original SPL mint and three token accounts, and records the bootstrap payer. The native miner must be empty. ORE creates it on the first successful deployment. There is no initial token balance.

- **Local build.** Initialization requires a slot below 100 and absent council and wrapper ProgramData arguments. It is intended for fresh test banks.
- **Authenticated build.** The `authenticated-init` feature requires two compile-time public keys. The payer must match `LIQUORE_BOOTSTRAP`. The council must match `LIQUORE_COUNCIL` and pass the [governance checks](#upgrades-and-trust). Compiling without either key fails.

The operating account needs enough lamports for its own zero-data rent minimum, the native miner’s rent minimum and the first native checkpoint fee. The [setup planner](../ops/src/setup.rs) reads live rent, quotes any shortfall and creates the miner authority’s ORE associated token account idempotently. It can put these instructions and initialization in one unsigned transaction. Participant commitments cannot fund those setup costs.

### Bootstrap and permanent supply

Until the protocol records **one whole liquORE** in the permanent reserve, only the bootstrap payer can commit SOL. Their verified mining output funds the reserve first, potentially over several settlements. Any excess goes into that mining day’s principal distribution. This gives the payer initial access, with no separate issuance price, free allocation or right to withdraw other users’ assets.

For fresh installations the permanent account’s token owner is derived under the original SPL Token Program. The wrapper cannot sign for it. There is no delegate or separate close authority. Settlement also recognizes the earlier `permanent_authority` PDA on existing accounts. Those accounts retain their original trust assumptions. This reserve establishes a supply floor. It provides no trading liquidity or price guarantee.

## Mining days

The [program](../programs/uore_epoch/src/math.rs) derives the mining day from native round IDs. Let `g` be the board ID at initialization and `r` the current native round.

```text
epoch(r) = floor((r - g) / 1,100)
epoch i covers [g + 1,100i, g + 1,100(i + 1))
```

Mining day zero is the initial booking window. The current builds accept target IDs 1 through 100 inclusive, only 1 to 30 mining days ahead. The [client helper](../programs/uore_epoch/src/client.rs) suggests seven where possible. It can offer a shorter schedule near the last ID. It must never shorten or move an already requested booking silently.

The round count is fixed at build time. Changing it remaps existing commitments to different round IDs. Use a fresh local bank for this build. Account layouts, the 180-day earning period and the 14-day recovery timeout are unchanged. Both time limits use elapsed seconds.

Creating a mining day record and committing funds are separate instructions. A sponsor can pay the account costs. A participant signs one commitment of at least **0.01 SOL per mining day**. It cannot be increased, cancelled or transferred. Enrollment closes when that mining day starts. No participant list is needed to freeze the total commitment `T`. A receipt with commitment `A` owns the fraction `A / T` of that mining day’s distributable amounts.

### Spending plan

For a spendable balance `B` in lamports and `N` remaining eligible round IDs including the current one, the plan reserves enough for a final gross deployment. The expected loss fraction `10,504 / 100,000` is a planning input derived from the ordinary 25-tile return pattern. Actual observed returns determine spending.

```text
plan(B, N) = 25 × floor(B × 100,000 / (100,000 + 10,504 × (N - 1)) / 25)
target     = plan(T, 1,100)
gross      = min(target, plan(remaining, N))
per tile   = gross / 25
```

For a 1 SOL mining day, the opening target is 8,588,175 lamports, or 343,527 per tile. The target updates at each accepted commitment before mining starts. A missed round cannot raise the target or extend the mining day. An insufficient balance or a per-tile amount below ORE’s minimum prevents deployment.

Returned SOL may finance another round in the same mining day. Cumulative gross deployment can therefore exceed the initial commitment. The useful reconciliation is

```text
net SOL spent     = deployed - returned
remaining         = committed - net SOL spent
unpaid SOL        = remaining - refunded
```

The budget account must cover unpaid SOL. Normal commitments and deployments also require the rent floor. Unsolicited lamports never increase the ledger balance. The [custody tests](../programs/uore_epoch/tests/custody.rs) cover unequal contributions and late returns.

## Round execution

All three steps are permissionless. A keeper pays to submit the transaction. The program derives the financial outcome. Only one deployed round can await settlement across the entire pool.

1. **Deploy.** Check the canonical open board, matching round PDA, mining day ID, capacity, native versions, recovery state and operating reserve. Synchronize eligible income. Stage only the permitted gross amount and invoke ORE for all 25 tiles. Read the miner back and compare its round, tile array, prior checkpoint, actual deployment delta and prior balances. Store the gross amount, mining day ID, provisional deadline and return baselines.
2. **Checkpoint.** Wait until the board advances. If another caller already checkpointed the miner, verify the state directly. Otherwise call the [native checkpoint](https://github.com/regolith-labs/ore/blob/6fd96c3978b74dd53b8123f1491f559067c23a9f/program/src/checkpoint.rs) and read the miner again. Both round IDs must match the outstanding deployment. A successful call alone is insufficient. An expired round may advance its checkpoint ID with zero credit.
3. **Settle.** Require the matching checkpoint. Verify the increase in lifetime SOL returned, the actual lamports received by the authority and the maximum gross exposure. Price only the new unrefined award. Allocate the permanent share if needed, mint the balance to principal escrow, record the reward weight and transfer verified SOL back to the originating budget. Reconcile custody and clear the outstanding round in the same transaction.

Settlement can run after an independent native checkpoint. It never requires the participant accounts. Processing the same award again fails because the stored deployment has been cleared.

### Why the order matters

Native checkpointing updates existing refining rewards before adding a mining award. The wrapper reconstructs that boundary using the miner’s recorded factor. It removes the award from both miner and global unrefined balances when pricing the previous position. It funds prior eligible rewards, prices principal using the resulting supply, then accounts separately for any change up to the live treasury factor. A zero-output checkpoint cannot rewind an already observed factor.

Between deployment and native credit, a redemption can change the stored balance used as the baseline. Once ORE credits the new round, synchronization and redemption wait for settlement. This prevents existing holders from claiming a mining award before the new shares exist. The exact historical global balance at a past checkpoint is unavailable if other miners have since claimed. The implementation reconstructs the previous position from current totals and the verified award.

## Share pricing

The [shared accounting crate](../crates/accounting/src/lib.rs) implements pricing for the program and clients. ORE and liquORE both have 11 decimals. One base unit is `10⁻¹¹` of a token. Financial instructions use checked integers, with wider intermediate products where needed. Display estimates may use floating point off chain.

| Symbol | Quantity at a single accounting boundary |
| --- | --- |
| `U` | Pooled unrefined ORE |
| `R` | Pooled refined ORE including pending accrual |
| `G₀` | Global outstanding unrefined ORE, including the pool |
| `S` | Actual SPL mint supply, including both distribution accounts and the reserve |
| `B` | Net backing in ORE base units |
| `D` | Newly credited unrefined ORE for this settlement |

### Backing and exchange rate

The treasury publishes a cumulative refining factor. ORE stores the factor last applied to the miner. The [native miner implementation](https://github.com/regolith-labs/ore/blob/6fd96c3978b74dd53b8123f1491f559067c23a9f/api/src/state/miner.rs) uses signed fixed-point values with 48 fractional bits. With nonnegative raw factor readings `F` and `F_seen`, the wrapper computes

```text
pending = floor((F - F_seen) × U / 2^48)
R       = miner.ore_refined + pending

fee(x, global) = max(1, floor(x / 10))   when 0 < x < global
               = 0                       when x = 0 or x = global

B       = U - fee(U, G₀) + R
rate    = B / S                          when S > 0
```

A decreasing factor, inconsistent global totals or overflow stops the calculation. The fee exception depends on the **entire native unrefined supply**. The last liquORE holder is not necessarily the last native miner. The rate is a valuation based on a hypothetical full native claim. It is neither a market price nor an exact partial-claim quote.

Unrefined ORE earns refining income. Refined ORE adds backing but does not earn more refining income. An informative measure of the productive portion is `(U - fee(U, G₀)) / B` when backing is positive. As refined ORE accumulates, this fraction can fall. A transfer does not change it. New mining can increase it. The program does not trade, stake or reinvest ORE.

### Principal issuance

Let `B_before` be the net backing of the pre-award position and `B_after` the backing including `D` at the same factor. Remove `D` from both miner and treasury unrefined balances for the first calculation. The difference captures actual fee rounding.

```text
added  = B_after - B_before
issued = floor(added × S / B_before)
```

The initial positive net award establishes one raw share per net ORE base unit. Zero supply with positive old backing is rejected. A first award of one atom can have zero net value because of the minimum fee. Only the exclusive bootstrap participant can continue from that state. A zero-output round mints no principal.

For example, assume the pool has 1,000 unrefined ORE, 225 refined ORE and 1,000 shares. Other miners have unrefined balances. Net backing is 1,125 ORE. One new ORE adds 0.9 net ORE and issues 0.8 shares. Before and after, each share represents 1.125 net ORE. The holder’s balance does not rebase.

**Follow one receipt.** Assume the permanent reserve is already funded. Alice committed 0.25 SOL of the 1 SOL pooled for a mining day. In the example above she can collect 0.2 of the 0.8 new shares as soon as settlement completes. If she transfers them to Bob, the pool still has 1,000.8 shares outstanding. Assuming no other changes, one native basis point burns 0.10008 shares. Two would require 0.20016. With just Alice’s transfer, Bob can redeem one basis point and keep the remaining 0.09992 shares.

Alice keeps her quarter of the remaining entitlements for that mining day. If 0.1 SOL is unused at finalization, her refund is 0.025 SOL. Future funded mining rewards follow the same quarter share, regardless of Bob’s decision.

**Independent burns.** An ordinary SPL burn reduces the supply without removing backing. The next valuation uses live supply even if a burn occurred during deployment. No share count is inferred from past issuance. A direct burn has no ORE payout.

**Rounding.** Flooring an award leaves less than one raw share of value with existing holders. After the reserve is fully funded, `S ≥ 10¹¹` raw shares and checked backing is at most 3,000,000 ORE. The loss from that floor is below 0.00003 ORE per award. This bound concerns aggregate principal issuance. A tiny award may still lose its entire value. If positive output produces zero principal, the mining day record tracks the gross output in `dust_awards` and earns no weight for it. The program can still settle. Receipt rounding is separate.

## Mining rewards

New mining introduces productive unrefined ORE. The incoming miner also acquires a share of older refined ORE, which earns no additional refining income. **Reward weight equals 100% of the productive exposure shared with existing holders.** The weight sets a target for future income. Actual compensation depends on refining income, the 15% pool-wide cap, the eligibility window and rounding. There is no upfront bonus or guaranteed recovery of forgone yield.

### Weight and eligibility

When existing supply and newly issued principal are both positive, compute the [round weight](../programs/uore_epoch/src/math.rs) once using the pre-award refined amount and post-award net backing.

```text
round weight = floor(D × R / B_after)
epoch weight = sum of qualifying round weights
```

The 1 ORE award in the previous example adds 0.19984012789 ORE-equivalent of weight. This number cannot be transferred, redeemed or collected. It is a temporary input to the allocation of future income. The first contribution receives no weight because it improves no existing holder’s position.

At the end of a mining day with deployments, `finalize_epoch` synchronizes prior income before recording the current index and adding its weight. Activation uses the transaction’s timestamp. A delayed finalization cannot claim earlier income. Eligibility lasts **15,552,000 seconds (180 days)** from activation. A mining day with zero weight skips the queue.

### Funding

`sync_rewards` is permissionless, including during mining inactivity. Settlement, redemption and activation also reconcile income at their required boundaries. Let `W` be total active weight, `ΔF` the raw factor increase since recognition, `G` the verified increase in refined ORE, and `B` the net backing including that increase. In the ordinary case,

```text
target = floor(W × ΔF / 2^48)
cap    = floor(3 × G / 20)
Q      = min(target, cap)
E      = floor(Q × S / (B - Q))
```

The cap limits all active mining days together to **15% of newly recognized refining income per synchronization**. Existing shares retain at least 85% of that income. When the target exceeds the cap, active weights share the available amount proportionally.

Funding requires live weight and supply. A positive allocation requires `Q < B`. Issuing `E` shares to the reward account gives them at most `Q` of current backing, since `E × B / (S + E) ≤ Q`. The program never deducts `Q` from backing a second time. The unpaid portion of a target does not create debt. No deposited SOL, returned SOL, mining principal, token donation or projected yield qualifies as refining income.

For example, suppose 10 ORE of new income brings backing to 1,010 ORE while supply is 1,000 shares. A target of 3 ORE is capped at 1.5 ORE. The program issues 1.48735746157 shares. They participate immediately in future changes to the exchange rate.

### Index and expiration

The cumulative share index `I` uses scale `K = 10¹⁸`. The remainder is carried only while the membership is unchanged.

```text
numerator   = E × K + remainder
I           = I + floor(numerator / W)
remainder   = numerator mod W
epoch total = floor(epoch weight × (applicable index - start index) / K)
```

A voluntary poll that would mint no shares ordinarily preserves the active income interval. Mandatory accounting boundaries can close a fractional interval. Changes to active weight clear the division remainder to avoid attributing older income to new entrants. Aggregate funding, integer index allocation and per-receipt collection can leave small unallocated balances.

Mining days enter a first-in, first-out queue. The protocol stores the head, its deadline and the tail. Each active record points to its successor and that successor’s expiry. Positive weights are appended in mining order. The same earning duration for all entries keeps the queue ordered.

At or after the deadline, `finalize_rebate` freezes the current funded index and removes one head. It needs no native ORE call. Process all overdue heads before further funding. An expired, unfinalized receipt must wait for this step to collect rewards. Principal can still be collected separately.

**Missed synchronization.** A current treasury value cannot establish exactly when income arrived within a missed interval. The expired record keeps its last funded index. It can miss a portion of income earned before its deadline. On the first subsequent observation, the income cap for surviving weights becomes

```text
floor(3 × G × surviving weight / (20 × weight before the first expiry))
```

The formula rounds down only once. If 40% of the original weight survives, the maximum allocation for that observation is 6% of new income. The original denominator applies to both parts of a settlement split at an earlier checkpoint. The first live observation clears the cutoff even with no payout. This prevents survivors from inheriting the expired share of the cap. Anyone can synchronize before the deadline. Reliable callers still matter because unfunded income and already minted entitlements have different treatment.

## Collection and refunds

For every receipt, each entitlement is calculated independently from **cumulative** totals.

```text
collectible = floor(epoch total × receipt commitment / epoch commitment) - previously paid
```

| Mining day total | Available when | Payment |
| --- | --- | --- |
| Principal minted for distribution, after reserve funding | After any settled round | Transfer existing shares from `principal` |
| Reward shares allocated through the active or frozen index | Once funded, including after eligibility ends | Transfer existing shares from `rebates` |
| Remaining SOL, including any late verified returns | Mining day finalized or in recovery | Transfer lamports from the matching `epoch_sol` |

A 10% receipt can collect 10 shares when 100 reward shares have accrued, then 6 more when the same mining day’s total reaches 160. Collecting once at the end yields the same 16. A sale or redemption makes no change to those counters or the earning deadline. A receipt with active earning rights must stay open.

The receipt owner signs for token collection to an account they control. The `Collection` event records owner, mining day ID and the amounts actually transferred on a nonzero payout. Collection never mints or synchronizes. Anyone can pay to send an available SOL refund to the original beneficiary. Refunds can be claimed again only if new returns increase the entitlement.

Each individual floor leaves less than one base unit per receipt per asset pool. Splitting a commitment cannot increase the sum of those floors. The final claimant has no special right to the residual. Principal and reward dust stays in the distribution accounts. A receipt can close only after the mining day and reward period are final and every entitlement has been paid. Rent returns to its owner. A shared mining day account can close only after all receipts close and its recorded SOL is fully refunded. Even one lamport of unallocated SOL can prevent shared rent recovery. Excess SOL in a budget is never allocated as participant income.

## Redemption

The holder chooses a number of basis points `b` of the **pooled native position**, from 1 to 10,000. The holder also supplies a maximum burn, minimum ORE output and last valid slot. The on-chain instruction accepts holder-owned token accounts for the correct mints. The example wallet uses associated accounts.

After mandatory reward synchronization, use the actual mint supply including all escrow and permanent shares.

```text
burn       = ceil(S × b / 10,000)
claimed U  = floor(U × b / 10,000)
claimed R  = floor(R × b / 10,000)
ORE out    = claimed U + claimed R - fee(claimed U, G₀)
```

For the original 1,000-share position before the new mining award, a 50 bps claim burns 5 shares. It claims 5 unrefined and 1.125 refined ORE, pays 0.5 ORE in fees and delivers **5.625 ORE**. The [local pricing example](development.md#verify-a-redemption-quote) reproduces this calculation.

The program checks the burn, expiry, sufficient unlocked supply and positive output. It calls [ORE’s claim instruction](https://github.com/regolith-labs/ore/blob/6fd96c3978b74dd53b8123f1491f559067c23a9f/program/src/claim_ore.rs) and measures the increase in the miner authority’s ORE account. Only that increase can be paid. The measured amount must equal the quote and meet the holder’s floor. Burning shares, transferring ORE and checking the resulting miner and treasury balances are atomic. A failed check rolls the entire instruction back.

Native ORE distributes the fee across the remaining global unrefined balance. The pool’s remaining unrefined ORE can earn some of its own fee. The post-claim baseline retains the pre-fee factor and the reduced unrefined amount. The next observation recognizes this income once.

**Limits.** One basis point requires at least `ceil(S / 10,000)` raw shares and positive native output. This threshold changes as supply changes. A small balance or remainder may be transferable but too small to redeem alone. The reserve must remain intact. Native multiplication limits can require smaller claim fractions for large balances. A market sale is a separate transaction with independent liquidity and price risk.

## Capacity and recovery

Three independent limits affect operation. Each one protects a different asset or obligation.

| Condition | What stops | What can continue |
| --- | --- | --- |
| At or above the ownership limit | New commitments and deployments | Native checkpoint, settlement, synchronization, finalization, payment, redemption and SPL transfers |
| After the last eligible mining day | Further mining and new commitments | Outstanding work, reward eligibility and exits |
| Recovery opened for a mining day | Reuse of affected commitments for mining | Recovery of available SOL, reconciliation of pending work, collection and supported exits |

### Prospective ownership limit

Before taking a commitment or deploying, the program validates the canonical miner and treasury. It compares two `u128` products, so a rounded percentage cannot change the decision.

```text
allow mining when vault unrefined × 10,000 < global unrefined × limit_bps
```

The default build uses 250 bps (2.5%). The `capacity-five` feature uses 500 bps (5%). These are alternative review settings. Neither is adjustable through an instruction. The global denominator includes the vault. An empty initial miner can count as zero only before mining begins and with consistent recorded state. Zero global supply closes intake. A vault balance above the global total or a credited but unsettled award causes validation to fail.

At equality, new exposure stops. A subsequent valid check below the threshold allows it again. There is no persistent pause flag or reopening buffer. An award already in flight or an outside miner’s claim can put the pool above the threshold. The program never forces a holder to redeem. Missed rounds expire on schedule. At the next boundary, anyone can finalize a completely skipped mining day for a full refund, even while capacity remains closed, provided the required board and version checks pass.

### Emergency SOL recovery

A prolonged capacity closure can span many mining days. The [recovery logic](../programs/uore_epoch/src/math.rs) looks for a **specific overdue obligation**. The current timeout is 14 days.

| Obligation | Clock used |
| --- | --- |
| Funded mining day with no deployments and no earlier blocking miner | First commitment timestamp plus 144 seconds per native ID left to its start. This estimates the due time solely for recovery. `mark_epoch_due` can move it earlier once the board reaches that mining day. |
| Mining day with deployments or a later commitment blocked behind it | Last successful deployment or timely financial settlement of that active miner |
| Missed mining day followed by a later successful deployment | Its own due time. Recovery can release that budget without invalidating newer mining. |

A poll, synchronization, new deposit or unrelated skipped finalization cannot postpone an existing deadline. A native checkpoint alone is insufficient financial progress. The 14 days do not protect a native award against its own earlier expiry.

1. A caller opens recovery using `recover_unspent_capital` with only the protocol and target mining day accounts. Anyone may call it. No native call or privileged signature is necessary.
2. Except for an isolated historical skip, the program records the highest committed mining day ID as `recovery_through`. Existing commitments through that boundary cannot resume. Mark each affected mining day separately. Recovery can affect more than the caller’s bookings.
3. A mining day without deployments finishes immediately. An active mining day releases its demonstrably unspent amount. Any gross SOL already deployed remains separate. Refunds use the original receipt fractions.
4. If native settlement becomes possible later, the result belongs to the original mining day. Additional verified SOL increases the cumulative refund. The usual principal and reward accounting applies. A late settlement cannot restart a timed-out commitment. An irrecoverable native loss cannot be refunded from another budget.

A wallet should preview recovery, obtain explicit confirmation, reread state, then request refunds. If a change to rent minimums would leave a nonzero budget below its required balance, the wallet reports the separate reserve shortfall. It does not take rent from another receipt.

## Keepers

Anyone can submit maintenance instructions. A **keeper** is a client that watches for work, pays fees and attempts those same instructions. It has no privileged authority and cannot set the award, share price or beneficiary. There is no on-chain leader election, automatic fee subsidy or guarantee that someone will pay to keep the program moving.

### Planning and submission

The [planner](../ops/src/keeper.rs) discovers the relevant addresses, then decides from a consistent confirmed account read. The [account reader](../ops/src/bank.rs) associates each response with its slot and validates ownership and layout before decoding. It verifies that the board and work identifiers have not changed. Discovery can scan at most the 100 configured mining day addresses. There is no scan of individual participants.

- Protect an uncredited, completed native round first. Use the live `closes_at` where available. A reset can change the provisional deadline. If the round is missing before its recorded deadline, retry the read.
- Combine checkpoint and settlement when safe. Submit checkpoint alone when urgent, when expirations must be processed first, or when the pair cannot fit its simulation or fee budget. The planner uses ORE’s `TWELVE_HOURS_SLOTS` as the urgency threshold. The authoritative deadline is a slot, so the remaining wall time can vary.
- Remove expired reward heads in groups of up to ten, falling back to one. Settle already credited rounds. Finalize a completed mining day and process funded days with no deployments.
- Record when the board reaches a booked mining day. Deploy only with opt-in, an open board, adequate funds, capacity and compatible state. Deployment always has a separate transaction. During inactivity, synchronize when funded shares or an outstanding cutoff justify a write.

The [executor](../ops/src/runner.rs) allows at most one send per step. It checks the exact simulated message, signature, per-attempt fee limit, payer balance and daily allowance. Part of the fee allowance is protected for completion work. Before broadcast, it writes the attempted transaction’s identity, signature, preflight slot and last valid block height to a durable journal. The journal is tied to the ledger genesis, program and payer. Only one process may hold the local journal lease.

### Failover

A standby uses its own payer, fee allowance, journal and RPC connection. It records when it first saw an obligation and may wait for a short grace period. An imminent checkpoint or reward deadline can bypass the wait. If a response is lost, a restarted keeper checks the actual state first, then the signature status and finalized block height. It waits while an unknown transaction can still land. A confirmed signature without the expected state change needs investigation.

Two callers can both incur fees. Account constraints, recorded round IDs and cumulative payment counters guard the economic effect. A host failure, missing quorum, unavailable RPC or underfunded operator can still cause a missed round. The included [RPC adapter](../ops/src/rpc.rs) is restricted to loopback and rejects known public cluster identifiers. It is a local reference implementation.

## Wallet transactions

The [TypeScript SDK](../sdk/README.md) reads a confirmed pool snapshot and builds individual unsigned instructions. Its redemption quote includes the projected mandatory reward mint. The application supplies wallet state and handles transaction assembly, simulation, approval and confirmation.

The [read-only client](../programs/uore_epoch/src/client.rs) summarizes open receipts, separates recoverable mining days from immediately payable SOL and reports the next and final active reward expiries. Historical collection totals for closed receipts require event history.

The [wallet planner](../ops/src/wallet.rs) takes an explicit owner, payer, action and requested IDs. It reads confirmed receipts, quotes the pending commitment and account funding, and returns at most one **unsigned** transaction. The owner approves the message independently.

| Request | Behavior |
| --- | --- |
| Open, book or enroll | Up to four mining days per transaction. A sponsor can open shared records. Booking requires existing records. Enrollment can create missing ones and commit in the same transaction. |
| Collect principal, rewards or both | Up to seven receipts. If expiration is pending, the planner can still select principal and list the reward work separately. |
| Refund or close | Up to seven per group. Unfinished entitlements and shared account residuals can defer closure. |
| Quote redemption | One holder, exact burn ceiling and output floor from the simulated mandatory sync, plus an explicit expiry slot |
| Preview recovery | A separate, explicit operation that reports the potential effect on other commitments |

These group sizes are upper bounds. The [transaction checks](../ops/src/envelope.rs) enforce a 1,232-byte serialized limit, account and compute bounds, a second simulation at the selected compute limit and a fee quote. A memo or different fee payer can reduce batch size. Added wallet instructions require a new check.

For a booking of seven mining days, the first message might cover IDs 1–4. After confirmation, resubmit the original request with a fresh read. Matching receipts are skipped. The second message can cover 5–7. Conflicting amounts, duplicate IDs or an unfilled booking that has since become ineligible fail. Transactions in a series are independently atomic. Earlier confirmed bookings survive an interruption.

## Upgrades and trust

**An upgrade authority can replace all program logic.** A stated compatibility-only policy is a governance commitment. The [Solana loader](https://solana.com/developers/docs/programs/deploying) does not enforce that purpose. The program has no administrative mint, withdrawal, pause or economic configuration instruction. A replacement program could change those properties, including how assets are held and new shares are issued.

The authenticated initialization path checks a dedicated, self-managed Squads v4 multisig. It requires the expected address and derivation, seven distinct nonzero members with full permissions, a threshold of five, a delay of at least 86,400 seconds, and vault zero as the wrapper’s loader upgrade authority. The bootstrap key must be separate. The host planner additionally checks the expected roster, an exact 24-hour delay, an unused proposal history and the reviewed Squads executable data. Council membership and settings can change later.

A stale council configuration can stop operator-initiated spending. It cannot turn a client preference into a protocol-wide veto. Before rotating members, inspect and resolve outstanding approvals. A membership change alone does not guarantee that every previously approved action was cancelled. Loss of three available signers can prevent repairs.

### Native compatibility

The [on-chain checks](../programs/uore_epoch/src/compat.rs) bind version-sensitive operations to canonical loader accounts and deployment slots. The configuration account is also checked by hash. The [optional snapshot test](../programs/uore_epoch/tests/compatibility.rs) compares executable digests, deployment metadata, expected upgrade authority state, mint controls and configuration. It strips loader metadata and trailing zero padding for executable comparison.

| Dependency | Expected deployment slot | Expected upgrade authority | Source used for review |
| --- | ---: | --- | --- |
| ORE | 487,613,402 | Present | [6fd96c3](https://github.com/regolith-labs/ore/tree/6fd96c3978b74dd53b8123f1491f559067c23a9f) |
| Entropy | 428,925,245 | Present | [f26ae03](https://github.com/regolith-labs/entropy/tree/f26ae03cccab6188effb0a170b8123cf4bb54c94) |
| ORE Mint | 385,580,504 | Absent | [67cbf80](https://github.com/regolith-labs/ore-mint/tree/67cbf80dc5c20d78a44a5169473d806f284297d2) |

The [December 30 ORE deployment](https://explorer.solana.com/tx/ZCzV5LWBooymhxrMagZSrJkTRheYew1M2qjzMXGs8LcS2gjaBJXf2MG5nuCvuta7EhkfXuziBrfSYD6QmKpKExx) changed the buyback and reserve sweep paths. The pool uses neither. The [rebuild check](development.md#reproduce-the-ore-executable) matched the deployed ORE payload byte for byte. A matching snapshot covers selected accounts at one point in time. Check a fresh finalized observation before relying on those assumptions.

| Change | Expected effect with this wrapper |
| --- | --- |
| Mining configuration or Entropy deployment only | Initialization, new commitments and deployment stop. Existing accounting and exits remain available when the required ORE paths still work. |
| ORE deployment slot, even with identical code | All paths requiring the pinned ORE deployment stop, including checkpoint, settlement, sync, ordinary mining day finalization and redemption. SPL transfers, funded collection, local reward expiration, eligible refunds and emergency SOL recovery can continue. |
| New or incompatible wrapper | Reassess each path against the actual deployed program and accounts. Prior behavior is not assured. |

On December 31, 2026 the [ORE upgrade multisig](https://explorer.solana.com/address/Gd31x1kmVyXgtnSaDaeZcCyq7ynWWYTfdLoLej3yE5Wa) required three of four approvals and a [48-hour delay](https://explorer.solana.com/tx/3G2pEd3TFpKTvWvZ7DS8N6mjDvis3XmxHYTgBKmv1ZxM1KPMJMi9wwFaAp2zhVsxSQJL1A3wapaXb23hBZaUdvm). Squads [measures the delay from approval](https://github.com/Squads-Protocol/v4/blob/main/programs/squads_multisig_program/src/instructions/vault_transaction_execute.rs#L61-L71). These upstream settings can change independently of liquORE. Operators should check the current proposal and delay, review the proposed code and settle any open round before the earliest execution time. An approval never changes liquORE’s pins.

A governance delay can outlast the live round’s checkpoint deadline. When a change occurs, identify any open round immediately. A caller may be able to checkpoint directly through ORE if the new native behavior has been independently verified. Confirm actual credited balances. Review pending obligations, replay the replacement on an isolated ledger and prioritize existing claims and refunds before resuming new exposure.

A compatible in-place update preserves the program ID, miner authority and mint. A different program cannot [sign for the original miner PDA](https://solana.com/developers/docs/core/pda). Token conversion alone cannot move unrefined backing. This code includes no migration authority or conversion instruction. A replacement would require a separately reviewed route for the original backing, old receipts and outstanding claims.

## Instruction reference

The [Anchor module](../programs/uore_epoch/src/lib.rs) exposes 16 instructions. The table lists required application signers. A transaction also needs a fee payer. “Anyone” means the instruction has no privileged signer requirement. Use the generated interface for exact account order and writable flags.

| Instruction and arguments | Caller | State change |
| --- | --- | --- |
| `initialize()` | Setup payer | Verify first use, record genesis, create mint and distribution accounts |
| `initialize_epoch(id)` | Record payer | Create a future mining day record and fund the SOL account’s rent floor |
| `commit_sol(amount)` | Participant | Create a unique receipt, transfer lamports, update target |
| `deploy_round()` | Anyone | Spend the bounded gross amount, record unresolved exposure |
| `checkpoint_round()` | Any signing caller | Invoke or verify the native checkpoint |
| `settle_round()` | Anyone | Reconcile verified native results and issue shares once |
| `sync_rewards()` | Anyone | Recognize eligible income and fund the index |
| `finalize_epoch()` | Anyone | Complete a skipped mining day or activate earned weight after settlement. Supply the queue tail when appending. |
| `finalize_rebate()` | Anyone | Freeze the expired queue head and remove its weight |
| `collect(principal, rewards)` | Receipt owner | Select one or both token distributions and advance paid counters |
| `redeem(bps, max_burn, min_output, expiry_slot)` | Token holder | Execute a bounded native claim, burn shares and deliver ORE |
| `mark_epoch_due()` | Anyone | Advance the fallback due time using the board |
| `recover_unspent_capital()` | Anyone | Disable affected commitments and open local recovery |
| `claim_sol_refund()` | Anyone | Pay the verified difference to the receipt owner |
| `close_receipt()` | Receipt owner | Close a fully paid receipt and recover rent |
| `close_epoch()` | Anyone | Release eligible rent to the recorded original payer |

`id`, `amount`, `max_burn`, `min_output` and `expiry_slot` are unsigned 64-bit integers. `bps` is an unsigned 16-bit integer. Both collection flags are booleans. Other IDs come from validated accounts. The [development guide](development.md) explains how to generate the IDL.

## Review checklist

- **Conservation.** Check net SOL against each isolated budget and compare cumulative distributions with issued shares. Include uncollected balances, rounding residuals, independent burns and the permanent account.
- **Order.** Review an external checkpoint followed by a factor change, a pending redemption, late settlement, overlapping reward expiries and a second refund after recovery.
- **Authority.** Check canonical accounts, signer seeds, permanent ownership, destination constraints, loader custody and the exact executable clients expect.
- **Liveness.** Verify that reaching capacity, ending intake or missing a round still allows the appropriate exits. Check the native deadline independently of the emergency timeout.
- **Ecosystem effects.** A secondary sale can defer a native claim. The effect depends on when the buyer redeems and whether new mining was genuinely additional. Fees, participation, holder returns and market liquidity are uncertain. Neither a positive ecosystem effect nor a sustainable yield has been established.

[Back to overview](../README.md) · [Run the examples and tests](development.md)
