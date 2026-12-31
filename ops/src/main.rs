//! Loopback-only client. The ordinary mode previews a transaction. The only
//! signer loaded by this CLI is a deliberately supplied disposable keeper.
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use liquore_ops::{
    envelope::*,
    rpc::LocalRpc,
    runner::{Outcome, Policy, Runner},
    wallet::{Intent, Request},
};
use serde::Deserialize;
use serde_json::{json, Value};
use solana_sdk::{
    pubkey::Pubkey,
    signature::{read_keypair_file, Signer},
};
use std::{env, fs, path::PathBuf, thread::sleep, time::Duration};
use uore_epoch::ID;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    ports: Vec<u16>,
    genesis: String,
    reviewed_file: PathBuf,
    sha256: String,
    members: [String; 7],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    network: Network,
    operator: String,
    keyfile: PathBuf,
    journal: PathBuf,
    policy: Policy,
    ticks: u32,
    interval_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wallet {
    owner: String,
    payer: String,
    action: String,
    ids: Vec<u64>,
    lamports: Option<u64>,
    destination: Option<String>,
    memo: Option<String>,
    min_slot: u64,
}

impl Network {
    fn open(&self, idx: usize) -> Result<LocalRpc> {
        let port = *self.ports.get(idx).context("no endpoint")?;
        // Host decisions and the loaded SBF must be built for the same gate,
        // native pins and release identities. Never guess from the RPC.
        ensure!(
            Some(self.sha256.as_str()) == option_env!("LIQUORE_REVIEWED_ELF_SHA256"),
            "client binary hash mismatch or unbound build, use a matching release"
        );
        LocalRpc::connect(
            port,
            &self.genesis,
            &fs::read(&self.reviewed_file)?,
            &self.sha256,
            self.members
                .iter()
                .map(|m| m.parse::<Pubkey>())
                .collect::<Result<Vec<_>, _>>()?
                .try_into()
                .map_err(|_| anyhow!("expected seven council identities"))?,
        )
    }

    fn first(&self) -> Result<LocalRpc> {
        ensure!(!self.ports.is_empty(), "no endpoints");
        let mut last = None;
        for i in 0..self.ports.len() {
            match self.open(i) {
                Ok(r) => return Ok(r),
                Err(e) => last = Some(e),
            }
        }
        Err(last.context("no endpoint")?)
    }
}

fn display(env: &Envelope) -> Result<Value> {
    Ok(json!({
        "program": ID.to_string(),
        "bytes": env.bytes,
        "fee_lamports": env.fee,
        "simulated_cu": env.units,
        "limit": env.limit,
        "preflight_slot": env.block.slot,
        "valid_through_height": env.block.last_valid_height,
        "unsigned_base64": B64.encode(bincode::serialize(&env.tx)?)
    }))
}

