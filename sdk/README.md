# liquORE TypeScript SDK

**Experimental developer preview.** This repository has no public deployment, official mint or npm release. Use an isolated test ledger. The SDK reads pool state, calculates quotes and builds unsigned instructions. Wallet approval, simulation, broadcast and confirmation stay with the integrating app.

## Run an offline quote

Use Node.js 20.18 or later and npm. From the repository root, run `npm ci` and `npm test`. Installation builds the ESM package and its TypeScript declarations. The following example needs no RPC, wallet or Rust toolchain.

```sh
node --input-type=module <<'JS'
import { ORE, formatUnits, netBacking, quoteRedemption } from '@liquore/sdk'

const pool = {
  unrefined: 1_000n * ORE,
  refined: 225n * ORE,
  globalUnrefined: 100_000n * ORE,
  supply: 1_000n * ORE,
  locked: ORE,
  capacityBps: 250,
}
const quote = quoteRedemption(pool, 5n * ORE)
console.log(formatUnits(netBacking(pool), ORE)) // 1125
console.log(formatUnits(quote.received, ORE))  // 5.625
JS
```

Use `parseUnits('0.1', SOL)` and `formatUnits(amount, SOL)` at the display boundary. Amounts use bigint lamports or 11-decimal ORE and liquORE base units. The quote floors a share budget to the largest supported native basis-point claim. It returns the actual burn ceiling, native fee, output floor and unspent shares. `minimumBurn(supply)` gives the first step, subject to sufficient liquid shares and positive output.

For another project, install a reviewed Git commit with Git and npm. Replace `<commit>` with its full hash. The package is marked private to prevent an accidental registry release.

```sh
npm install 'git+https://github.com/jerkterror/uore.git#<commit>'
```

## Read a test validator

Use the same [program build](../docs/development.md#program-and-interface), account layouts and ownership setting as the validator. Use a fresh ledger for the 1,100-round build. Reusing the previous 1,000-round schedule would change which commitments cover a given round.

```ts
import { readFile } from 'node:fs/promises'
import { ORE, quoteRedemption } from '@liquore/sdk'
import { createPoolReader, redeemInstruction } from '@liquore/sdk/solana'

const readPool = createPoolReader({
  endpoint: 'http://127.0.0.1:8899',
  genesisHash: process.env.LOCAL_GENESIS!,
  reviewedProgram: await readFile('target/deploy/uore_epoch.so'),
  capacityBps: 250, // 500 for a capacity-five build
})

const pool = await readPool()
const quote = quoteRedemption(pool, 5n * ORE)
const instruction = await redeemInstruction(
  process.env.TEST_HOLDER!, quote, BigInt(pool.slot) + 20n,
)
```

The example assumes a populated pool and a holder with both associated token accounts. The 20-slot expiry is illustrative. In browsers supply the reviewed SBF image as a `Uint8Array`. Obtain the expected genesis hash and program bytes independently. The capacity setting is a build feature that the caller must match. The on-chain program enforces the actual limit.

The reader compares the full program image on first use. Each read checks the ledger, wrapper deployment header, pinned ORE deployment slot, account identities and layouts, mint controls, clock and settlement baseline. Reads use one confirmed bank for pricing. Supply a minimum slot after confirmation with `readPool(confirmationSlot)`. A stale or inconsistent response fails. A trusted RPC is still required.

- `refined` includes pending native accrual. `pending` shows that component separately.
- `bonusWeight(pool, award)` returns 100% of the productive exposure shared with existing holders, in raw ORE units. It creates no shares. For 180 days after finalization, all active weights together can receive up to `REWARD_CAP_BPS` (1,500 bps, or 15%) of new refining income. Funded shares remain collectible after expiry.
- `mintedSupply` is the observed SPL supply. `syncShares` is the projected mandatory reward issuance. `supply` is their sum for the redemption quote. A projection creates no collectible entitlement.
- A credited round awaiting settlement or an overdue reward expiration prevents a fresh quote. Settle or finalize first, then read again.

## Prepare instructions

The [Solana adapter](src/solana.ts) returns Solana Kit instructions with canonical accounts. Each operation needs independent review.

| Operation | Helper |
| --- | --- |
| Derive the fixed vault and wallet-specific accounts | `poolAddresses()`, `dayAddresses(owner, id)` |
| Open a missing mining day and pay its shared rent | `initializeDayInstruction(payer, id)` |
| Commit to previously opened days | `miningInstructions(owner, booking.intent)` |
| Collect principal, rewards or both to the owner's associated account | `collectInstruction(owner, id, 'all')` |
| Return unused SOL to the receipt owner | `refundInstruction(owner, id)` |
| Synchronize eligible refining income | `syncRewardsInstruction()` |
| Redeem with explicit limits and expiry | `redeemInstruction(holder, quote, expirySlot)` |

A [mining day](../docs/technical.md#mining-days) is called an `epoch` internally. `planMining(pool, perDay, count)` selects consecutive future IDs. `miningIntent(snapshot, perDay, count)` also checks reserve, capacity, receipt rent and available SOL. Its default is seven days. The budget reserves the wallet minimum and one redemption fee. Price any shared account creation, transaction fees and missing token accounts separately. `planDeployment` estimates gross pooled deployment including recycled SOL, subject to the original target.

One commitment instruction is returned per day. Check current eligibility, balances, receipts and destinations. Size and simulate each transaction, show its full cost and limits, and obtain approval from the correct wallet. Confirm and reread the original IDs between batches. Never silently shift a booking or widen a quote. See the [Rust planner](../ops/src/wallet.rs) and [wallet guide](../docs/technical.md#wallet-transactions).

## Wallet integrations

`createClient(transport)` is an optional higher-level interface. The [transport](src/client.ts) supplies wallet-specific snapshots and submits reviewed actions against the same revision. The pool reader alone does not supply receipts, wallet history, fee estimates or a signer. `decodeSnapshot` accepts JSON amounts as unsigned decimal strings. Refresh after any rejection or interrupted submission.

`walletOverview` includes uncollected principal and funded rewards. `estimateApy` annualizes the change in net ORE per share between two observations. `walletYield` compounds 30 consecutive daily returns over 365 days and reports holding and bonus-inclusive rates separately. Adjust daily closing balances for flows and count bonuses once at funding. Missing history returns no estimate.

## Check against Rust

Run `npm run test:rust` from the repository root with the [Rust toolchain](../docs/development.md#host-checks). It builds [offline cases](../ops/examples/sdk_vectors.rs) from the program, accounting crate and wallet planner, then compares the TypeScript results and instruction bytes. Run `CAPACITY_FIVE=1 npm run test:rust` to check the other capacity build. Both run without a wallet, network ledger or saved account captures.
