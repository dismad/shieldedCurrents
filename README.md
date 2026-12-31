# Shielded Currents

A collection of Rust tools for analyzing Zcash shielded pool activity, transaction fees, supply history, and mempool data.

These tools were originally developed inside the [ZecHub wiki](https://github.com/ZecHub/zechub-wiki) and have been extracted into their own repository for easier use and maintenance.

Ironwood-ready (NU6.3). Tracks Transparent / Sapling / Orchard / Ironwood pools.

NU8-ready for post-quantum transparent (PQ / TU) split tracking.

Shared constants (network heights, amount conversions, era-step scaling) live in the internal `zcash-common` crate. The individual tools depend on it; you do not need to interact with it directly.

## Tools

| Crate | Description |
| --- | --- |
| `zcash-block-fees` | Block-level fee totals. Default path reads spent outputs from `getblock` verbosity 3. Supports `--era-aware` sampling. |
| `zcash-mempool-visualizer` | Visualize / inspect current mempool state. |
| `zcash-shielded-currents` | Inflows, outflows, and current activity across Transparent / Sapling / Orchard / Ironwood. Fee-enabled runs use `getblock` verbosity 3. Classifies PQ (`pqvin`/`pqvout`) when present. |
| `zcash-supply-history` | Historical shielded supply tracking. |
| `zcash-tx-fee` | Transaction fee analysis. |
| `zcash-transparent-split` | Classic transparent (T) vs post-quantum transparent (PQ / TU) supply series from NU8 height. Resumes from a state file by default. |
| `zcash-network-pulse` | Era-aware time series for lockbox, NSM, difficulty, and network solps. Concurrent RPC, cookie-file auth. |

## Prerequisites

- Rust (stable)
- A running [Zebra](https://github.com/ZcashFoundation/zebra) node with RPC enabled (default: `http://127.0.0.1:8232`)

Node version depends on the tool:

- `zcash-block-fees` and fee-enabled `zcash-shielded-currents` require **zebrad >= 7.0.0-rc.0**. The default fee path is `getblock` verbosity 3 (`--fee-source prevout`). A 6.x node does not return `vin.prevout` and those runs will fail.
- `zcash-mempool-visualizer`, `zcash-supply-history`, and `zcash-tx-fee` still work with Zebra **>= 6.0.0**.
- `zcash-transparent-split` works with any Zebra that returns `pqvout` / `pqvin` (NU8+).
- `zcash-network-pulse` works with any Zebra that exposes `getblock`, `getnetworksolps`, and `getaddresstxids` (Zebra 6+).
- `--fee-source legacy` keeps the old `getrawtransaction` input lookup. It runs on 6.x, and it is slower.

Most tools expect a local Zebra instance. Check the cookie location. Fork and customize as needed.

Ironwood (NU6.3) activates at height 3,428,143 (~2026-07-28). The node must be upgraded before that height.

## Fee path

`zcash-block-fees` and `zcash-shielded-currents` prefer the explicit `fee` field returned by `getblock` verbosity 3 when present (full value balance, including PQ and ZIP 233). They fall back to the prevout formula otherwise. A missing prevout or unknown fee is excluded from the total and counted, not stored as zero.

`--skip-fees` on currents stays on verbosity 2. Supply history should stay on low verbosity. Neither benefits from verbosity 3.

On zebrad 7.0.0-rc.0, blocks 3503072–3504223 match at 296269451 zat with no missing prevouts. Block-fees dropped from 4.40s to 0.62s. Currents dropped from 2.36s to 0.56s. Over 8064 blocks, block-fees dropped from 33.09s to 3.81s with a zero fee delta.

### Era-aware sampling (`zcash-block-fees`)

`zcash-block-fees` supports `--era-aware`. When set, the sampling step is scaled by era so calendar density stays roughly even:

- pre-Blossom (150 s blocks) → denser sampling
- Blossom–NU7 (75 s) → base step
- NU7+ (25 s) → coarser sampling

Heights and the scaling helper come from the shared `zcash-common` crate. Unknown fees are counted and reported, not silently zeroed.

## Transparent split (Classic T vs PQ / TU)

`zcash-transparent-split` scans from the NU8 activation height and produces a time series of classic transparent supply versus post-quantum transparent (PQ / TU) supply.

Post-NU8, PQ outputs live in dedicated `pqvout` / `pqvin` fields (not regular `vout` / `vin`). The tool:

- Sums `pqvout.valueZat` for creations
- Resolves `pqvin` spends against prior `pqvout` values (net supply)
- Subtracts net PQ from the transparent pool total for classic T
- Emits `close` dates (`MM/DD/YYYY`) from block time for dashboard use
- Fetches blocks concurrently (`--concurrency`, default 16)
- Writes a state file so later runs only scan new blocks
- Rejects zero or invalid `--step` / `--concurrency` values

### First run (testnet)

```bash
cargo build --release -p zcash-transparent-split

./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:18232 \
  --nu8-height 4726000 \
  --from 4726000 \
  --step 100 \
  --concurrency 32 \
  -o transparent_split_series.json
```

This writes both the series and `transparent_split_state.json` (last height, counters, PQ UTXO map). With concurrency 32 the first scan is about 30–40 seconds on a local node.

### Later updates

Leave `--from` off so it resumes from the state file. An explicit `--from` must be the block right after the saved height; overlapping ranges and gaps are rejected. To start over, use new `--state` and `--output` paths.

```bash
./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:18232 \
  --nu8-height 4726000 \
  -o transparent_split_series.json
```

Only new blocks are scanned. The series JSON shape is unchanged.

Output is a JSON array of points with `height`, `close`, `transparent_total_zec`, `classic_zec`, `pq_zec`, `pq_created_zec`, `pq_spent_zec`, and output/input counts.

Mainnet NU8 is not active yet. Use `--nu8-height` once the mainnet activation height is known. Keep the state file next to the series JSON.

## Network pulse (lockbox / NSM / difficulty / solps)

`zcash-network-pulse` produces four era-aware time series for the ZecHub wiki dashboards:

- `NEWlockbox.json` — lockbox, coinholders fund, fdldf (from NU6)
- `NEWnsm.json` — NSM value balance (from NU7)
- `NEWdifficulty.json` — difficulty
- `NEWsolps.json` — network solps

Sampling steps scale with block time (Blossom 150 s → 75 s, NU7 25 s) so calendar density stays even. Cookie-file auth is auto-detected (same locations as the other crates). Concurrency defaults to 16.

```bash
cargo build --release -p zcash-network-pulse
./target/release/zcash-network-pulse
# or
./target/release/zcash-network-pulse --cookie-file /var/lib/zebrad-rpc/.cookie --concurrency 32
```

## Quick Start

```bash
git clone https://github.com/dismad/shieldedCurrents.git
cd shieldedCurrents
cargo build --release
```

### Run a specific tool

```bash
cargo run -p zcash-shielded-currents --release -- --last 500
cargo run -p zcash-block-fees --release -- --last 500 --quiet
cargo run -p zcash-block-fees --release -- --era-aware --last 1000
cargo run -p zcash-mempool-visualizer --release
cargo run -p zcash-supply-history --release
cargo run -p zcash-tx-fee --release
cargo run -p zcash-transparent-split --release -- --help
cargo run -p zcash-network-pulse --release -- --help
```

Add `-- --help` after `--release` for each binary's flags.

Compare the verbosity-3 path with the old input fetches on a fixed height range:

```bash
cargo run -p zcash-block-fees --release -- --compare --from 3503072 --to 3504223 --quiet
cargo run -p zcash-shielded-currents --release -- --compare --from 3503072 --to 3504223
```

Force the old path:

```bash
cargo run -p zcash-block-fees --release -- --fee-source legacy --last 500 --quiet
cargo run -p zcash-shielded-currents --release -- --fee-source legacy --last 500
```

## Workspace Structure

```text
shieldedCurrents/
├── Cargo.toml
├── zcash-common/
├── zcash-block-fees/
├── zcash-mempool-visualizer/
├── zcash-network-pulse/
├── zcash-shielded-currents/
├── zcash-supply-history/
├── zcash-tx-fee/
└── zcash-transparent-split/
```

This is a Cargo workspace. Build or run one crate with `-p <name>`, or build the set with `cargo build --release`.

## Development

```bash
cargo check
cargo fmt
cargo test --workspace
```

The fee tests cover the status-quo formula, the verbosity-3 conversion, and the explicit v7 `fee` field. They do not need a node. `--compare` is the live check.

## License

MIT OR Apache-2.0
