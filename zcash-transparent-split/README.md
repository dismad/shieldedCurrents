# zcash-transparent-split

Classic T-address vs PQ/TU transparent supply split.

This tool sits next to `zcash-pool-supply`. It reads the total transparent
value from `valuePools` and optionally classifies outputs after NU8.

## Build

From the workspace root:

```bash
cargo build --release -p zcash-transparent-split
```

## Usage

```bash
# Tip only (fast, no classification)
./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:8232

# With NU8 height (enable classification)
./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:8232 \
  --nu8-height 4726000 \
  --from 4726000 \
  -o transparent_split.json
```

## Notes

- Pre-NU8 everything is classic.
- The PQ detector in `is_pq_output` is a stub. Update it once you have a
  real post-NU8 `getblock` verbosity 2 sample from Zebra.
- For a production dashboard you will eventually want a running accumulator
  or UTXO-set walk instead of re-scanning a range every time.