fn wallet(mut r: LocalRpc, req: Wallet) -> Result<Value> {
    let collection = matches!(req.action.as_str(), "collect" | "principal" | "rewards");
    ensure!(
        req.destination.is_some() == collection
            && req.lamports.is_some() == matches!(req.action.as_str(), "book" | "enroll"),
        "inconsistent wallet fields"
    );
    let action = match req.action.as_str() {
        "open" => Intent::OpenEpochs,
        "book" => Intent::Book {
            lamports: req.lamports.context("amount")?,
        },
        "enroll" => Intent::Enroll {
            lamports: req.lamports.context("amount")?,
        },
        "refund" => Intent::Refund,
        "close-receipts" => Intent::CloseReceipts,
        "close-epochs" => Intent::CloseEpochs,
        "collect" | "principal" | "rewards" => Intent::Collect {
            destination: req
                .destination
                .as_ref()
                .context("token account")?
                .parse::<Pubkey>()?,
            principal: req.action != "rewards",
            rewards: req.action != "principal",
        },
        _ => bail!("unknown action"),
    };
    let request = Request {
        owner: req.owner.parse()?,
        payer: req.payer.parse()?,
        ids: &req.ids,
        action,
        memo: req.memo.as_deref(),
        limits: Limits::default(),
    };
    let n = request.next(&mut r, req.min_slot)?;
    let items = n
        .batch
        .iter()
        .map(|i| {
            json!({
                "id": i.id,
                "commitment": i.commitment.to_string(),
                "opens_epoch": i.opens_epoch,
                "account_funding": i.account_funding.to_string(),
                "principal": i.principal.to_string(),
                "rewards": i.rewards.to_string(),
                "refund": i.refund.to_string(),
                "closure_return_lamports": i.closure_return.to_string(),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "owner": req.owner,
        "fee_payer": req.payer,
        "action": req.action,
        "destination": req.destination,
        "slot": n.slot,
        "batch": items,
        "total_commitment": n.total_commitment()?.to_string(),
        "account_funding_upper_lamports": n.total_account_funding()?.to_string(),
        "pending_funding": n.pending_funding.as_ref().map(|f|json!({
            "epochs": f.epochs,
            "openings": f.openings,
            "commitment_lamports": f.commitment.to_string(),
            "receipt_funding_upper_lamports": f.receipts.to_string(),
            "shared_funding_upper_lamports": f.shared.to_string(),
            "owner_debit_before_fees_upper_lamports": f.debit_before_fees.to_string(),
        })),
        "deferred_closures": n.deferred_closures,
        "deferred_refunds": n.deferred_refunds.iter().map(|(id,gap)|json!({
            "id": id, "budget": liquore_ops::calls::budget(*id).to_string(),
            "external_reserve_gap_lamports": gap.to_string()
        })).collect::<Vec<_>>(),
        "closure_residuals": n.closure_residuals.iter().map(|(id,residual)|json!({
            "id": id, "remaining_in_budget_lamports": residual.to_string()
        })).collect::<Vec<_>>(),
        "already_booked": n.already_booked,
        "existing_epochs": n.existing_epochs,
        "nothing_due": n.nothing_due,
        "needs_expiry": n.needs_expiry,
        "recovery_available": n.recovery_available,
        "remaining": n.remaining,
        "message": n.envelope.as_ref().map(display).transpose()?,
    }))
}

fn recovery(mut rpc: LocalRpc, payer: &str, id: u64, min_slot: u64) -> Result<Value> {
    let r = liquore_ops::wallet::preview_recovery(&mut rpc, payer.parse()?, id, min_slot)?;
    Ok(json!({
        "warning": "Opening recovery can permanently disable all commitments funded through execution. Reread and refund separately.",
        "target_epoch": id, "slot": r.slot, "fee_payer": payer,
        "disabled_through_before": r.disabled_through_before,
        "disabled_through_if_now": r.disabled_through_if_now,
        "pending_native_round": r.pending_round,
        "message": display(&r.envelope)?,
    }))
}

#[cfg(feature = "authenticated-init")]
fn initialize(mut rpc: LocalRpc) -> Result<Value> {
    use liquore_ops::{calls, setup};
    use uore_epoch::{upgrade_vault, BOOTSTRAP, COUNCIL};
    let bank = rpc.release_accounts(&setup::keys())?;
    let setup = setup::plan(&bank)?;
    let block = rpc.block(bank.slot)?;
    let prepared = prepare(&mut rpc, block, BOOTSTRAP, &setup.calls, Limits::default())?;
    match prepared {
        Fit::Ready(env) => Ok(
            json!({"bootstrap": BOOTSTRAP.to_string(), "council": COUNCIL.to_string(),
            "upgrade_vault": upgrade_vault(COUNCIL).to_string(), "members": setup.members.map(|k|k.to_string()),
            "operating_account": calls::vault().authority.to_string(), "reserve_required_lamports": setup.reserve,
            "reserve_top_up_lamports": setup.top_up,
            "account_funding_upper_lamports": setup.account_funding_upper,
            "setup_debit_upper_lamports": setup.top_up.checked_add(setup.account_funding_upper)
                .and_then(|n|n.checked_add(env.fee)).context("setup total overflow")?,
            "native_ore_ata": setup.ata.to_string(), "message": display(&env)?}),
        ),
        Fit::Rejected(why) => bail!("setup rejected {why}"),
        Fit::Oversize => bail!("setup exceeds limits"),
    }
}

fn keeper(c: Config, execute: bool) -> Result<()> {
    ensure!(
        (1..=100_000).contains(&c.ticks)
            && (100..=60_000).contains(&c.interval_ms)
            && (1..=4).contains(&c.network.ports.len()),
        "invalid service bounds"
    );
    let op =
        read_keypair_file(&c.keyfile).map_err(|_| anyhow!("explicit local keeper key required"))?;
    ensure!(
        op.pubkey().to_string() == c.operator,
        "operator identity changed"
    );
    #[cfg(feature = "authenticated-init")]
    ensure!(
        op.pubkey() != uore_epoch::BOOTSTRAP,
        "use a separate keeper"
    );
    ensure!(
        !c.network.members.contains(&c.operator),
        "use a keeper separate from the council"
    );
    let mut runner = Runner::open(&c.journal, &c.network.genesis, &op, c.policy)?;
    let mut idx = 0;
    let mut connected = None;
    let mut healthy = false;
    for tick in 0..c.ticks {
        if tick != 0 {
            sleep(Duration::from_millis(c.interval_ms))
        }
        healthy = false;
        for _ in 0..c.network.ports.len() {
            let result = (|| -> Result<Outcome> {
                if connected.is_none() {
                    connected = Some(c.network.open(idx)?)
                }
                runner.tick(connected.as_mut().context("connection")?, &op, execute)
            })();
            match result {
                Ok(out) => {
                    let o = runner.observation.as_ref();
                    let deadline = o.and_then(|a| a.deadline);
                    let basis = o.filter(|a| a.deadline.is_some()).map(|a| {
                        if a.live_deadline {
                            "live"
                        } else {
                            "last_recorded"
                        }
                    });
                    let budget_gap = o.and_then(|a| a.budget_gap).map(|(id, n)| {
                        json!({
                            "id": id,
                            "budget": liquore_ops::calls::budget(id).to_string(),
                            "external_reserve_gap_lamports": n.to_string(),
                        })
                    });
                    let report = json!({
                        "tick": tick,
                        "rpc_index": idx,
                        "outcome": format!("{out:?}"),
                        "floor": runner.journal.floor,
                        "quote_lamports": runner.last_fee,
                        "daily_reserved": runner.journal.reserved,
                        "council_matches": o.and_then(|a| a.council_matches),
                        "pending_native_round": o.and_then(|a| a.pending_round),
                        "native_deadline_slot": deadline,
                        "deadline_basis": basis,
                        "next_reward_expiry": o.and_then(|a| a.next_expiry),
                        "budget_reserve_gap": budget_gap,
                        "operating_reserve_gap_lamports": o.and_then(|a| a.operating_gap).map(|n| n.to_string()),
                        "small_pool": o.and_then(|a| a.epoch_lamports).map(|n| n < 250_000_000),
                    });
                    println!("{report}");
                    healthy = !matches!(out, Outcome::Failed(_) | Outcome::Blocked(_));
                    break;
                }
                Err(e) => {
                    eprintln!(
                        "{}",
                        json!({"tick": tick, "rpc_index": idx, "error": format!("{e:#}")})
                    );
                    connected = None;
                    idx = (idx + 1) % c.network.ports.len()
                }
            }
        }
    }
    ensure!(healthy, "final keeper cycle did not report healthy service");
    ensure!(
        runner.journal.pending().is_none(),
        "attempt preserved, resume to reconcile"
    );
    Ok(())
}

fn read<T: serde::de::DeserializeOwned>(f: &str) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(f)?)?)
}

