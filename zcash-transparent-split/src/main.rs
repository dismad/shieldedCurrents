use zcash_common::Network;
use anyhow::{bail, Context, Result};
use base64::Engine;
use clap::Parser;
use reqwest::header;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

const NU8_MAINNET: u64 = Network::Mainnet.nu8_height();
const NU8_TESTNET: u64 = Network::Testnet.nu8_height();

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "Classic T vs PQ transparent supply split (net of spends) with time series"
)]
struct Args {
    /// RPC URL
    #[arg(long, env = "RPC_URL", default_value = "http://127.0.0.1:8232")]
    rpc_url: String,

    /// Path to .cookie file. Auto-detected if omitted.
    #[arg(long)]
    cookie_file: Option<PathBuf>,

    /// Scan from this height. Defaults to the block after saved state, or the NU8 height.
    /// 0 is treated as unset.
    #[arg(long)]
    from: Option<u64>,

    /// Scan to this height (0 = tip)
    #[arg(long, default_value_t = 0)]
    to: u64,

    /// Network (mainnet default). Sets the NU8 activation height.
    #[arg(long, default_value = "mainnet", value_parser = ["mainnet", "testnet"])]
    network: String,

    /// Override NU8 height (rarely needed; normally derived from --network)
    #[arg(long)]
    nu8_height: Option<u64>,

    /// Emit a series point every N blocks
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u64).range(1..))]
    step: u64,

    /// Output JSON path
    #[arg(short, long, default_value = "transparent_split.json")]
    output: String,

    /// State file for incremental runs (UTXO map + counters + last height)
    #[arg(long, default_value = "transparent_split_state.json")]
    state: String,

    /// Verbosity for getblock
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(2..=3))]
    verbosity: u8,

    /// Concurrent getblock requests
    #[arg(
        long, default_value_t = 16,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
    )]
    concurrency: usize,
}

#[derive(Deserialize)]
struct RpcResponse<T> {
    result: Option<T>,
    error: Option<serde_json::Value>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Point {
    height: u64,
    close: String,
    transparent_total_zec: f64,
    classic_zec: f64,
    pq_zec: f64,
    pq_created_zec: f64,
    pq_spent_zec: f64,
    pq_outputs_seen: u64,
    pq_inputs_seen: u64,
}

/// Key for a PQ output: (txid, n)
type PqOutKey = (String, u64);

#[derive(Serialize, Deserialize, Default)]
struct State {
    last_height: u64,
    pq_created_zat: i64,
    pq_spent_zat: i64,
    pq_outputs_seen: u64,
    pq_inputs_seen: u64,
    /// "txid:n" -> value_zat
    utxos: HashMap<String, i64>,
}

fn load_state(path: &str) -> State {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state(path: &str, state: &State) -> Result<()> {
    let json = serde_json::to_string(state)?;
    std::fs::write(path, json)?;
    Ok(())
}

fn load_points(path: &str) -> Vec<Point> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn auto_detect_cookie() -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    let candidates = [
        format!("{}/.cache/zebra/.cookie", home),
        format!("{}/.zcash/.cookie", home),
        "/home/zebra/.cache/zebra/.cookie".to_string(),
        "/var/lib/zebrad-rpc/.cookie".to_string(),
    ];

    for path_str in candidates {
        let path = PathBuf::from(path_str);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

fn build_client(cookie_path: Option<&PathBuf>) -> Result<reqwest::Client> {
    let mut headers = header::HeaderMap::new();

    if let Some(path) = cookie_path {
        let content = std::fs::read_to_string(path)?.trim().to_string();
        if !content.is_empty() {
            let encoded = base64::engine::general_purpose::STANDARD.encode(content.as_bytes());
            headers.insert(header::AUTHORIZATION, format!("Basic {}", encoded).parse()?);
            println!("Using cookie authentication from: {}", path.display());
        }
    }

    Ok(reqwest::Client::builder().default_headers(headers).build()?)
}

async fn rpc<T: for<'de> Deserialize<'de>>(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<T> {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": "transparent-split",
        "method": method,
        "params": params
    });

    let resp: RpcResponse<T> = client
        .post(url)
        .json(&body)
        .send()
        .await?
        .json()
        .await?;

    if let Some(err) = resp.error {
        anyhow::bail!("RPC error: {}", err);
    }

    resp.result.context("no result in RPC response")
}

fn extract_zat(item: &serde_json::Value) -> i64 {
    if let Some(z) = item.get("valueZat").and_then(|v| v.as_i64()) {
        return z;
    }
    if let Some(val) = item.get("value").and_then(|v| v.as_f64()) {
        return (val * 100_000_000.0).round() as i64;
    }
    0
}

/// Process a transaction: record new pqvout values, resolve pqvin spends.
/// Returns (created_zat, spent_zat, created_count, spent_count).
fn process_tx(
    tx: &serde_json::Value,
    utxos: &mut HashMap<PqOutKey, i64>,
) -> (i64, i64, u64, u64) {
    let txid = tx
        .get("txid")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let mut created_zat = 0i64;
    let mut spent_zat = 0i64;
    let mut created_count = 0u64;
    let mut spent_count = 0u64;

    // Record new PQ outputs
    if let Some(pqvouts) = tx.get("pqvout").and_then(|v| v.as_array()) {
        for pq in pqvouts {
            let n = pq.get("n").and_then(|v| v.as_u64()).unwrap_or(0);
            let zat = extract_zat(pq);
            if zat > 0 {
                utxos.insert((txid.clone(), n), zat);
                created_zat += zat;
                created_count += 1;
            }
        }
    }

    // Resolve spends against previously recorded outputs
    if let Some(pqvins) = tx.get("pqvin").and_then(|v| v.as_array()) {
        for pq in pqvins {
            let prev_txid = pq
                .get("txid")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let prev_n = pq.get("vout").and_then(|v| v.as_u64()).unwrap_or(0);

            if let Some(zat) = utxos.remove(&(prev_txid, prev_n)) {
                spent_zat += zat;
                spent_count += 1;
            } else {
                // Spend of an output we didn't see (outside scan range or missing).
                // Count the input but cannot subtract value.
                spent_count += 1;
            }
        }
    }

    (created_zat, spent_zat, created_count, spent_count)
}

async fn fetch_transparent_total(
    client: &reqwest::Client,
    url: &str,
    height: u64,
) -> Result<f64> {
    let block: serde_json::Value = rpc(
        client,
        url,
        "getblock",
        serde_json::json!([height.to_string(), 1]),
    )
    .await?;

    let total = block
        .get("valuePools")
        .and_then(|v| v.as_array())
        .and_then(|pools| {
            pools.iter().find(|p| {
                p.get("id").and_then(|id| id.as_str()) == Some("transparent")
            })
        })
        .and_then(|p| {
            p.get("chainValue")
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    p.get("chainValueZat")
                        .and_then(|v| v.as_i64())
                        .map(|z| z as f64 / 100_000_000.0)
                })
        })
        .unwrap_or(0.0);

