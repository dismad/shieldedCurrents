use zcash_common::{Amount, Network};
use anyhow::{Context, Result};
use clap::Parser;
use crossterm::{
    ExecutableCommand,
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, MouseEventKind},
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    prelude::*,
    symbols::Marker,
    text::Line,
    widgets::{
        Axis, Block, Borders, Cell, Chart, Dataset, GraphType, Paragraph, Row, Scrollbar,
        ScrollbarOrientation, ScrollbarState, Table, TableState,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::sleep;

#[derive(Parser, Debug)]
struct Args {
    #[arg(long, default_value = "http://127.0.0.1:8232")]
    rpc_url: String,
    #[arg(long)]
    cookie_file: Option<String>,
    #[arg(short = 'i', long, default_value_t = 10)]
    interval: u64,
    #[arg(short = 't', long, default_value_t = 5)]
    tx_interval: u64,
    #[arg(
        long, default_value_t = 50,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
    )]
    batch_size: usize,
}

#[allow(dead_code)]
#[derive(Deserialize, Debug, Default, Clone)]
struct MempoolInfo {
    size: usize,
    bytes: u64,
    usage: u64,
    maxmempool: Option<u64>,
    mempoolminfee: Option<f64>,
}

#[derive(Deserialize, Debug)]
struct BlockchainInfo {
    blocks: u64,
}

#[allow(dead_code)]
#[derive(Deserialize, Debug, Clone, Default)]
struct Vin {
    coinbase: Option<String>,
    txid: Option<String>,
    vout: Option<u32>,
}

#[derive(Deserialize, Debug, Clone, Default)]
struct Vout {
    #[serde(rename = "valueZat", default)]
    value_zat: i64,
}

#[derive(Deserialize, Debug, Clone, Default)]
struct ShieldedPool {
    actions: Option<Vec<Value>>,
    #[serde(rename = "valueBalanceZat", default)]
    value_balance_zat: Option<i64>,
}

