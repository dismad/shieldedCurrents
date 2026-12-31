use zcash_common::{Amount, Network};
use anyhow::{Context, Result};
use chrono::{TimeZone, Utc};
use clap::Parser;
use futures::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

const BLOSSOM: u64 = Network::Mainnet.blossom_height() as u64;
const NU6: u64 = 2_726_400;
const NU7: u64 = Network::Mainnet.nu7_height() as u64;

const COINHOLDERS: &str = "t3ev37Q2uL1sfTsiJQJiWJoFzQpDhmnUwYo";

#[derive(Parser, Debug)]
#[command(author, version, about = "Zcash network pulse time series")]
struct Args {
    #[arg(long, env = "ZCASH_RPC_URL", default_value = "http://127.0.0.1:8232")]
    rpc_url: String,
    #[arg(long, env = "ZCASH_RPC_USER")]
    rpc_user: Option<String>,
    #[arg(long, env = "ZCASH_RPC_PASS")]
    rpc_pass: Option<String>,
    #[arg(long)]
    cookie_file: Option<PathBuf>,
    #[arg(
        long, default_value_t = 16,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
    )]
    concurrency: usize,
}

#[derive(Serialize)]
struct LockboxPoint {
    #[serde(rename = "Date")]
    date: String,
    lockbox: f64,
    coinholders_fund: f64,
    fdldf: f64,
}

#[derive(Serialize)]
struct NsmPoint {
    #[serde(rename = "Date")]
    date: String,
    nsm: f64,
}

#[derive(Serialize)]
struct DifficultyPoint {
    #[serde(rename = "Date")]
    date: String,
    #[serde(rename = "Difficulty")]
    difficulty: String,
}

#[derive(Serialize)]
struct HashratePoint {
    #[serde(rename = "Date")]
    date: String,
    #[serde(rename = "Networksolps")]
    networksolps: f64,
}

struct Rpc {
    client: Client,
    url: String,
    user: String,
    pass: String,
}

impl Rpc {
    async fn call<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T> {
        let req = json!({
            "jsonrpc": "1.0",
            "id": "pulse",
            "method": method,
            "params": params
        });
        let mut builder = self.client.post(&self.url).json(&req);
        if !self.user.is_empty() {
            builder = builder.basic_auth(&self.user, Some(&self.pass));
        }
        let resp = builder.send().await?;
        let body: serde_json::Value = resp.json().await?;
        if let Some(err) = body.get("error") {
            if !err.is_null() {
                anyhow::bail!("RPC error: {}", err);
            }
        }
        Ok(serde_json::from_value(body["result"].clone())?)
    }
}

fn get_credentials(args: &Args) -> Result<(String, String)> {
    if let (Some(u), Some(p)) = (&args.rpc_user, &args.rpc_pass) {
        return Ok((u.clone(), p.clone()));
    }
    if let Some(ref path) = args.cookie_file {
        return read_cookie_file(path);
    }

    // Auto-detect common cookie locations (same order as other workspace crates)
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    let candidates = [
        format!("{}/.cache/zebra/.cookie", home),
        format!("{}/.zcash/.cookie", home),
        "/home/zebra/.cache/zebra/.cookie".to_string(),
        "/var/lib/zebrad-rpc/.cookie".to_string(),
        ".cookie".to_string(),
    ];

    for path_str in &candidates {
        let path = PathBuf::from(path_str);
        if path.exists() {
            if let Ok(creds) = read_cookie_file(&path) {
                eprintln!("Using cookie file: {}", path.display());
                return Ok(creds);
            }
        }
    }

    Ok((String::new(), String::new()))
}

fn read_cookie_file(path: &PathBuf) -> Result<(String, String)> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read cookie file {}", path.display()))?;
    let line = content.lines().next().context("empty cookie file")?.trim();
    let (user, pass) = line
        .split_once(':')
        .context("cookie format must be user:pass")?;
    Ok((user.trim().to_string(), pass.trim().to_string()))
}

fn date_from_time(ts: i64) -> String {
    Utc.timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%m/%d/%Y").to_string())
        .unwrap_or_else(|| "01/01/1970".to_string())
}

fn sample_heights_era(from: u64, tip: u64, pre: u64, blossom: u64, post_nu7: u64) -> Vec<u64> {
    if from > tip {
        return vec![tip];
    }
    let mut heights = Vec::new();
    let mut h = from;
    while h <= tip {
        heights.push(h);
        let step = if h < BLOSSOM {
            pre.max(1)
        } else if h < NU7 {
            blossom.max(1)
        } else {
            post_nu7.max(1)
        };
        h = h.saturating_add(step);
    }
    if heights.last().copied() != Some(tip) {
        heights.push(tip);
    }
    heights
}

async fn fetch_block(rpc: &Rpc, height: u64) -> Result<serde_json::Value> {
    // Zebra expects height as a string
    rpc.call("getblock", json!([height.to_string(), 1])).await
}

