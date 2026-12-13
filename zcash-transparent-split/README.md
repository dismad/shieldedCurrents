# zcash-transparent-split

Classic T vs PQ transparent supply split with net spends and time series.

## Build

```bash
cargo build --release -p zcash-transparent-split
```

## Usage

```bash
# Series every 100 blocks from NU8
./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:18232 \
  --nu8-height 4726000 \
  --from 4726000 \
  --step 100 \
  -o transparent_split_series.json
```

## Output

JSON array of points:

```json
[
  {
    "height": 4726000,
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
