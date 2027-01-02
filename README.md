# liquORE

**Mine ORE together and hold the result as a transferable SPL token.** Each liquORE represents a share of the net redeemable ORE in one pooled miner on Solana.

> [!WARNING]
> **Local prototype for community review.** There is no public deployment or official mint. The program has not had an independent security audit. Do not send funds to addresses in this repository.

[Technical guide](docs/technical.md) · [Build and test](docs/development.md) · [Anchor program](programs/uore_epoch/src/lib.rs) · [TypeScript SDK](sdk) · [Wallet and keeper](ops/src)

## Whose ORE gets claimed?

Alice mines through the pool and transfers her shares to Bob. Bob can redeem against the **pooled miner**, claiming a proportion of both its unrefined and refined ORE. Alice keeps her receipt for mining rewards and unused SOL.

The token does not rebase. If net backing per share rises from 1 to 1.1 ORE, a wallet holding 100 liquORE still holds 100 shares, now backed by 110 ORE. Actual payouts depend on native fees and rounding. Market prices can differ.

## How it works

1. **Mine.** Commit at least 0.01 SOL per future [mining day](docs/technical.md#mining-days). Each spans 1,100 ORE rounds, usually about 24 hours. The pool deploys equally across 25 tiles and reuses returned SOL within that mining day. Mining spends SOL. Commitments cannot be cancelled.
2. **Collect.** Collect and transfer your proportional shares after each settled round. Claim unused SOL once the mining day is finalized.
3. **Earn rewards.** [Reward weight](docs/technical.md#mining-rewards) equals 100% of the productive exposure miners share with existing holders. Each mining day qualifies for 180 days after finalization. Rewards across all days share a cap of 15% of new refining income. Funded shares are immediately collectible and never expire.
4. **Redeem.** Any holder can burn shares for ORE. The smallest native claim is 0.01% of the entire miner position. Smaller balances remain transferable.

## Questions for the ORE community

- Should new mining pause at [2.5% or 5%](docs/technical.md#prospective-ownership-limit) of global unrefined ORE?
- How would transfers affect native claims and refining income for other miners?
- What safeguards should apply to a [proposed 5-of-7 upgrade authority](docs/technical.md#upgrades-and-trust) that can replace the program?

## Try it locally

With Node.js 20.18+ and npm, try the [TypeScript SDK preview](sdk/README.md). It includes an offline quote, a read-only Solana pool client and unsigned wallet instructions.

```sh
npm ci
npm test
```

With stable Rust on Linux, reproduce the [example quote](docs/technical.md#redemption) of 5.625 ORE for 5 shares and run the host tests. Neither command needs a wallet or RPC connection.

```sh
cargo run --locked -p liquore-accounting --example quote
cargo test --locked
```

The [development guide](docs/development.md) covers local integration tests. The program retains the name `uore_epoch` for compatibility.

## License

liquORE is licensed under the [Apache License, Version 2.0](LICENSE).
