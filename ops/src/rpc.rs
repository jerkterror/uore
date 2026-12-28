//! Standard Solana JSON-RPC. This client only connects to loopback.
//! Every read requires a complete response, confirmed context and monotone floor.
use crate::{
    bank::{Bank, Read},
    envelope::{Block, Preflight, Simulation},
    runner::{Status, Submit},
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use reqwest::{blocking::Client, redirect};
use serde_json::{json, Value};
use solana_sdk::{
    account::Account,
    hash::{hash, Hash},
    message::Message,
    pubkey::Pubkey,
    signature::Signature,
    sysvar,
    transaction::Transaction,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uore_epoch::{program_data, ID, LOADER};

pub struct LocalRpc {
    client: Client,
    endpoint: String,
    seq: u64,
    floor: u64,
    wrapper_header: Vec<u8>,
    #[cfg(feature = "authenticated-init")]
    members: [Pubkey; 7],
}

fn integer(v: &Value) -> Result<u64> {
    v.as_u64().context("expected unsigned integer")
}

fn string(v: &Value) -> Result<&str> {
    v.as_str().context("expected string")
}

fn parse(v: &Value) -> Result<Option<Account>> {
    if v.is_null() {
        return Ok(None);
    }
    ensure!(v["data"][1] == "base64", "account encoding");
    Ok(Some(Account {
        data: B64.decode(string(&v["data"][0])?)?,
        owner: string(&v["owner"])?.parse()?,
        lamports: integer(&v["lamports"])?,
        executable: v["executable"].as_bool().context("executable")?,
        rent_epoch: integer(&v["rentEpoch"])?,
    }))
}

fn wire<T: serde::Serialize>(t: &T) -> Result<String> {
    Ok(B64.encode(bincode::serialize(t)?))
}

fn clock_now() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    )?)
}

/// Avoid mistakes with a loopback RPC forwarder. The config must contain a
/// complete genesis hash, never the abbreviated network identifier.
fn check_ledger(port: u16, genesis: &str) -> Result<()> {
    const PUBLIC: [&str; 3] = [
        "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d",
        "EtWTRABZaYq6iMfeYKouRu166VU2xqa1wcaWoxPkrZBG",
        "4uhcVJyU9pJkvQyS88uRDiswHXSCkY3zQawwpjk2NsNY",
    ];
    let id = genesis
        .parse::<Hash>()
        .context("unexpected ledger identifier")?;
    ensure!(
        port > 0 && id != Hash::default() && !PUBLIC.contains(&genesis),
        "local test ledger required"
    );
    Ok(())
}

