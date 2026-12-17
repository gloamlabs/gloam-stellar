# Rehearse Stellar testnet storage restoration

This diagnostic runs the deployed testnet Wasm in the protocol 30 Soroban host.
It uses public contract state and needs no signing keys. It sends no transactions
and leaves the public network unchanged.

## Reproduce

Start in `tools/client` with Node 24 and a recent stable Rust toolchain.
Use a quiet period with some settled payments and cash-outs in the pinned vault.
Keep the files together in a private temporary directory.

```sh
set -eu
work=$(mktemp -d)
npm ci --ignore-scripts
node src/history-lifetime.ts > "$work/inventory.json"
node src/archive-snapshot.ts "$work/inventory.json" > "$work/snapshot.json"
cd ../archive-rehearsal
cargo run --locked -- "$work/snapshot.json"
```

An inventory exit code of 2 means the daily renewal job needs attention.
Inspect its output first. The capture requires live entries. If the vault changes
while fetching pages or the RPC misses an entry, repeat the capture from a fresh
inventory. The reported ledger is the last entry batch height. RPC reads are not
an atomic ledger export.

## What the assertions cover

1. Read the recorded XDR with the deployed vault and verifier code. Compare every
   history page, asset read and verifier readiness result with testnet simulation.
   Verify the current root in the tree and each commitment and spent marker.
   Older roots may have expired from the rolling window. No live entry should require a write.
2. Delete one journal record locally. Exactly one page must fail. Then expire that
   record instead. The host must request one restoration and zero on a second pass.
3. Advance the local ledger past the longest TTL. The recording host identifies
   the archived read-write footprint. The harness stages the saved values and
   protocol minimum TTL for the enforcing host, as Core would during restoration.
   Apply a batch only when the returned bytes, restored values and TTLs agree.
4. Require complete inventory coverage and zero restoration writes on the final pass.

This tests the contract and host side of [state archival](https://developers.stellar.org/docs/learn/fundamentals/contract-development/storage/state-archival).
It does not test Core's archive lookup, fee payment or inclusion of a restoration
transaction on a network. A snapshot cannot restore a reset testnet. If an entry
actually archives, follow the [operator instructions](../../experiments/two-input/README.md)
and recheck the inventory and both clients after confirmation.
