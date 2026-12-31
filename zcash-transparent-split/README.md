# zcash-transparent-split

Classic T vs PQ transparent supply split with net spends and time series.

## Build

```bash
cargo build --release -p zcash-transparent-split
```

## Usage

```bash
# Mainnet series every 100 blocks from NU8 (default)
./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:8232 \
  --step 100 \
  -o transparent_split_series.json

# Testnet
./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:18232 \
  --network testnet \
  --step 100 \
  -o transparent_split_testnet.json
```

`--network` is `mainnet` (default) or `testnet`.  
NU8 heights are hardcoded: mainnet `3685000`, testnet `4726000`.  
Use `--nu8-height` only to override (rare).

Progress is saved to `transparent_split_state.json` (`--state`). Later runs resume after the saved height when `--from` is omitted. An explicit `--from` that overlaps or skips past saved state is rejected. Use separate `--state` and `--output` paths per network.

## Output

JSON array of points:

```json
[
  {
    "height": 3685000,
    "transparent_total_zec": ...,
    "classic_zec": ...,
    "pq_zec": ...,
    "pq_created_zec": ...,
    "pq_spent_zec": ...,
    "pq_outputs_seen": ...,
    "pq_inputs_seen": ...
  }
]
```

`pq_zec` is net (created − spent, clamped ≥ 0).  
`classic_zec` = transparent total − pq_zec.

Suitable for direct ingestion into the ZecHub dashboard time series.