impl LocalRpc {
    /// An operator chooses the reviewed bytes and known ledger. No autodiscovery
    /// or redirects, including when a local HTTP proxy is configured.
    pub fn connect(
        port: u16,
        genesis: &str,
        reviewed: &[u8],
        expected_hash: &str,
        members: [Pubkey; 7],
    ) -> Result<Self> {
        ensure!(
            members
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == 7
                && !members.contains(&Pubkey::default()),
            "need seven distinct reviewed council members"
        );
        check_ledger(port, genesis)?;
        let digest = hash(reviewed)
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        ensure!(
            reviewed.starts_with(b"\x7fELF") && digest == expected_hash,
            "reviewed file hash mismatch"
        );
        let mut rpc = Self {
            client: Client::builder()
                .no_proxy()
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(4))
                .build()?,
            endpoint: format!("http://127.0.0.1:{port}"),
            seq: 0,
            floor: 0,
            wrapper_header: Vec::new(),
            #[cfg(feature = "authenticated-init")]
            members,
        };
        ensure!(
            rpc.request("getGenesisHash", json!([]))? == genesis,
            "unexpected ledger"
        );
        let b = rpc.fetch(&[ID, program_data(ID)], 0, false)?;
        let program = b.get(ID)?;
        let data = b.get(program_data(ID))?;
        ensure!(
            program.owner == LOADER
                && program.executable
                && program.data.len() == 36
                && program.data[..4] == 2u32.to_le_bytes()
                && &program.data[4..] == program_data(ID).as_ref()
                && data.owner == LOADER
                && !data.executable
                && data.data.len() >= 45 + reviewed.len()
                && data.data[..4] == 3u32.to_le_bytes()
                && data.data[45..].starts_with(reviewed)
                && data.data[45 + reviewed.len()..].iter().all(|&x| x == 0),
            "unreviewed wrapper executable"
        );
        rpc.wrapper_header = data.data[..45].to_vec();
        Ok(rpc)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.seq = self.seq.checked_add(1).context("RPC id")?;
        let reply = self
            .client
            .post(&self.endpoint)
            .json(&json!({"jsonrpc":"2.0","id":self.seq,"method":method,"params":params}))
            .send()?
            .error_for_status()?;
        let mut value: Value = reply.json()?;
        ensure!(
            value["jsonrpc"] == "2.0"
                && value["id"] == self.seq
                && value.get("error").is_none()
                && value.get("result").is_some(),
            "invalid response from {method}: {}",
            value["error"]
        );
        Ok(value["result"].take())
    }

    fn contextual(&mut self, method: &str, params: Value, min: u64) -> Result<(u64, Value)> {
        let mut result = self.request(method, params)?;
        let slot = integer(&result["context"]["slot"])?;
        ensure!(
            slot >= self.floor.max(min) && result.get("value").is_some(),
            "stale or incomplete {method}"
        );
        self.floor = slot;
        Ok((slot, result["value"].take()))
    }

    fn fetch(&mut self, keys: &[Pubkey], min: u64, header: bool) -> Result<Bank> {
        ensure!(
            !keys.is_empty() && keys.len() <= 100,
            "account request size"
        );
        let mut cfg = json!({"commitment":"confirmed","encoding":"base64","minContextSlot":min.max(self.floor)});
        if header {
            cfg["dataSlice"] = json!({"offset":0,"length":4096})
        }
        let (slot, values) = self.contextual(
            "getMultipleAccounts",
            json!([
                keys.iter().map(ToString::to_string).collect::<Vec<_>>(),
                cfg
            ]),
            min,
        )?;
        let accounts = values
            .as_array()
            .context("account list")?
            .iter()
            .map(parse)
            .collect::<Result<Vec<_>>>()?;
        let b = Bank::new(slot, keys, accounts)?;
        if keys.contains(&sysvar::clock::id()) {
            ensure!(
                clock_now()?.abs_diff(b.clock()?.unix_timestamp) <= 60,
                "RPC clock too old or local clock skew"
            );
        }
        if !self.wrapper_header.is_empty() && keys.contains(&program_data(ID)) {
            let d = b.get(program_data(ID))?;
            ensure!(
                d.owner == LOADER && !d.executable && d.data.starts_with(&self.wrapper_header),
                "wrapper changed, review again"
            );
        }
        Ok(b)
    }

    #[cfg(feature = "authenticated-init")]
    pub fn release_accounts(&mut self, keys: &[Pubkey]) -> Result<Bank> {
        let bank = self.fetch(keys, self.floor, false)?;
        crate::setup::reviewed_members(&bank, self.members)?;
        Ok(bank)
    }
}

impl Read for LocalRpc {
    fn accounts(&mut self, keys: &[Pubkey], min_slot: u64) -> Result<Bank> {
        let mut list = keys.to_vec();
        if list.len() < 100 && !list.contains(&program_data(ID)) {
            list.push(program_data(ID));
        }
        // The admission policy never gates checkpoint, payment, refund,
        // expiration or settlement. Requests at the 100-key discovery limit
        // must be followed by a smaller coherent bank before taking action.
        #[cfg(feature = "authenticated-init")]
        if keys.contains(&ore_api::consts::CONFIG_ADDRESS) {
            list.push(uore_epoch::COUNCIL);
            let mut bank = self.fetch(&list, min_slot, true)?;
            bank.council_matches =
                Some(crate::setup::reviewed_members(&bank, self.members).is_ok());
            return Ok(bank);
        }
        self.fetch(&list, min_slot, true)
    }
}