async fn fetch_solps(rpc: &Rpc, height: u64) -> Result<Option<f64>> {
    match rpc.call::<f64>("getnetworksolps", json!([-1, height])).await {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(Some(v)),
        _ => Ok(None),
    }
}

/// One-pass coinholders cumulative with a shared tx cache.
async fn build_coinholders_cumulative(
    rpc: Arc<Rpc>,
    tip: u64,
    concurrency: usize,
) -> Result<BTreeMap<u64, f64>> {
    let txids: Vec<String> = rpc
        .call("getaddresstxids", json!([COINHOLDERS, 0, tip]))
        .await?;
    if txids.is_empty() {
        return Ok(BTreeMap::new());
    }

    let cache: Arc<Mutex<HashMap<String, serde_json::Value>>> =
        Arc::new(Mutex::new(HashMap::new()));

    let mut tasks = futures::stream::iter(txids.into_iter().map(|txid| {
        let rpc = rpc.clone();
        let cache = cache.clone();
        async move {
            let tx: serde_json::Value = {
                let c = cache.lock().await;
                if let Some(cached) = c.get(&txid) {
                    return Ok::<_, anyhow::Error>(cached.clone());
                }
                drop(c);
                let fetched: serde_json::Value =
                    rpc.call("getrawtransaction", json!([txid, 1])).await?;
                cache.lock().await.insert(txid.clone(), fetched.clone());
                Ok::<_, anyhow::Error>(fetched)
            }?;
            Ok::<_, anyhow::Error>(tx)
        }
    }))
    .buffer_unordered(concurrency);

    let mut by_height: BTreeMap<u64, i64> = BTreeMap::new();

    while let Some(res) = tasks.next().await {
        let tx = res?;
        let height = tx["height"].as_u64().unwrap_or(0);
        let mut delta = 0i64;

        if let Some(vouts) = tx["vout"].as_array() {
            for v in vouts {
                if let Some(addrs) = v["scriptPubKey"]["addresses"].as_array() {
                    if addrs.iter().any(|a| a.as_str() == Some(COINHOLDERS)) {
                        let zat = v["valueZat"].as_i64().unwrap_or_else(|| {
                            Amount::from_zec(v["value"].as_f64().unwrap_or(0.0)).0
                        });
                        delta += zat;
                    }
                }
            }
        }

        if let Some(vins) = tx["vin"].as_array() {
            for vin in vins {
                if vin.get("coinbase").is_some() {
                    continue;
                }
                let prev_txid = vin["txid"].as_str().unwrap_or("");
                let prev_vout = vin["vout"].as_u64().unwrap_or(0) as usize;

                let prev = {
                    let c = cache.lock().await;
                    if let Some(cached) = c.get(prev_txid) {
                        cached.clone()
                    } else {
                        drop(c);
                        let fetched: serde_json::Value = rpc
                            .call("getrawtransaction", json!([prev_txid, 1]))
                            .await?;
                        cache
                            .lock()
                            .await
                            .insert(prev_txid.to_string(), fetched.clone());
                        fetched
                    }
                };

                if let Some(vout) = prev["vout"].as_array().and_then(|a| a.get(prev_vout)) {
                    if let Some(addrs) = vout["scriptPubKey"]["addresses"].as_array() {
                        if addrs.iter().any(|a| a.as_str() == Some(COINHOLDERS)) {
                            let zat = vout["valueZat"].as_i64().unwrap_or_else(|| {
                                Amount::from_zec(vout["value"].as_f64().unwrap_or(0.0)).0
                            });
                            delta -= zat;
                        }
                    }
                }
            }
        }

        *by_height.entry(height).or_insert(0) += delta;
    }

    let mut running = 0i64;
    let mut cumulative = BTreeMap::new();
    for (h, d) in by_height {
        running += d;
        cumulative.insert(h, Amount(running).to_zec());
    }
    Ok(cumulative)
}

