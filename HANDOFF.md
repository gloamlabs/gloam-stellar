# Stellar continuation checkpoint

16 December 2026. Default local branch: `vault`; push destination: `origin pq-verifier`.

The ordinary vault/client checkpoint is commit `664d3a2`.

The ordinary single-input vault/client continuation is complete and exercised
with XLM and canonical Circle testnet USDC. See README and `testnet/vault/` for
confirmed transactions and balance assertions. Owner-transfer entry points were
removed to match the immutable-owner design. Owner, code and verifiers cannot be
replaced. This remains a testnet prototype with no external review.

New validation:

- `make test`: 41 Rust tests pass; one fixture-writing helper intentionally ignored.
- In `tools/client`, `npm test`: six tests pass, including encrypted memo binding
  and malformed decrypted notes. `npm run typecheck` passes.
- The two-input experiment: 19 witness cases, compiled verifier checks and ten
  compiled vault tests pass. The complete XLM combining run also passed on testnet.

The experiment lives in `experiments/two-input`, not the default contract build.
Its Python runners copy and patch source into ignored `build/`. They never edit
the supplied monorepo or default contract source. Use the documented commands in
that directory's README. The network CLI is an explicit separate command that
uses fresh Friendbot accounts and discards its keys and temporary witness files.

The latest two-input path splits verification from atomic settlement using a
caller-bound, statement-bound one-day receipt. A real canonical testnet USDC run
completed: `experiments/two-input/testnet/2026-12-16T01-37-13-162Z/`.
Prepare used 366,988,160 declared instructions (8.3% headroom); settlement used
24,391,475. Both nullifiers are spent together, and receipt consumption rolls
back on failure. Ten compiled vault tests pass, including max-memo carry-boundary
metering through index 524,287, expired/mismatched receipt, intervening spend,
wrong auth, bad proof, staged-proof hijacking and forced rollback. Default
contracts and existing deployments are unchanged. Keep the ordinary one-input
path. General app/SDK integration, archival recovery, wider live budget coverage
and external review remain outstanding.

The phone's current-vault workaround is a separate job: split a payment across
several independent notes, preserve part metadata, and persist/reconcile the run
across app restarts. Merely looping the current send function is insufficient.

## Submission readiness check, 16 December

Codex cloned public `origin/pq-verifier` at `c6d117d` into a fresh temporary
folder. `make test` passed 41 Rust tests with one fixture helper ignored;
`npm ci`, six client tests and typecheck passed on Node 24.11.1, Rust 1.97.1,
Stellar CLI 30.0.1. A fresh CLI USDC testnet run completed all assertions, including
both cash-outs and empty vault; public records are in
`testnet/vault/2026-12-16T10-23-54-309Z/`. No user secrets or wallet were used.
The previous two-input settlement also returned SUCCESS from live testnet RPC.

README now has prerequisites and a one-command demo. `SUBMISSION.md` contains
the draft entry, judge evidence, inherited-work disclosure and remaining limits.
The official Full Orbit rules require public code, verifiable Stellar execution
and reproducibility; a video is optional. Deadline: 29 December, 20:00 UTC.
Technical evidence is ready; Duke still needs to register/submit the BUIDL and
confirm team/eligibility details. No submission or social post was sent.

## 17 December 2026, client planning

Both CLIs now use tools/client/src/payment.ts. The default stays single-input.
Use allowTwo only with the experimental vault. Local selection requires the
caller to supply unavailable nullifiers. The fresh test accounts start with
none. In a wallet, reserve notes across retries and reconcile ambiguous sends
before releasing them. A zero remainder produces a padding commitment only.

Node 24 typecheck and 14 tests passed. The Rust suite passed 41 tests with the
fixture helper ignored. Local proving and verification covered one and two
inputs with positive and zero change. The two-input proof used indices 1 and 3.
No live exact-payment run was attempted.

