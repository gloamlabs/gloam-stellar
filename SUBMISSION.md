# Gloam — private payments on Stellar

Draft entry for Stellar Hacks: Full Orbit. Duke submits the BUIDL; this file is
not evidence of registration or submission.

## Short description

Private USDC and XLM payments on Stellar testnet, with locally generated
post-quantum proofs verified by Soroban contracts.

## Problem and intended users

Public payment histories can expose a person's balances and financial activity.
Gloam is a reference implementation for developers building confidential payments:
shield funds into a vault, send privately with an encrypted recipient message,
and cash out to a Stellar address. The current deliverable is contracts and a
CLI, not a production wallet or a finished consumer application.

## What runs

The ordinary vault completes the full flow with canonical Circle testnet USDC
and XLM. Real proofs are generated locally and verified on Stellar testnet.
The client reconstructs the commitment tree from events, decrypts the recipient
message and checks final balances, nullifiers and fees. The vault has fixed
code, owner and verifiers, with no admin withdrawal entry point.

An isolated experiment combines two input notes into one payment and change.
It verifies a proof into a caller-bound, expiring receipt, then atomically
consumes both notes at settlement. Canonical testnet USDC demonstrated
0.4 + 0.3 → 0.6 payment + 0.1 change. This experiment is not the default vault
and is not integrated into a product interface.

## Client update, 17 December 2026

The client now selects notes locally and derives the proof paths from their
event indices. The default CLI uses one input. The experimental CLI explicitly
enables two. All 14 client tests, TypeScript checks and 41 Rust tests passed
on 17 December. New Stellar testnet evidence covers [XLM](testnet/vault/2026-12-17T07-53-26-358Z/manifest.json)
and [combined USDC](experiments/two-input/testnet/2026-12-17T07-52-15-966Z/manifest.json).

## Judge run and evidence

Public source: https://github.com/gloamtrade/gloam-stellar/tree/pq-verifier

Follow [How to run](README.md#how-to-run). After installing the documented tools,
`make vault-testnet` executes the full USDC demo with fresh Friendbot accounts.
No secrets or funded wallet are required. The default contract tests use real
proof fixtures and compiled WASM; they do not require live network transactions.

- [Ordinary USDC manifest](testnet/vault/2026-12-16T00-48-55-473Z/manifest.json)
  and [transaction receipts](testnet/vault/2026-12-16T00-48-55-473Z/summary.json).
- [Ordinary XLM manifest](testnet/vault/2026-12-16T00-44-38-378Z/manifest.json)
  and [transaction receipts](testnet/vault/2026-12-16T00-44-38-378Z/summary.json).
- [Atomic combining experiment](experiments/two-input/README.md),
  [USDC manifest](experiments/two-input/testnet/2026-12-16T01-37-13-162Z/manifest.json)
  and [transaction receipts](experiments/two-input/testnet/2026-12-16T01-37-13-162Z/summary.json).

Ordinary USDC vault:
`CBFWLC2ADVW5YCTUOTCKGE5PWE2UJNTNTQHZW6M7KP7MN37JLGKBBEMZ`.
Private send:
`954269ea635a8819bf89bbb2ab6c7c846d326d6ca433aaf15201178ed79c7e34`.

Experimental USDC vault:
`CAI4OWFU7BUZIPTNUABS4AXDN5BJVJXYBSBLMCYM7BQ3NLSROHWWUNVL`.
Atomic settlement:
`754f170466c9225d1a2bade4e9f88fe2cc345e9e387fb6290a91e7ce1a5f13f1`.

These are test records, not deposit destinations. Testnet resets and RPC history
retention can affect old records; the runnable demo creates fresh evidence.

## Work during the event and existing components

The Stellar repository's implementation commits begin on 14 December 2026,
after the event's 16:00 UTC opening. Work includes the Soroban verifier port and
WASM optimizations, staged proof transport, immutable vault, event-tree client,
encrypted payment flow, testnet deployments, and isolated two-input experiment.
The continuation checkpoints are `664d3a2` (ordinary vault/client), `15826ce`
(two-input experiment) and `c6d117d` (prepared verification and atomic settlement).

Gloam's original proof system, single-input circuits, prover and SDK predate this
event. They are reused, not claimed as new hackathon work. Their source is in
https://github.com/gloamtrade/gloam (including `packages/pq-prover` and the circuits);
the client pins downloaded proving artifacts by SHA-256. Dependencies and license
metadata remain in the package manifests. The two-input reproduction instructions
explicitly require that monorepo and Circom in addition to this repository.

## Validation and limits

Fresh public clone of `c6d117d`, checked on 16 December: 41 Rust tests passed,
one fixture-writing helper intentionally ignored; six client tests and TypeScript
checks passed. The same clean clone then completed a fresh live USDC run:
[manifest](testnet/vault/2026-12-16T10-23-54-309Z/manifest.json) and
[receipts](testnet/vault/2026-12-16T10-23-54-309Z/summary.json). Shield, private send,
recipient decryption, both cash-outs, fee collection and the final empty-vault
assertion passed. Earlier experiment validation covers 19 witness cases, compiled
verifier checks and ten compiled vault tests; see its README for reproduction.

Testnet only, with no external security or cryptographic review. Production key
management, archival recovery, TTL maintenance, full application integration and
broader live resource testing remain. The prepared experiment's largest recorded
transaction uses 366,988,160 of 400,000,000 instructions (8.3% headroom).
Post-quantum refers to the proof system; Stellar transaction signing and the
network are not being claimed as post-quantum. Deposits, withdrawals and network
metadata remain visible; this is not a claim of anonymity against all observers.

## Submission checklist

- Public source, testnet contracts/transactions and judge run instructions: included.
- Confirm team/profile details and eligibility, then register and submit on DoraHacks.
- Optional: record a short real CLI demo showing shield → send → cash out and the
  successful receipts. A video is optional under the event rules.
- Deadline: 29 December 2026, 20:00 UTC (21:00 Lagos).

Official event: https://dorahacks.io/hackathon/stellar-hacks-full-orbit/detail
Rules: https://dorahacks.io/hackathon/stellar-hacks-full-orbit/rules
