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
    about = "Classic T-address vs PQ/TU transparent supply split for Zcash"
)]
struct Args {
    /// RPC URL. URL credentials work but cookie takes precedence.
    #[arg(long, env = "RPC_URL", default_value = "http://127.0.0.1:8232")]
    rpc_url: String,

    /// Path to .cookie file. If omitted, auto-detection is used.
    #[arg(long)]
    cookie_file: Option<PathBuf>,

    /// Scan from this height (0 = tip only)
    #[arg(long, default_value_t = 0)]
    from: u64,

    /// Scan to this height (0 = tip)
    #[arg(long, default_value_t = 0)]
    to: u64,

    /// NU8 activation height. Below this everything is treated as classic.
    #[arg(long, default_value_t = 0)]
    nu8_height: u64,

    /// Output JSON path
    #[arg(short, long, default_value = "transparent_split.json")]
    output: String,

    /// Verbosity for getblock when scanning (2 recommended)
    #[arg(long, default_value_t = 2)]
    verbosity: u8,
}

#[derive(Deserialize)]
struct RpcResponse<T> {
    result: Option<T>,
    error: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct Split {
    height: u64,
    transparent_total_zec: f64,
    classic_zec: f64,
    pq_zec: f64,
    scanned_from: u64,
    scanned_to: u64,
    pq_outputs_seen: u64,
    note: String,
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

/// Sum value of PQ outputs from a transaction's pqvout list.
/// Returns (zatoshis, count).
fn sum_pqvout(tx: &serde_json::Value) -> (i64, u64) {
    let Some(pqvouts) = tx.get("pqvout").and_then(|v| v.as_array()) else {
        return (0, 0);
    };

    let mut zat = 0i64;
    let mut count = 0u64;

    for pq in pqvouts {
        count += 1;
        if let Some(z) = pq.get("valueZat").and_then(|v| v.as_i64()) {
            zat += z;
        } else if let Some(val) = pq.get("value").and_then(|v| v.as_f64()) {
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

    println!(
        "Tip: {} | scanning {}..={} | NU8 height: {}",
        tip, from, to, args.nu8_height
    );

    let transparent_total = fetch_transparent_total(&client, &args.rpc_url, tip).await?;

    let mut pq_zat: i64 = 0;
    let mut pq_outputs_seen: u64 = 0;

    if from <= to {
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

            let Some(txs) = block.get("tx").and_then(|t| t.as_array()) else {
                continue;
            };

            for tx in txs {
                let (zat, count) = sum_pqvout(tx);
                pq_zat += zat;
                pq_outputs_seen += count;
            }

            if height % 100 == 0 {
                println!("  scanned height {} (pq so far: {} ZEC)", height, pq_zat as f64 / 100_000_000.0);
            }
        }
    }

    let pq_zec = pq_zat as f64 / 100_000_000.0;
    let classic_zec = (transparent_total - pq_zec).max(0.0);

    let split = Split {
        height: tip,
        transparent_total_zec: transparent_total,
        classic_zec,
        pq_zec,
        scanned_from: from,
        scanned_to: to,
        pq_outputs_seen,
        note: if pq_outputs_seen == 0 {
            "No pqvout entries found in the scanned range.".into()
        } else {
            "pq_zec is the sum of all pqvout values created in the scanned range (not yet net of spends).".into()
        },
    };

    let json = serde_json::to_string_pretty(&split)?;
    std::fs::write(&args.output, &json)?;

    println!("\n{}", json);
    println!("Wrote {}", args.output);

    Ok(())
}