#[allow(dead_code)]
#[derive(Deserialize, Debug, Clone, Default)]
struct RawTx {
    txid: String,
    vin: Vec<Vin>,
    vout: Vec<Vout>,
    #[serde(rename = "vjoinsplit", default)]
    v_joinsplit: Option<Vec<Value>>,
    #[serde(rename = "vShieldedSpend", default)]
    v_shielded_spend: Option<Vec<Value>>,
    #[serde(rename = "vShieldedOutput", default)]
    v_shielded_output: Option<Vec<Value>>,
    orchard: Option<ShieldedPool>,
    #[serde(default)]
    ironwood: Option<ShieldedPool>,
    #[serde(rename = "valueBalanceZat", default)]
    value_balance_zat: Option<i64>,
    #[serde(rename = "fee", default)]
    fee: Option<f64>,
    #[serde(rename = "vsize", default)]
    vsize: Option<u64>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct TxClass {
    txid: String,
    pool_type: String,
    flow_type: String,
    is_coinbase: bool,
    transparent_value: f64,
    sapling_value: f64,
    orchard_value: f64,
    ironwood_value: f64,
    fee_rate: f64,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let rpc = Arc::new(client);
    let auth = if let Some(ref path) = args.cookie_file {
        read_cookie(path)?
    } else {
        auto_detect_cookie()?
    };

    match get_block_height(&rpc, &auth, &args.rpc_url).await {
        Ok(height) => {
            eprintln!("Connected to Zebra at {} (height {})", args.rpc_url, height);
        }
        Err(e) => {
            eprintln!("ERROR: cannot reach Zebra RPC at {}", args.rpc_url);
            eprintln!(" {}", e);
            eprintln!();
            eprintln!("Common causes:");
            eprintln!(" - Zebra is not running");
            eprintln!(" - Wrong port (default is 8232)");
            eprintln!(" - RPC not enabled or cookie mismatch");
            eprintln!();
            eprintln!("Try: curl -s --user \"$(cat ~/.cache/zebra/.cookie)\" \\");
            eprintln!(" -d '{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"getblockchaininfo\",\"params\":[]}}' \\");
            eprintln!(" {}", args.rpc_url);
            std::process::exit(1);
        }
    }

    let start_height = get_block_height(&rpc, &auth, &args.rpc_url)
        .await
        .unwrap_or(0);

    let mut stdout = io::stdout();
    stdout.execute(EnterAlternateScreen)?;
    stdout.execute(EnableMouseCapture)?;
    enable_raw_mode()?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut size_history: Vec<f64> = Vec::with_capacity(600);
    let mut fee_history: Vec<f64> = Vec::with_capacity(600);
    let mut historical_counts: BTreeMap<String, u32> = BTreeMap::new();
    let mut total_tx_seen: u32 = 0;
    let mut seen_txids: HashSet<String> = HashSet::new();
    let mut current_main_interval = args.interval;
    let mut current_tx_interval = args.tx_interval;
    let mut last_main = Instant::now();
    let mut last_tx = Instant::now();
    let mut cached_info: Option<MempoolInfo> = None;
    let mut cached_tx_classes: Option<Vec<TxClass>> = None;
    let mut cached_total_fee: f64 = 0.0;
    let mut table_state = TableState::default();
    let mut scrollbar_state = ScrollbarState::default();
    let mut table_top_y: u16 = 0;

    loop {
        if event::poll(Duration::from_millis(150))? {
            match event::read()? {
                Event::Key(key) => match key.code {
                    KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => break,
                    KeyCode::Char('r') | KeyCode::Char('R') => {
                        last_main = Instant::now() - Duration::from_secs(current_main_interval);
                        last_tx = Instant::now() - Duration::from_secs(current_tx_interval);
                    }
                    KeyCode::Char('+') => {
                        current_main_interval = (current_main_interval + 2).min(60)
                    }
                    KeyCode::Char('-') => {
                        current_main_interval = current_main_interval.saturating_sub(2).max(2)
                    }
                    KeyCode::Char('T') => current_tx_interval = (current_tx_interval + 2).min(60),
                    KeyCode::Char('t') => {
                        current_tx_interval = current_tx_interval.saturating_sub(2).max(2)
                    }
                    KeyCode::Up => {
                        let current = table_state.selected().unwrap_or(0);
                        table_state.select(Some(current.saturating_sub(3)));
                    }
                    KeyCode::Down => {
                        let current = table_state.selected().unwrap_or(0);
                        if let Some(tx_classes) = &cached_tx_classes {
                            let new = (current + 3).min(tx_classes.len().saturating_sub(1));
                            table_state.select(Some(new));
                        }
                    }
                    KeyCode::PageUp => {
                        let current = table_state.selected().unwrap_or(0);
                        table_state.select(Some(current.saturating_sub(15)));
                    }
                    KeyCode::PageDown => {
                        let current = table_state.selected().unwrap_or(0);
                        if let Some(tx_classes) = &cached_tx_classes {
                            let new = (current + 15).min(tx_classes.len().saturating_sub(1));
                            table_state.select(Some(new));
                        }
                    }
                    KeyCode::Home => table_state.select(Some(0)),
                    KeyCode::End => {
                        if let Some(tx_classes) = &cached_tx_classes {
                            table_state.select(Some(tx_classes.len().saturating_sub(1)));
                        }
                    }
                    _ => {}
                },
                Event::Mouse(mouse) => {
                    match mouse.kind {
                        MouseEventKind::Down(_) => {
                            let header_offset = 1u16;
                            let relative_y = (mouse.row as u16).saturating_sub(table_top_y);
                            if relative_y >= header_offset {
                                let row = (relative_y - header_offset) as usize;
                                if let Some(tx_classes) = &cached_tx_classes {
                                    if row < tx_classes.len() {
                                        table_state.select(Some(row));
                                        scrollbar_state = scrollbar_state.position(row);
                                        let txid = &tx_classes[row].txid;
                                        println!("\x1b[32m\n✅ FULL TXID:\x1b[0m {}", txid);
                                        println!(
                                            "\x1b[33mTriple-click or drag-select the line above to copy\x1b[0m\n"
                                        );
                                    }
                                }
                            }
                        }
                        MouseEventKind::ScrollDown => {
                            let current = table_state.selected().unwrap_or(0);
                            if let Some(tx_classes) = &cached_tx_classes {
                                if current < tx_classes.len().saturating_sub(1) {
                                    table_state.select(Some(current + 1));
                                }
                            }
                        }
                        MouseEventKind::ScrollUp => {
                            let current = table_state.selected().unwrap_or(0);
                            if current > 0 {
                                if let Some(_) = &cached_tx_classes {
                                    table_state.select(Some(current - 1));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        let now = Instant::now();
        let needs_main =
            now.duration_since(last_main) >= Duration::from_secs(current_main_interval);
        let needs_tx = now.duration_since(last_tx) >= Duration::from_secs(current_tx_interval);

        if needs_main || needs_tx || cached_info.is_none() {
            let (info, mut tx_classes, total_fee) =
                fetch_and_classify_mempool(Arc::clone(&rpc), &args, &auth).await?;
            tx_classes.sort_by(|a, b| {
                b.fee_rate
                    .partial_cmp(&a.fee_rate)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            cached_info = Some(info);
            cached_tx_classes = Some(tx_classes);
            cached_total_fee = total_fee;

            let mut added = 0;
            for cls in cached_tx_classes.as_ref().unwrap() {
                if seen_txids.insert(cls.txid.clone()) {
                    *historical_counts.entry(cls.flow_type.clone()).or_insert(0) += 1;
                    added += 1;
                }
            }
            total_tx_seen += added;

            size_history.push(cached_info.as_ref().unwrap().size as f64);
            fee_history.push(total_fee * 1_000_000.0);
            if size_history.len() > 600 {
                size_history.remove(0);
                fee_history.remove(0);
            }
            if needs_main {
                last_main = now;
            }
            if needs_tx {
                last_tx = now;
            }
        }

        terminal.draw(|f| {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(4),
                    Constraint::Length(9),
                    Constraint::Length(28),
                    Constraint::Min(0),
                    Constraint::Length(9),
                    Constraint::Length(3),
                ])
                .split(f.area());

            let table_area = chunks[3];
            table_top_y = table_area.y;

            if let Some(info) = &cached_info {
                let status = format!(
                    "Zebra Mempool • {} txs • {:.1} MB",
                    info.size,
                    info.bytes as f64 / 1_000_000.0
                );
                f.render_widget(
                    Paragraph::new(status)
                        .block(Block::default().title("Status").borders(Borders::ALL)),
                    chunks[0],
                );
            }

            let tx_data: Vec<(f64, f64)> = size_history
                .iter()
                .enumerate()
                .map(|(i, &y)| (i as f64, y))
                .collect();
            let tx_max = tx_data
                .iter()
                .map(|&(_, y)| y)
                .fold(f64::NEG_INFINITY, f64::max);
            let tx_datasets = vec![Dataset::default()
                .name("Tx Count")
                .marker(Marker::Dot)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(Color::Cyan))
                .data(&tx_data)];
            let tx_chart = Chart::new(tx_datasets)
                .block(
                    Block::default()
                        .title("Tx Count History (last ~100 min)")
                        .borders(Borders::ALL),
                )
                .x_axis(
                    Axis::default()
                        .title("Points")
                        .style(Style::default().fg(Color::Gray))
                        .bounds([0.0, (tx_data.len() as f64 - 1.0).max(0.0)])
                        .labels(vec![
                            Line::from("0"),
                            Line::from(format!("{}", tx_data.len())),
                        ]),
                )
                .y_axis(
                    Axis::default()
                        .title("Transactions")
                        .style(Style::default().fg(Color::Gray))
                        .bounds([0.0, tx_max])
                        .labels(vec![
                            Line::from("0"),
                            Line::from(format!("{:.0}", tx_max)),
                        ]),
                );
            f.render_widget(tx_chart, chunks[1]);

            if let Some(tx_classes) = &cached_tx_classes {
                let split = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
                    .split(chunks[2]);

                let mut type_counts: BTreeMap<String, (u32, f64)> = BTreeMap::new();
                for cls in tx_classes {
                    let e = type_counts.entry(cls.flow_type.clone()).or_insert((0, 0.0));
                    e.0 += 1;
                    e.1 += cls.transparent_value.abs()
                        + cls.sapling_value.abs()
                        + cls.orchard_value.abs()
                        + cls.ironwood_value.abs();
                }
                let current_rows: Vec<Row> = type_counts
                    .iter()
                    .map(|(t, (c, v))| {
                        Row::new(vec![
                            Cell::from(t.clone()),
                            Cell::from(format!("{}", c)),
                            Cell::from(format!("{:.2} ZEC", v)),
                        ])
                    })
                    .collect();
                let current_table = Table::new(
                    current_rows,
                    [
                        Constraint::Percentage(55),
                        Constraint::Percentage(20),
                        Constraint::Percentage(25),
                    ],
                )
                .block(Block::default().title("Current").borders(Borders::ALL));
                f.render_widget(current_table, split[0]);

                let total_hist = total_tx_seen as f64;
                let transparent_count = *historical_counts.get("Transparent").unwrap_or(&0);
                let transparent_pct = if total_hist > 0.0 {
                    (transparent_count as f64 / total_hist) * 100.0
                } else {
                    0.0
                };
                let shielded_pct = 100.0 - transparent_pct;

                let mut hist_rows: Vec<Row> = vec![
                    Row::new(vec![
                        Cell::from("Transparent"),
                        Cell::from(format!("{:.1}%", transparent_pct)),
                    ]),
                    Row::new(vec![
                        Cell::from("Total Shielded"),
                        Cell::from(format!("{:.1}%", shielded_pct)),
                    ]),
                    Row::new(vec![Cell::from(""), Cell::from("")]),
                ];
                for (typ, cnt) in historical_counts.iter().filter(|(t, _)| *t != "Transparent") {
                    let pct = if total_hist > 0.0 {
                        (*cnt as f64 / total_hist) * 100.0
                    } else {
                        0.0
                    };
                    hist_rows.push(Row::new(vec![
                        Cell::from(typ.clone()),
                        Cell::from(format!("{:.1}%", pct)),
                    ]));
                }
                hist_rows.push(
                    Row::new(vec![
                        Cell::from("Total processed"),
                        Cell::from(format!("{}", total_tx_seen)),
                    ])
                    .style(Style::default().fg(Color::Gray).add_modifier(Modifier::BOLD)),
                );
                let hist_table = Table::new(
                    hist_rows,
                    [Constraint::Percentage(70), Constraint::Percentage(30)],
                )
                .header(
                    Row::new(vec!["Type", "Hist %"]).style(Style::default().fg(Color::Yellow)),
                )
                .block(
                    Block::default()
                        .title("Historical % since start")
                        .borders(Borders::ALL),
                );
                f.render_widget(hist_table, split[1]);
            }

            if let Some(tx_classes) = &cached_tx_classes {
                let table_area = chunks[3];
                let rows: Vec<Row> = tx_classes
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        Row::new(vec![
                            Cell::from(format!("{:02}", i + 1)),
                            Cell::from(c.txid.clone()),
                            Cell::from(format!("{:.3}", c.fee_rate)),
                            Cell::from(format!("{:.4}", c.transparent_value)),
                            Cell::from(format!("{:.4}", c.sapling_value)),
                            Cell::from(format!("{:.4}", c.orchard_value)),
                            Cell::from(format!("{:.4}", c.ironwood_value)),
                            Cell::from(c.flow_type.clone()),
                        ])
                    })
                    .collect();
                let table = Table::new(
                    rows,
                    [
                        Constraint::Length(4),
                        Constraint::Length(64),
                        Constraint::Length(8),
                        Constraint::Length(9),
                        Constraint::Length(9),
                        Constraint::Length(9),
                        Constraint::Length(9),
                        Constraint::Percentage(25),
                    ],
                )
                .header(
                    Row::new(vec!["#", "TxID", "Fee", "T", "S", "O", "I", "Type"])
                        .style(Style::default().fg(Color::Yellow)),
                )
                .block(
                    Block::default()
                        .title("Mempool Transactions (left-click any row)")
                        .borders(Borders::ALL),
                )
                .row_highlight_style(Style::default().bg(Color::DarkGray));
                f.render_stateful_widget(table, table_area, &mut table_state);

                let scrollbar_area = Rect {
                    x: table_area.x + table_area.width.saturating_sub(1),
                    y: table_area.y,
                    width: 1,
                    height: table_area.height,
                };
                let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .begin_symbol(Some("↑"))
                    .end_symbol(Some("↓"));
                f.render_stateful_widget(scrollbar, scrollbar_area, &mut scrollbar_state);
            }

            let fee_data: Vec<(f64, f64)> = fee_history
                .iter()
                .enumerate()
                .map(|(i, &y)| (i as f64, y))
                .collect();
            let fee_max = fee_data
                .iter()
                .map(|&(_, y)| y)
                .fold(f64::NEG_INFINITY, f64::max);
            let fee_datasets = vec![Dataset::default()
                .name("Fees (µZEC)")
                .marker(Marker::Dot)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(Color::Green))
                .data(&fee_data)];
            let fee_chart = Chart::new(fee_datasets)
                .block(
                    Block::default()
                        .title(format!(
                            "Total Mempool Fees History — Current: {:.8} ZEC",
                            cached_total_fee
                        ))
                        .borders(Borders::ALL),
                )
                .x_axis(
                    Axis::default()
                        .title("Points")
                        .style(Style::default().fg(Color::Gray))
                        .bounds([0.0, (fee_data.len() as f64 - 1.0).max(0.0)])
                        .labels(vec![
                            Line::from("0"),
                            Line::from(format!("{}", fee_data.len())),
                        ]),
                )
                .y_axis(
                    Axis::default()
                        .title("µZEC")
                        .style(Style::default().fg(Color::Gray))
                        .bounds([0.0, fee_max])
                        .labels(vec![
                            Line::from("0"),
                            Line::from(format!("{:.0}", fee_max)),
                        ]),
                );
            f.render_widget(fee_chart, chunks[4]);

            let footer = format!(
                " q/Esc: Quit | r: Refresh | +/-: Main({}s) | T/t: TxTable({}s) | ↑↓/PgUp/PgDn/Home/End: Navigate | Left-click row = print txid",
                current_main_interval, current_tx_interval
            );
            f.render_widget(
                Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
                chunks[5],
            );
        })?;

        sleep(Duration::from_millis(50)).await;
    }

    disable_raw_mode()?;
    io::stdout().execute(DisableMouseCapture)?;
    io::stdout().execute(LeaveAlternateScreen)?;
    io::stdout().flush()?;

    let end_height = get_block_height(&rpc, &auth, &args.rpc_url)
        .await
        .unwrap_or(0);
    let blocks_processed = end_height.saturating_sub(start_height);

    let mut md = String::from("# Zebra Mempool Data Snapshot\n\n");
    md.push_str("## Historical Transaction Types (% since start)\n\n");
    md.push_str("| Type | Percentage |\n");
    md.push_str("|------|------------|\n");
    let total_hist = total_tx_seen as f64;
    let transparent_count = *historical_counts.get("Transparent").unwrap_or(&0);
    let transparent_pct = if total_hist > 0.0 {
        (transparent_count as f64 / total_hist) * 100.0
    } else {
        0.0
    };
    let shielded_pct = 100.0 - transparent_pct;
    md.push_str(&format!("| Transparent | {:.1}% |\n", transparent_pct));
    md.push_str(&format!("| Total Shielded | {:.1}% |\n", shielded_pct));
    md.push_str("\n### Detailed Shielded Types\n");
    for (typ, cnt) in historical_counts
        .iter()
        .filter(|(t, _)| *t != "Transparent")
    {
        let pct = if total_hist > 0.0 {
            (*cnt as f64 / total_hist) * 100.0
        } else {
            0.0
        };
        md.push_str(&format!("| {} | {:.1}% |\n", typ, pct));
    }
    md.push_str(&format!(
        "\n**Total transactions processed:** {}\n",
        total_tx_seen
    ));
    md.push_str(&format!(
        "**Blocks mined while running:** {}\n",
        blocks_processed
    ));
    md.push_str("\n*File generated on exit.*\n");
    fs::write("mempool_data.md", md).context("Failed to write mempool_data.md")?;
    println!("✅ Saved mempool_data.md");
    Ok(())
}

fn read_cookie(path: &str) -> Result<Option<(String, String)>> {
    let content = fs::read_to_string(path).context(format!("Cannot read cookie file: {}", path))?;
    let line = content.trim();
    if let Some((user, pass)) = line.split_once(':') {
        Ok(Some((user.to_string(), pass.to_string())))
    } else {
        anyhow::bail!("Invalid cookie format in {}", path)
    }
}

fn auto_detect_cookie() -> Result<Option<(String, String)>> {
    let home = env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    let candidates = [
        format!("{}/.cache/zebra/.cookie", home),
        format!("{}/.zcash/.cookie", home),
        "/home/zebra/.cache/zebra/.cookie".to_string(),
        "/var/lib/zebrad-rpc/.cookie".to_string(),
    ];
    for path in candidates {
        if Path::new(&path).exists() {
            if let Ok(Some(auth)) = read_cookie(&path) {
                println!("✓ Cookie found: {}", path);
                return Ok(Some(auth));
            }
        }
    }
    println!("No cookie file found - running without authentication");
    Ok(None)
}

async fn get_block_height(
    rpc: &Arc<reqwest::Client>,
    auth: &Option<(String, String)>,
    rpc_url: &str,
) -> Result<u64> {
    let payload =
        json!({ "jsonrpc": "2.0", "method": "getblockchaininfo", "params": [], "id": 99 });
    let mut req = rpc.post(rpc_url).json(&payload);
    if let Some((user, pass)) = auth {
        req = req.basic_auth(user, Some(pass));
    }
    let resp: Value = req.send().await?.json().await?;
    let info: BlockchainInfo = serde_json::from_value(resp["result"].clone())?;
    Ok(info.blocks)
}

async fn fetch_and_classify_mempool(
    rpc: Arc<reqwest::Client>,
    args: &Args,
    auth: &Option<(String, String)>,
) -> Result<(MempoolInfo, Vec<TxClass>, f64)> {
    let payload = json!({ "jsonrpc": "2.0", "method": "getmempoolinfo", "params": [], "id": 1 });
    let mut req = rpc.post(&args.rpc_url).json(&payload);
    if let Some((user, pass)) = auth {
        req = req.basic_auth(user, Some(pass));
    }
    let resp: Value = req.send().await?.json().await?;
    let info: MempoolInfo = serde_json::from_value(resp["result"].clone())?;

    let payload = json!({ "jsonrpc": "2.0", "method": "getrawmempool", "params": [true], "id": 2 });
    let mut req = rpc.post(&args.rpc_url).json(&payload);
    if let Some((user, pass)) = auth {
        req = req.basic_auth(user, Some(pass));
    }
    let resp: Value = req.send().await?.json().await?;
    let mempool_entries: HashMap<String, Value> = serde_json::from_value(resp["result"].clone())?;

    let txids: Vec<String> = mempool_entries.keys().cloned().collect();
    let mut txs: Vec<RawTx> = vec![];
    for chunk in txids.chunks(args.batch_size) {
        let mut requests = vec![];
        for (i, txid) in chunk.iter().enumerate() {
            requests.push(json!({
                "jsonrpc": "2.0",
                "method": "getrawtransaction",
                "params": [txid, 1],
                "id": i
            }));
        }
        let mut req = rpc.post(&args.rpc_url).json(&requests);
        if let Some((user, pass)) = auth {
            req = req.basic_auth(user, Some(pass));
        }
        let responses: Vec<Value> = req.send().await?.json().await?;
        for r in responses {
            if let Some(result) = r.get("result") {
                if let Ok(tx) = serde_json::from_value::<RawTx>(result.clone()) {
                    txs.push(tx);
                }
            }
        }
    }

    let mut tx_classes: Vec<TxClass> = vec![];
    let mut total_fee_zec = 0.0;

    for tx in txs {
        let (pool_type, is_coinbase, t_zat, s_zat, o_zat, i_zat) = detect_pools(&tx);

        let transparent_value = Amount(t_zat).to_zec();
        let sapling_value = Amount(s_zat).to_zec();
        let orchard_value = Amount(o_zat).to_zec();
        let ironwood_value = Amount(i_zat).to_zec();

        // Improved Ironwood-aware flow classification
        let flow_type = if is_coinbase {
            "Coinbase (T)".to_string()
        } else if pool_type == "Transparent" {
            "Transparent".to_string()
        } else if pool_type == "Ironwood" {
            "Private (i → i)".to_string()
        } else if pool_type == "Orchard,Ironwood" || pool_type == "Ironwood,Orchard" {
            // Typical migration pattern: Orchard spend + Ironwood output
            if o_zat > 0 && i_zat < 0 {
                "Migration: O → I".to_string()
            } else if o_zat < 0 && i_zat > 0 {
                "Migration: I → O".to_string()
            } else {
                "Private (o+i)".to_string()
            }
        } else if !pool_type.contains("Transparent") {
            if pool_type == "Orchard" {
                "Private (o → o)".to_string()
            } else if pool_type == "Sapling" {
                "Private (s → s)".to_string()
            } else if pool_type.contains("Ironwood") {
                "Private (shielded+i)".to_string()
            } else {
                "Private (s+o → s+o)".to_string()
            }
        } else if tx.v_joinsplit.as_ref().map_or(false, |v| !v.is_empty()) {
            "Sprout Mixed".to_string()
        } else {
            // Mixed transparent + shielded (including Ironwood)
            match (s_zat.signum(), o_zat.signum(), i_zat.signum()) {
                (-1, 0, 0) => "Shielding: T → S".to_string(),
                (0, -1, 0) => "Shielding: T → O".to_string(),
                (0, 0, -1) => "Shielding: T → I".to_string(),
                (-1, -1, 0) => "Shielding: T → S+O".to_string(),
                (-1, 0, -1) => "Shielding: T → S+I".to_string(),
                (0, -1, -1) => "Shielding: T → O+I".to_string(),
                (-1, -1, -1) => "Shielding: T → S+O+I".to_string(),
                (1, 0, 0) => "Deshielding: S → T".to_string(),
                (0, 1, 0) => "Deshielding: O → T".to_string(),
                (0, 0, 1) => "Deshielding: I → T".to_string(),
                (1, 1, 0) => "Deshielding: S+O → T".to_string(),
                (1, 0, 1) => "Deshielding: S+I → T".to_string(),
                (0, 1, 1) => "Deshielding: O+I → T".to_string(),
                (1, 1, 1) => "Deshielding: S+O+I → T".to_string(),
                _ => {
                    if s_zat == 0 && o_zat == 0 && i_zat == 0 {
                        "Zero-net Shielded (z→z)".to_string()
                    } else {
                        format!("Complex Mixed [{}]", pool_type)
                    }
                }
            }
        };

        let entry = mempool_entries.get(&tx.txid).unwrap_or(&Value::Null);
        let vsize = entry["vsize"].as_u64().unwrap_or(tx.vsize.unwrap_or(1));
        let fee_zec = entry["fee"].as_f64().unwrap_or(0.0);
        total_fee_zec += fee_zec;
        let fee_zat = Amount::from_zec(fee_zec).0 as u64;
        let fee_rate = if vsize > 0 {
            fee_zat as f64 / vsize as f64
        } else {
            0.0
        };

        tx_classes.push(TxClass {
            txid: tx.txid.clone(),
            pool_type,
            flow_type,
            is_coinbase,
            transparent_value,
            sapling_value,
            orchard_value,
            ironwood_value,
            fee_rate,
        });
    }

    Ok((info, tx_classes, total_fee_zec))
}

fn detect_pools(tx: &RawTx) -> (String, bool, i64, i64, i64, i64) {
    let is_coinbase = tx.vin.first().map_or(false, |v| v.coinbase.is_some());
    let mut pools = vec![];

    if !tx.vin.is_empty() || !tx.vout.is_empty() {
        pools.push("Transparent".to_string());
    }
    if tx.v_joinsplit.as_ref().map_or(false, |v| !v.is_empty()) {
        pools.push("Sprout".to_string());
    }
    if tx
        .v_shielded_spend
        .as_ref()
        .map_or(false, |v| !v.is_empty())
        || tx
            .v_shielded_output
            .as_ref()
            .map_or(false, |v| !v.is_empty())
    {
        pools.push("Sapling".to_string());
    }
    if tx
        .orchard
        .as_ref()
        .and_then(|o| o.actions.as_ref())
        .map_or(false, |a| !a.is_empty())
    {
        pools.push("Orchard".to_string());
    }
    if tx
        .ironwood
        .as_ref()
        .and_then(|o| o.actions.as_ref())
        .map_or(false, |a| !a.is_empty())
    {
        pools.push("Ironwood".to_string());
    }

    let pool_type = if pools.is_empty() {
        "Unknown".to_string()
    } else {
        pools.join(",")
    };

    let t_zat: i64 = tx.vout.iter().map(|v| v.value_zat).sum();
    let s_zat = tx.value_balance_zat.unwrap_or(0);
    let o_zat = tx
        .orchard
        .as_ref()
        .and_then(|or| or.value_balance_zat)
        .unwrap_or(0);
    let i_zat = tx
        .ironwood
        .as_ref()
        .and_then(|iw| iw.value_balance_zat)
        .unwrap_or(0);

    (pool_type, is_coinbase, t_zat, s_zat, o_zat, i_zat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_for_step_and_concurrency() {
        assert!(Args::try_parse_from(["bin", "--batch-size", "0"]).is_err(), "--batch-size");
        assert!(Args::try_parse_from(["bin", "--batch-size", "1"]).is_ok(), "--batch-size");
    }
}