impl Preflight for LocalRpc {
    fn block(&mut self, floor: u64) -> Result<Block> {
        let (slot, v) = self.contextual(
            "getLatestBlockhash",
            json!([{"commitment":"confirmed","minContextSlot":floor.max(self.floor)}]),
            floor,
        )?;
        Ok(Block {
            slot,
            hash: string(&v["blockhash"])?.parse::<Hash>()?,
            last_valid_height: integer(&v["lastValidBlockHeight"])?,
        })
    }

    fn simulate(&mut self, tx: &Transaction, floor: u64) -> Result<Simulation> {
        let (_, v) = self.contextual(
            "simulateTransaction",
            json!([wire(tx)?, {
                "encoding": "base64",
                "commitment": "confirmed",
                "sigVerify": false,
                "replaceRecentBlockhash": false,
                "minContextSlot": floor.max(self.floor),
            }]),
            floor,
        )?;
        let err = v.get("err").context("simulation err missing")?;
        if !err.is_null() {
            return Ok(Simulation::Rejected(err.to_string()));
        }
        Ok(Simulation::Success(integer(&v["unitsConsumed"])?))
    }

    fn fee(&mut self, msg: &Message, floor: u64) -> Result<u64> {
        let (_, fee) = self.contextual(
            "getFeeForMessage",
            json!([wire(msg)?,{"commitment":"confirmed","minContextSlot":floor.max(self.floor)}]),
            floor,
        )?;
        integer(&fee)
    }
}

impl Submit for LocalRpc {
    fn submit(&mut self, tx: &Transaction, floor: u64) -> Result<Signature> {
        tx.verify()?;
        let sig = self.request(
            "sendTransaction",
            json!([wire(tx)?, {
                "encoding": "base64",
                "preflightCommitment": "confirmed",
                "skipPreflight": false,
                "minContextSlot": floor.max(self.floor),
                "maxRetries": 0,
            }]),
        )?;
        Ok(string(&sig)?.parse()?)
    }

    fn status(&mut self, sig: &Signature, floor: u64) -> Result<Status> {
        let (_, res) = self.contextual(
            "getSignatureStatuses",
            json!([[sig.to_string()],{"searchTransactionHistory":true}]),
            floor,
        )?;
        ensure!(
            res.as_array().is_some_and(|r| r.len() == 1),
            "incomplete signature response"
        );
        let v = &res[0];
        if v.is_null() {
            return Ok(Status::Unknown);
        }
        match string(&v["confirmationStatus"])? {
            "confirmed" | "finalized" => {
                let slot = integer(&v["slot"])?;
                ensure!(slot <= self.floor, "future transaction");
                Ok(
                    if v.get("err").context("signature err missing")?.is_null() {
                        Status::Confirmed(slot)
                    } else {
                        Status::Failed(slot)
                    },
                )
            }
            "processed" => Ok(Status::Unknown),
            _ => bail!("unknown confirmation status"),
        }
    }

    fn finalized_height(&mut self, _min_slot: u64) -> Result<u64> {
        // A lower finalized height can only prolong waiting. Requiring the
        // current confirmed slot here creates avoidable errors during normal lag.
        integer(&self.request("getBlockHeight", json!([{"commitment":"finalized"}]))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_ledger_only() {
        for genesis in [
            "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp",
            "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d",
            "EtWTRABZaYq6iMfeYKouRu166VU2xqa1wcaWoxPkrZBG",
            "4uhcVJyU9pJkvQyS88uRDiswHXSCkY3zQawwpjk2NsNY",
            "invalid",
        ] {
            assert!(check_ledger(8899, genesis).is_err());
        }
        let local = Hash::new_unique().to_string();
        assert!(check_ledger(0, &local).is_err());
        assert!(check_ledger(8899, &local).is_ok());
    }
}
