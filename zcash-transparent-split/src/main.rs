use anyhow::{Context, Result};
use base64::Engine;
use clap::Parser;
use reqwest::header;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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

    /// Scan from this height
    #[arg(long, default_value_t = 0)]
    from: u64,

    /// Scan to this height (0 = tip)
    #[arg(long, default_value_t = 0)]
    to: u64,

    /// NU8 activation height
    #[arg(long, default_value_t = 0)]
    nu8_height: u64,

    /// Emit a series point every N blocks
    #[arg(long, default_value_t = 100)]
    step: u64,

    /// Output JSON path
    #[arg(short, long, default_value = "transparent_split.json")]
    output: String,

    /// Verbosity for getblock
    #[arg(long, default_value_t = 2)]
    verbosity: u8,
}

#[derive(Deserialize)]
struct RpcResponse<T> {
    result: Option<T>,
    error: Option<serde_json::Value>,
}

#[derive(Serialize, Clone)]
struct Point {
    height: u64,
    transparent_total_zec: f64,
    classic_zec: f64,
    pq_zec: f64,
    pq_created_zec: f64,
    pq_spent_zec: f64,
    pq_outputs_seen: u64,
    pq_inputs_seen: u64,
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

fn sum_list(tx: &serde_json::Value, key: &str) -> (i64, u64) {
    let Some(list) = tx.get(key).and_then(|v| v.as_array()) else {
        return (0, 0);
    };

    let mut zat = 0i64;
    let mut count = 0u64;

    for item in list {
        count += 1;
        if let Some(z) = item.get("valueZat").and_then(|v| v.as_i64()) {
            zat += z;
        } else if let Some(val) = item.get("value").and_then(|v| v.as_f64()) {
            zat += (val * 100_000_000.0).round() as i64;
        }
    }

    (zat, count)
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

    let from = if args.from == 0 { tip } else { args.from };
    let to = if args.to == 0 { tip } else { args.to.min(tip) };
    let step = args.step.max(1);

    println!(
        "Tip: {} | scanning {}..={} step {} | NU8: {}",
        tip, from, to, step, args.nu8_height
    );

    let mut points: Vec<Point> = Vec::new();

    let mut pq_created_zat: i64 = 0;
    let mut pq_spent_zat: i64 = 0;
    let mut pq_outputs_seen: u64 = 0;
    let mut pq_inputs_seen: u64 = 0;

    for height in from..=to {
        if args.nu8_height > 0 && height < args.nu8_height {
            continue;
        }

        let block: serde_json::Value = rpc(
            &client,
            &args.rpc_url,
            "getblock",
            serde_json::json!([height.to_string(), args.verbosity]),
        )
        .await?;

        if let Some(txs) = block.get("tx").and_then(|t| t.as_array()) {
            for tx in txs {
                let (c_zat, c_count) = sum_list(tx, "pqvout");
                let (s_zat, s_count) = sum_list(tx, "pqvin");
                pq_created_zat += c_zat;
                pq_spent_zat += s_zat;
                pq_outputs_seen += c_count;
                pq_inputs_seen += s_count;
            }
        }

        // Emit a point at step boundaries and at the final height
        if (height - from) % step == 0 || height == to {
            let transparent_total = fetch_transparent_total(&client, &args.rpc_url, height).await?;
            let pq_created = pq_created_zat as f64 / 100_000_000.0;
            let pq_spent = pq_spent_zat as f64 / 100_000_000.0;
            let pq_net = (pq_created - pq_spent).max(0.0);
            let classic = (transparent_total - pq_net).max(0.0);

            let point = Point {
                height,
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

    let json = serde_json::to_string_pretty(&points)?;
    std::fs::write(&args.output, &json)?;

    println!("\nWrote {} points to {}", points.len(), args.output);

    Ok(())
}