fn balance_at(cum: &BTreeMap<u64, f64>, height: u64) -> f64 {
    cum.range(..=height).next_back().map(|(_, v)| *v).unwrap_or(0.0)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let (user, pass) = get_credentials(&args)?;

    let rpc = Arc::new(Rpc {
        client: Client::new(),
        url: args.rpc_url,
        user,
        pass,
    });

    let tip: u64 = rpc.call("getblockcount", json!([])).await?;

    // ---- Lockbox ----
    let lockbox_heights = sample_heights_era(NU6, tip, 0, 1024, 3072);
    let coin_cum = build_coinholders_cumulative(rpc.clone(), tip, args.concurrency).await?;

    let mut lockbox_points: Vec<(u64, LockboxPoint)> = Vec::new();
    let mut stream = futures::stream::iter(lockbox_heights.into_iter().map(|h| {
        let rpc = rpc.clone();
        async move {
            let block = fetch_block(&rpc, h).await?;
            Ok::<_, anyhow::Error>((h, block))
        }
    }))
    .buffer_unordered(args.concurrency);

    while let Some(res) = stream.next().await {
        let (h, block) = res?;
        let time = block["time"].as_i64().unwrap_or(0);
        let pools = block["valuePools"].as_array().cloned().unwrap_or_default();
        let lockbox = pools
            .iter()
            .find(|p| p["id"] == "lockbox")
            .and_then(|p| p["chainValue"].as_f64())
            .unwrap_or(0.0);
        let fdldf = pools
            .iter()
            .find(|p| p["id"] == "fdldf")
            .and_then(|p| p["chainValue"].as_f64())
            .unwrap_or(0.0);
        let cfund = balance_at(&coin_cum, h);
        lockbox_points.push((
            h,
            LockboxPoint {
                date: date_from_time(time),
                lockbox,
                coinholders_fund: cfund,
                fdldf,
            },
        ));
    }
    lockbox_points.sort_by_key(|(h, _)| *h);
    let lockbox_out: Vec<_> = lockbox_points.into_iter().map(|(_, p)| p).collect();
    std::fs::write(
        "NEWlockbox.json",
        serde_json::to_string_pretty(&lockbox_out)?,
    )?;

    // ---- NSM ----
    let nsm_heights = sample_heights_era(NU7, tip, 0, 0, 10368);
    let mut nsm_points: Vec<(u64, NsmPoint)> = Vec::new();
    let mut stream = futures::stream::iter(nsm_heights.into_iter().map(|h| {
        let rpc = rpc.clone();
        async move {
            let block = fetch_block(&rpc, h).await?;
            Ok::<_, anyhow::Error>((h, block))
        }
    }))
    .buffer_unordered(args.concurrency);

    while let Some(res) = stream.next().await {
        let (h, block) = res?;
        let time = block["time"].as_i64().unwrap_or(0);
        let nsm = block["nsmValueBalance"]["chainValue"]
            .as_f64()
            .unwrap_or(0.0);
        nsm_points.push((
            h,
            NsmPoint {
                date: date_from_time(time),
                nsm,
            },
        ));
    }
    nsm_points.sort_by_key(|(h, _)| *h);
    let nsm_out: Vec<_> = nsm_points.into_iter().map(|(_, p)| p).collect();
    std::fs::write("NEWnsm.json", serde_json::to_string_pretty(&nsm_out)?)?;

    // ---- Difficulty ----
    let diff_heights = sample_heights_era(0, tip, 4032, 8064, 24192);
    let mut diff_points: Vec<(u64, DifficultyPoint)> = Vec::new();
    let mut stream = futures::stream::iter(diff_heights.into_iter().map(|h| {
        let rpc = rpc.clone();
        async move {
            let block = fetch_block(&rpc, h).await?;
            Ok::<_, anyhow::Error>((h, block))
        }
    }))
    .buffer_unordered(args.concurrency);

    while let Some(res) = stream.next().await {
        let (h, block) = res?;
        let time = block["time"].as_i64().unwrap_or(0);
        let diff = block["difficulty"].as_f64().unwrap_or(0.0).to_string();
        diff_points.push((
            h,
            DifficultyPoint {
                date: date_from_time(time),
                difficulty: diff,
            },
        ));
    }
    diff_points.sort_by_key(|(h, _)| *h);
    let diff_out: Vec<_> = diff_points.into_iter().map(|(_, p)| p).collect();
    std::fs::write("NEWdifficulty.json", serde_json::to_string_pretty(&diff_out)?)?;

    // ---- Hashrate ----
    let solps_heights = sample_heights_era(10_000, tip, 4032, 8064, 24192);
    let mut solps_points: Vec<(u64, HashratePoint)> = Vec::new();
    let mut stream = futures::stream::iter(solps_heights.into_iter().map(|h| {
        let rpc = rpc.clone();
        async move {
            let solps = fetch_solps(&rpc, h).await?;
            let block = fetch_block(&rpc, h).await?;
            Ok::<_, anyhow::Error>((h, solps, block))
        }
    }))
    .buffer_unordered(args.concurrency);

    while let Some(res) = stream.next().await {
        let (h, solps, block) = res?;
        if let Some(s) = solps {
            let time = block["time"].as_i64().unwrap_or(0);
            solps_points.push((
                h,
                HashratePoint {
                    date: date_from_time(time),
                    networksolps: s,
                },
            ));
        }
    }
    solps_points.sort_by_key(|(h, _)| *h);
    let solps_out: Vec<_> = solps_points.into_iter().map(|(_, p)| p).collect();
    std::fs::write("NEWsolps.json", serde_json::to_string_pretty(&solps_out)?)?;

    println!("Wrote NEWlockbox.json, NEWnsm.json, NEWdifficulty.json, NEWsolps.json");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_for_step_and_concurrency() {
        assert!(Args::try_parse_from(["bin", "--concurrency", "0"]).is_err(), "--concurrency");
        assert!(Args::try_parse_from(["bin", "--concurrency", "1"]).is_ok(), "--concurrency");
    }
}
