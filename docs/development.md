# Building and reviewing liquORE

[Overview](../README.md) · [Technical guide](technical.md) · [Instruction reference](technical.md#instruction-reference)

Use an isolated development environment. The commands below build code, read public account data only when requested, and exercise transactions locally. No deployment, funded wallet, RPC credential or real signing key is required for the examples or tests.

## Workspace

| Path | What to read or run |
| --- | --- |
| [`programs/uore_epoch`](../programs/uore_epoch) | Anchor entry points, account constraints, native calls, mining day state and reward math |
| [`crates/accounting`](../crates/accounting) | Shared net backing, issuance and redemption calculations |
| [`ops`](../ops) | RPC checks, canonical instructions, transaction planning, keeper and local CLI |
| [`sdk`](../sdk) | TypeScript quotes, wallet summaries, Solana pool reader, unsigned instructions and Rust comparisons |
| [`verification`](../verification/README.md) | Optional Kani and Z3 checks of solvency, conservation and recovery |
| [`tests/native`](../tests/native) | Opt-in LiteSVM integration tests and a development-only adapter for the two Solana SDK generations |
| [`scripts/check-native.sh`](../scripts/check-native.sh) | One read-only snapshot request, deployment verification and optional local execution |

The main workspace uses Rust 2021. The commands were checked on Linux with Rust 1.98.1, a native toolchain, pkg-config and OpenSSL development libraries. The keeper’s journal uses Unix file permissions. The optional SBF and IDL steps were checked with Solana CLI / cargo-build-sbf 2.3.13, platform tools v1.57 and Anchor CLI 0.32.1. The lockfile pins the Rust dependencies. The first build can download toolchains and crates.

## Host checks

Run from the repository root. The default members cover the accounting crate, program and operator tools. Only the explicit native check needs a snapshot.

```sh
cargo test --locked
cargo run --locked -p liquore-ops -- version
cargo run --locked -p liquore-ops -- --help
```

`version` reports the program ID, rounds per mining day, ownership limit, reward cap in basis points, eligibility in seconds, initialization mode, ORE deployment slot and expected executable digest. A normal development build returns `null` for the digest. Such a client can run these commands but refuses RPC work.

## Verify a redemption quote

```sh
cargo run --locked -p liquore-accounting --example quote
```

The [example](../crates/accounting/examples/quote.rs) reproduces the [50 bps claim](technical.md#redemption) using illustrative balances. It prints a burn of 5 liquORE, a native fee of 0.5 ORE and delivery of 5.625 ORE.

To supply the same values as raw integers, run

```sh
cargo run --locked -p liquore-accounting --example quote -- \
  42 100000000000000 22500000000000 0 \
  10000000000000000 50000000000000 0 \
  100000000000000 500000000000 50
```

The fields are slot, miner unrefined, miner refined, miner factor bits, global unrefined, global refined, treasury factor bits, supply, holder balance and claim bps. Use raw base units and signed fixed-point factor bits from one consistent state. The example assumes any required funding has already been reflected in supply. It cannot tell whether a live wallet can exit. The wallet planner also checks pending settlement, the reward queue, the reserve, token accounts and transaction simulation.

## TypeScript SDK

The [SDK guide](../sdk/README.md) includes a matching offline quote and validator example. Use Node.js 20.18+ and npm from the repository root. The first two commands only require Node and npm. The remaining checks also use the Rust workspace.

```sh
npm ci
npm test
npm run test:rust
CAPACITY_FIVE=1 npm run test:rust
```

The parity tests use Rust to serialize account layouts and construct expected instruction bytes. They compare deployment budgets, pricing, reserve limits, bonus weight, pending native income, mandatory synchronization and account permissions. No validator or RPC endpoint is required for these checks.

Use the program, operator tools and SDK from the same revision. Start a fresh test ledger when changing the mining schedule or reward rules. Recorded weights and funded shares reflect the rules that produced them.

## Program and interface

Build the local program and produce the matching Anchor IDL. These commands use the default `target` directory.

```sh
cargo build-sbf --manifest-path programs/uore_epoch/Cargo.toml \
  --arch v3 --tools-version v1.57 -- --locked
mkdir -p target/idl
anchor idl build -p uore_epoch -o target/idl/uore_epoch.json -- --locked
```

The generated files are `target/deploy/uore_epoch.so` and `target/idl/uore_epoch.json`. Keep any generated keypairs local. The default program can initialize only before slot 100 on a fresh test bank.

| Feature | Effect |
| --- | --- |
| Default | 250 bps prospective ownership limit and local initialization |
| `capacity-five` | 500 bps ownership candidate |
| `authenticated-init` | Require `LIQUORE_BOOTSTRAP` and `LIQUORE_COUNCIL` public keys at compile time and check authenticated custody on initialization |
| `no-entrypoint` | Link program types and builders into host tools without a second entry point |

Build the program and client with identical ownership and initialization features. No production identities are included. The alternative limit can be checked with `cargo test --locked --features capacity-five`.

## Verify native compatibility

The following command issues a finalized `getMultipleAccounts` read through the public Solana endpoint, or `RPC_URL` if supplied. It saves a successful, verified response under `target/fork/native.json`. It does not submit any transactions to that endpoint.

```sh
./scripts/check-native.sh --refresh
```

Run the local lifecycle tests against the saved snapshot with

```sh
./scripts/check-native.sh --lifecycle
```

The flags can be combined. Without `--refresh`, supply `FORK_JSON` to select another saved response in the same 14-account order. Cargo may need to fetch dependencies on first use. After caching them, use `CARGO_NET_OFFLINE=true` for offline Cargo operations.

The [snapshot check](../programs/uore_epoch/tests/compatibility.rs) fails on unexpected deployment slots, program hashes, authorities, mint controls or configuration. If a pin differs, inspect the native change before any update. An untrusted RPC or edited JSON file cannot establish its own provenance.

The [local lifecycle tests](../tests/native/tests/lifecycle.rs) load the captured executables with disposable accounts. One round runs ORE reset using controlled board, clock and Entropy inputs. A separate test spends from the 0.01 SOL minimum across all 1,100 rounds of a mining day, verifies that early refunds fail and reconciles the final refund. It uses controlled awards and executes the deployment, checkpoint and settlement instructions each round.

Other cases cover bootstrap dust and positive residual backing, wallet resumption, collection, keeper takeover, external checkpointing and redemption by a transferee. The test adapter confirms serialized transaction bytes survive conversion between SDK versions. These tests cannot establish future rewards, production uptime or independent security assurance.

The [accounting verification guide](../verification/README.md) describes the recovery, escrow and redemption cases and their assumptions. To include Kani and Z3 with the same local lifecycle tests, use `./verification/check.sh --lifecycle` after installing the verification tools and saving the snapshot.

### Reproduce the ORE executable

The December 30, 2026 ORE build at slot 487,613,402 matched all 289,640 bytes of the deployed payload. To repeat the comparison, start in the liquORE repository after saving a finalized snapshot. The upstream checkout uses Rust 1.88.0.

```sh
ore_src="$(mktemp -d)"
git clone https://github.com/regolith-labs/ore.git "$ore_src"
(
  cd "$ore_src" &&
  git checkout --detach 6fd96c3978b74dd53b8123f1491f559067c23a9f &&
  cargo build-sbf --manifest-path program/Cargo.toml \
    --arch v3 --tools-version v1.57 -- --locked
)
ORE_ELF="$ore_src/target/deploy/ore.so" ./scripts/check-native.sh
```

With `ORE_ELF` set to an absolute path, the check also compares every byte after the 45-byte loader header, including trailing zeros. The standard digest check still runs. The Rust workspace retains `ore-api` 3.9.2 because the [upstream changes](https://github.com/regolith-labs/ore/compare/eb203d5bfe950058039bc1e5e7850b05074acd8a...6fd96c3978b74dd53b8123f1491f559067c23a9f) leave the account layouts and instructions liquORE uses unchanged.

## Local client

The [CLI](../ops/src/main.rs) connects only to loopback. It rejects known public ledger IDs, redirects and an unreviewed program image. These commands assume a separately prepared local ledger with the required programs and accounts. The in-memory tests above do not start a persistent RPC server.

After independently checking the local SBF image, bind the client to its exact bytes. Rebuild after a digest or feature change.

```sh
LIQUORE_REVIEWED_ELF_SHA256="$(sha256sum target/deploy/uore_epoch.so | cut -d' ' -f1)" \
  cargo build --locked -p liquore-ops
target/debug/liquore-ops version
```

Keep JSON inputs and keeper state in an ignored `.local/` directory. Network settings contain `ports` (loopback RPC ports), `genesis` (full local genesis hash), `reviewed_file` (path to the checked SBF image), `sha256` (matching lowercase digest) and `members` (seven distinct, nonzero public keys). The authenticated build verifies the expected council roster. The local transport also requires the seven public keys when the council feature is off.

### Wallet

The [request planner](../ops/src/wallet.rs) takes `owner`, `payer`, `action`, `ids` and `min_slot`. A memo is optional. Replace the public-key placeholders with local identities. The example requests seven commitments of 0.01 SOL each.

```json
{
  "owner": "<participant public key>",
  "payer": "<fee payer public key>",
  "action": "enroll",
  "ids": [1, 2, 3, 4, 5, 6, 7],
  "lamports": 10000000,
  "min_slot": 0
}
```

```sh
target/debug/liquore-ops wallet .local/network.json .local/request.json
```

Use `book` for existing mining day records and `enroll` to allow opening missing records. Both need `lamports` per mining day and consecutive IDs. `principal`, `rewards` and `collect` require a `destination` token account. `open`, `refund`, `close-receipts` and `close-epochs` take neither field.

Inspect the next batch, account funding, fee, destination and deferred items. The owner may owe account rent even if another wallet pays the transaction fee. Verify the unsigned message before signing externally. After confirmation, reread using the original IDs and a `min_slot` at least as recent as the confirmation. `quote-redemption` and `preview-recovery` have separate interfaces listed by `--help`. The latter requires explicit acknowledgment because opening recovery can affect other participants.

### Keeper

The [keeper](../ops/src/runner.rs) takes an operator JSON file containing `network`, `operator` (public key), `keyfile` (explicit disposable keypair), `journal` (a separate directory per keeper), `ticks`, `interval_ms` and `policy`. Use one to four ports, 1 to 100,000 ticks and an interval from 100 to 60,000 milliseconds. No default wallet is loaded. The operator must be separate from council members and, on an authenticated build, from the bootstrap payer.

| Policy field | Unit and effect |
| --- | --- |
| `daily_fees`, `protected_fees`, `max_fee` | Lamports. The daily allowance must exceed the protected amount, which must cover at least one maximum fee. |
| `minimum_balance` | Lamports the payer must retain beyond applicable fee reservations |
| `max_cu`, `micro_price` | Maximum compute units and micro-lamports per compute unit |
| `max_attempts`, `standby_seconds` | 1–8 attempts for an obligation and 0–120 seconds of grace |
| `deploy_before_slot` | Exclusive local cutoff for new spending. Zero or omission keeps this operator on maintenance only. |

```sh
target/debug/liquore-ops keeper .local/operator.json
```

This command inspects work and simulates. Only `--execute-local` enables submission. With its deployment cutoff set to zero, a keeper can still checkpoint, settle, expire rewards and finalize mining days. Retain the journal across restarts. A pending attempt must be reconciled before resubmission. See [keeper behavior](technical.md#keepers) for failover and fee limits.

### Initialization

The default build is for local test banks. The CLI exposes its unsigned initialization planner only with `authenticated-init`. See [initialization and reserve funding](technical.md#initialization) and [upgrade authority](technical.md#upgrades-and-trust) for the account prerequisites. On a matching local ledger, use `target/debug/liquore-ops initialize .local/network.json` to inspect the rent, external reserve top-up and unsigned instructions. No command here deploys a program or appoints an upgrade authority.

## Before submitting code

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The explicitly ignored tests require the snapshot and, for the lifecycle cases, a built SBF program. Run the native checks when changing pricing, account constraints, native integration or transaction preparation. Keep local ledger data, keys and build output out of commits.