Fresh testnet runs with disposable accounts completed, including both cash-outs
and an empty vault. See testnet/vault/2026-12-17T07-53-26-358Z/ for
single-input XLM and experiments/two-input/testnet/2026-12-17T07-52-15-966Z/
for USDC. The pair used 366,889,668 instructions for prepare and 24,390,125
for settlement. No contract or verifier changes. Next work is receipt
expiry and recovery, durable spent and reserved state, event indexing and UI.
The hackathon submission and production release are still separate tasks.

## 17 December 2026, prepared receipt status

The experimental client writes receipt.json before sending prepare2 or settle2.
See experiments/two-input/README.md for the read-only check. The prior USDC run's
hashes were reconstructed from its summary and checked against live testnet RPC.
The matching settlement was confirmed in ledger 6294080. The write-before-send
path was exercised locally with a failed disk write and a dropped network reply.
No new live transfers were needed for these checks. Typecheck and 19 client
tests passed. The next task is durable note reservations and event reconciliation
for uncertain outcomes beyond RPC retention. Do not auto-retry on a missing hash.

## 17 December 2026, testnet history and local reservations

The two CLIs now share a reader for ordinary and combined payments, spends
and memo events. Replayed the 07:52 USDC and 07:53 XLM runs against testnet
without broadcasting. Both roots and all seven spent nullifiers matched the
contracts. Each history had one memo. The Node planner wrapper reserves inputs
before proving when using the same local SQLite file. Typecheck and 23 client
tests passed, including a memo across pages and reopening the reservation file.

Next, handle interrupted payments with a durable encrypted wallet and a safe
release path for conclusively failed submissions. Never infer payment success
from a spent input alone. The current full replay requires deployment history.
The CLI is separate from browser and mobile integration. No changes to contracts.

## 17 December 2026, sealed sender change on testnet

Both testnet demos seal change to a separate sender receive key before staging.
They reopen it, compare the ordered nullifiers and both commitments in the same
vault event, verify the memo digest and root, then cash out the restored note.
The final scan excludes spent change. Typecheck and 27 client tests passed.

Fresh disposable runs completed with empty vaults:
- Single XLM input in testnet/vault/2026-12-17T08-42-57-189Z/
- Prepared USDC pair in experiments/two-input/testnet/2026-12-17T08-42-57-199Z/
  The separate receipt checker confirmed settlement in ledger 6294691.

The CLI does not retain its disposable receive keys across exit. For the app,
use a recoverable wallet key and durable payment records, test interrupted
submissions across restarts, add retained history and TTL monitoring, and
connect wallet signing and proof generation on desktop and mobile testnet.
Do not release a reservation just because a receipt or an event is missing.
No production deployment or audit. Two inputs still require the experimental vault.

## 17 December 2026, vault hardening for mainnet (branch `vault-hardening`)

Three fixes from the 17 December review, on a branch from `pq-verifier` e265123,
for a PR into `pq-verifier`. See README "Hardening for mainnet".

- The transfer proof binds the payment message: circuit 5 (`circuits/`), and
  circuit 6 for the two-input statement. The vault computes the memo word from
  the message it posts. The constructor now requires a circuit 5 verifier.
- Recent roots: the last 256, inside the tree entry. No per-root keys, so a
  call simulated before another insert lands still applies. The client
  re-simulates and resends only the final call on a resource or footprint failure.
- Prepared two-input receipts live the day they record. `vault.py --mainnet`
  builds without the direct `transfer2`.

Checks: `make test` passes 48 Rust tests (one fixture helper ignored);
`npm test` 32 and typecheck in `tools/client`; two-input `vault.py` 15 tests,
`vault.py --mainnet` 9. Ports of the new regression tests fail on e265123.
Fresh testnet runs completed: one input in testnet/vault/2026-12-17T14-52-12-041Z/,
two inputs in experiments/two-input/testnet/2026-12-17T14-45-41-002Z/.

The app testnet deployment at ledger 6300168 uses the hardened two-input
build and the memo-bound verifiers from the recorded testnet experiment.
Deployment and code hashes are in experiments/two-input/previous-testnet.json (app-testnet.json until 20 December).
The previous instance remains in legacy-testnet.json for withdrawal and recovery.
The scheduled inventory inspects both, using STELLAR_LEGACY=1 for the previous
instance only. Only that version stores individual Root entries.