const HELP: &str = "liquORE local client

  liquore-ops version
  liquore-ops wallet NETWORK REQUEST
  liquore-ops quote-redemption NETWORK HOLDER BPS EXPIRY_SLOT MIN_SLOT
  liquore-ops preview-recovery NETWORK PAYER EPOCH MIN_SLOT --acknowledge-global-effect
  liquore-ops initialize NETWORK                     (authenticated-init build)
  liquore-ops keeper OPERATOR [--execute-local]

NETWORK, REQUEST and OPERATOR are JSON file paths. Wallet actions return unsigned
transactions. Only the keeper with --execute-local can submit to a local ledger.
See docs/development.md for setup and required fields.";

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["-h" | "--help" | "help"] => {
            println!("{HELP}");
            return Ok(());
        }
        ["version"] => json!({
            "program": ID.to_string(),
            "ore_deployment_slot": uore_epoch::ORE_SLOT,
            "capacity_bps": uore_epoch::CAPACITY_BPS,
            "reward_cap_bps": uore_epoch::REWARD_CAP_BPS,
            "reward_seconds": uore_epoch::TERM,
            "rounds_per_mining_day": uore_epoch::LENGTH,
            "authenticated": cfg!(feature = "authenticated-init"),
            "expected_sha256": option_env!("LIQUORE_REVIEWED_ELF_SHA256"),
        }),
        ["keeper", config] => return keeper(read(config)?, false),
        ["keeper", config, "--execute-local"] => return keeper(read(config)?, true),
        ["preview-recovery", net, payer, id, floor, "--acknowledge-global-effect"] => recovery(
            read::<Network>(net)?.first()?,
            payer,
            id.parse()?,
            floor.parse()?,
        )?,
        ["quote-redemption", net, holder, bps, expiry, floor] => {
            let (bps, expiry) = (bps.parse::<u16>()?, expiry.parse::<u64>()?);
            let preview = liquore_ops::wallet::preview_redemption(
                &mut read::<Network>(net)?.first()?,
                holder.parse()?,
                bps,
                expiry,
                floor.parse()?,
            )?;
            let q = preview.quote;
            json!({
                "holder": holder,
                "source": preview.source.to_string(),
                "destination": preview.destination.to_string(),
                "bps": bps,
                "quote_slot": preview.slot,
                "expiry_slot": expiry,
                "max_burn_raw": q.shares_in.to_string(),
                "min_output_raw": q.ore_out.to_string(),
                "native_fee_raw": q.fee.to_string(),
                "funded_on_sync_raw": preview.funded.to_string(),
                "message": display(&preview.envelope)?,
            })
        }
        ["wallet", net, req] => wallet(read::<Network>(net)?.first()?, read(req)?)?,
        #[cfg(feature = "authenticated-init")]
        ["initialize", net] => initialize(read::<Network>(net)?.first()?)?,
        _ => bail!("{HELP}"),
    };
    println!("{result}");
    Ok(())
}
