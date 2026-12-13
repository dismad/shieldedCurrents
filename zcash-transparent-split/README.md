# zcash-transparent-split

Classic T-address vs PQ/TU transparent supply split.

Reads total transparent from `valuePools`. Sums `pqvout` entries (ZIP 273) from post-NU8 blocks.

## Build

```bash
cargo build --release -p zcash-transparent-split
```

## Usage

```bash
# Tip only
./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:18232

# Full scan from NU8
./target/release/zcash-transparent-split \
  --rpc-url http://127.0.0.1:18232 \
  --nu8-height 4726000 \
  --from 4726000 \
  -o transparent_split.json
```

## Notes

- PQ value currently comes from summing `pqvout` created in the scanned range.
- Does not yet subtract `pqvin` spends. For a true unspent total you will want a running accumulator or UTXO classification.
- Classic = total transparent − PQ (clamped to 0).