    Ok(total)
}

fn resolve_start(from: Option<u64>, last_height: u64, nu8_height: u64) -> Result<u64> {
    let from = from.filter(|&f| f != 0);
    if last_height == 0 {
        return Ok(from.unwrap_or(nu8_height).max(nu8_height));
    }
    let next = last_height + 1;
    match from {
        None => Ok(next),
        Some(f) if f == next => Ok(next),
        Some(f) if f <= last_height => bail!(
            "--from {} overlaps saved state (scanned through {}). Omit --from to resume, or use new --state and --output paths to start over",
            f,
            last_height
        ),
        Some(f) => bail!(
            "--from {} leaves a gap after saved state (scanned through {}). Omit --from to resume at {}",
            f,
            last_height,
            next
        ),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    let cookie_path = args.cookie_file.clone().or_else(auto_detect_cookie);
    let client = build_client(cookie_path.as_ref())?;

    let tip: u64 = rpc(
        &client,
        &args.rpc_url,
        "getblockcount",
        serde_json::json!([]),
    )
    .await?;

    let mut state = load_state(&args.state);
    let mut points = load_points(&args.output);

    let nu8_height = args.nu8_height.unwrap_or_else(|| match args.network.as_str() {
        "testnet" => NU8_TESTNET,
        _ => NU8_MAINNET,
    });

    let from = resolve_start(args.from, state.last_height, nu8_height)?;
    let to = if args.to == 0 { tip } else { args.to.min(tip) };
    let step = args.step;

    if from > to {
        println!("Already up to date at height {}", state.last_height);
        return Ok(());
    }

    println!(
        "Tip: {} | scanning {}..={} step {} | network: {} (NU8: {}) | resumed from {}",
        tip, from, to, step, args.network, nu8_height, state.last_height
    );

    let mut utxos: HashMap<PqOutKey, i64> = state
        .utxos
        .drain()
        .filter_map(|(k, v)| {
            let (txid, n) = k.split_once(':')?;
            Some(((txid.to_string(), n.parse().ok()?), v))
        })
        .collect();

    let mut pq_created_zat = state.pq_created_zat;
    let mut pq_spent_zat = state.pq_spent_zat;
    let mut pq_outputs_seen = state.pq_outputs_seen;
    let mut pq_inputs_seen = state.pq_inputs_seen;

    let heights: Vec<u64> = (from..=to)
        .filter(|&h| nu8_height == 0 || h >= nu8_height)
        .collect();

    let concurrency = args.concurrency;
    for chunk in heights.chunks(concurrency) {
        let futs = chunk.iter().map(|&height| {
            let client = client.clone();
            let url = args.rpc_url.clone();
            let verbosity = args.verbosity;
            async move {
                let block: serde_json::Value = rpc(
                    &client,
                    &url,
                    "getblock",
                    serde_json::json!([height.to_string(), verbosity]),
                )
                .await?;
                Ok::<_, anyhow::Error>((height, block))
            }
        });

        let mut results = futures::future::try_join_all(futs).await?;
        results.sort_by_key(|(h, _)| *h);

        for (height, block) in results {
            if let Some(txs) = block.get("tx").and_then(|t| t.as_array()) {
                for tx in txs {
                    let (c_zat, s_zat, c_count, s_count) = process_tx(tx, &mut utxos);
                    pq_created_zat += c_zat;
                    pq_spent_zat += s_zat;
                    pq_outputs_seen += c_count;
                    pq_inputs_seen += s_count;
                }
            }

            if (height - from) % step == 0 || height == to {
                let transparent_total = fetch_transparent_total(&client, &args.rpc_url, height).await?;
                let pq_created = pq_created_zat as f64 / 100_000_000.0;
                let pq_spent = pq_spent_zat as f64 / 100_000_000.0;
                let pq_net = (pq_created - pq_spent).max(0.0);
                let classic = (transparent_total - pq_net).max(0.0);

                let close = block
                    .get("time")
                    .and_then(|t| t.as_i64())
                    .map(|unix| {
                        chrono::DateTime::from_timestamp(unix, 0)
                            .map(|dt| dt.format("%m/%d/%Y").to_string())
                            .unwrap_or_else(|| "unknown".to_string())
                    })
                    .unwrap_or_else(|| "unknown".to_string());

                let point = Point {
                    height,
                    close,
                    transparent_total_zec: transparent_total,
                    classic_zec: classic,
                    pq_zec: pq_net,
                    pq_created_zec: pq_created,
                    pq_spent_zec: pq_spent,
                    pq_outputs_seen,
                    pq_inputs_seen,
                };

                println!(
                    "  height {} | classic {:.4} | pq {:.4} (created {:.4} spent {:.4})",
                    height, classic, pq_net, pq_created, pq_spent
                );

                points.push(point);
            }
        }
    }

    // Persist state for the next incremental run
    state.last_height = to;
    state.pq_created_zat = pq_created_zat;
    state.pq_spent_zat = pq_spent_zat;
    state.pq_outputs_seen = pq_outputs_seen;
    state.pq_inputs_seen = pq_inputs_seen;
    state.utxos = utxos
        .into_iter()
        .map(|((txid, n), zat)| (format!("{}:{}", txid, n), zat))
        .collect();
    save_state(&args.state, &state)?;

    let json = serde_json::to_string_pretty(&points)?;
    std::fs::write(&args.output, &json)?;

    println!("\nWrote {} points to {}", points.len(), args.output);
    println!("State saved to {} (last height {})", args.state, to);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_for_step_and_concurrency() {
        assert!(Args::try_parse_from(["bin", "--step", "0"]).is_err(), "--step");
        assert!(Args::try_parse_from(["bin", "--step", "1"]).is_ok(), "--step");
        assert!(Args::try_parse_from(["bin", "--concurrency", "0"]).is_err(), "--concurrency");
        assert!(Args::try_parse_from(["bin", "--concurrency", "1"]).is_ok(), "--concurrency");
    }

    const NU8: u64 = NU8_MAINNET;

    #[test]
    fn from_is_unset_by_default() {
        let args = Args::try_parse_from(["split"]).unwrap();
        assert_eq!(args.from, None);
    }

    #[test]
    fn fresh_run_starts_at_nu8() {
        assert_eq!(resolve_start(None, 0, NU8).unwrap(), NU8);
        assert_eq!(resolve_start(Some(0), 0, NU8).unwrap(), NU8);
        assert_eq!(resolve_start(Some(100), 0, NU8).unwrap(), NU8);
        assert_eq!(resolve_start(Some(NU8 + 50), 0, NU8).unwrap(), NU8 + 50);
    }

    #[test]
    fn resumes_after_saved_state() {
        let last = NU8 + 500;
        assert_eq!(resolve_start(None, last, NU8).unwrap(), last + 1);
        assert_eq!(resolve_start(Some(0), last, NU8).unwrap(), last + 1);
        assert_eq!(resolve_start(Some(last + 1), last, NU8).unwrap(), last + 1);
    }

    #[test]
    fn rejects_overlap_and_gaps() {
        let last = NU8 + 500;
        assert!(resolve_start(Some(NU8), last, NU8).is_err());
        assert!(resolve_start(Some(last), last, NU8).is_err());
        assert!(resolve_start(Some(last + 2), last, NU8).is_err());
    }
}
