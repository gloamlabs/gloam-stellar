# Two-input payment experiment

This evaluates a new statement: spend two notes of the same asset into a payment
and change. It does not modify existing deployments or the default vault build.
A separate prototype completed a real Stellar testnet run on 16 December 2026.
It has had no external review and is not a production feature.

Since 17 December the statement binds its payment message (circuit 6, below).
The earlier testnet runs and the app vault listed here used the first statement,
circuit 4, which did not; they are kept as records. The prepared XLM run of
[17 December, 14:45 UTC](testnet/2026-12-17T14-45-41-002Z/summary.json) used
circuit 6 and the hardened vault: prepare declared 368,148,869 instructions
(8.0% headroom) and settlement 25,033,764. Before preparing, it checked on the
network that the staged proof with another message is refused.

## Result

The prepared path completed a canonical Circle testnet USDC run on 16 December:
0.4 + 0.3 USDC became one 0.6 USDC payment and 0.1 USDC change. Both outputs were
cashed out, 0.0035 USDC fees collected and the vault checked empty. The recipient
decrypted its memo, event roots matched the contract, and replay was refused.

| Invocation | Envelope bytes | Declared instructions |
| --- | ---: | ---: |
| Prepare the verified statement | 124,344 | 366,988,160 |
| Settle both inputs atomically | 3,852 | 24,391,475 |

The largest transaction uses 91.7% of the live 400M instruction limit, leaving
**8.3% CPU headroom**. This is one live proof and insertion position, not a
production resource guarantee. The complete records include all staging,
deployment, cash-out and fee transactions.

- [USDC manifest](testnet/2026-12-16T01-37-13-162Z/manifest.json)
- [Every USDC-run transaction and fee](testnet/2026-12-16T01-37-13-162Z/summary.json)
- [Local measurements, circuit digest, compiler versions and limit snapshot](result.json)
- [Earlier direct XLM run](testnet/2026-12-16T01-20-52-078Z/summary.json):
  4 + 3 XLM into 6 + 1, 390,727,226 instructions, just 2.3% headroom.

`prepare2` verifies the staged proof and writes a one-day temporary receipt.
The receipt's lifetime is extended to the deadline it records, so it lasts the
whole day on any network; before 17 December it lasted only the network minimum
(720 ledgers, about an hour, on testnet). It spends neither input and appends no
output. The receipt is scoped to this contract and caller, and hashes all five
call inputs plus the exact memo hash. The proof itself binds the memo word, so a
proof copied from the ledger cannot be prepared or settled with another message.
`settle2` authorizes that statement, checks the receipt deadline, rechecks both
nullifiers, root and output commitments, then removes the receipt and writes both
spent flags and both outputs in one transaction. Failure rolls back everything,
including receipt consumption. Another spend between preparation and settlement
makes the entire settlement fail. Receipt expiry requires preparing again; it
never locks money. The original `transfer2` path remains for comparison on
testnet, behind the `direct-transfer2` feature. `python3 vault.py --mainnet`
builds without it: at the expensive carry boundary it uses 95.8% of the
instruction limit on the test host, and more on the network.

Local compiled-WASM stress fixtures vary insertion indices through 524,287 and
use the maximum 8,192-byte memo. These deliberately vary the synthetic frontier's
index, not a reconstructed deposit history. Preparation costs 341,795,702 host
instructions; settlement ranges from 23,619,267 to 43,203,008. The direct path
reaches 383,209,510 host instructions at the expensive carry boundary; live
resource declarations are higher, so relying on the direct path is unsafe.
(Circuit 4 measured 340,416,053, 23,292,426 to 42,876,167 and 382,056,979.)

21 witness cases and the compiled verifier checks pass, including two randomized
proofs, every public input, tampering and noncanonical values. Fifteen compiled
vault tests (nine in the mainnet build) cover direct and prepared settlement,
replay, either input already spent, invalid proof/root, a root no longer among
the last 256, duplicate input, staged-proof hijacking, caller and complete
statement authorization, all public-input/memo substitutions, a copied proof
with another message, receipt lifetime and expiry, the mainnet build's missing
`transfer2`, and rollback after forced tree failure. A failed prepare creates no
receipt and restores the staged parts. A failed settle restores its receipt and
both inputs.

The proof parameters and circuit are unchanged from the original balanced
experiment. Using the existing blocked field evaluator for BG saved less than
1M instructions. A wider-matrix trial made proofs about 399 KB and did not improve
staged cost; it is not the selected configuration. The material headroom gain is
separating verification from the atomic state transition.

Public inputs are `[root, nullifier0, nullifier1, payment, change, memo]`, where
`memo` is Keccak-256 of the exact message bytes with the top three bits cleared
(the same word as the one-input transfer's). The vault takes the first five as
call arguments and computes the sixth from the message. Both input
notes must have a valid depth-20 membership path under that root. Their nullifiers
must differ. Input amounts and the payment must be positive; change may be zero.
Every amount fits 127 bits, and the two input amounts must equal payment plus
change. Secrets must be nonzero, and the output commitments must differ.

The experiment uses a separate circuit id, 6, and pins its generated blob in an
isolated copy of the Soroban verifier. Id 4 was the first statement, without the
message; a new id keeps a verifier for it from passing the vault's check. It doubles the witness and constraint
capacity to 16,384, keeps 256-column commitment rows, 85 queries and 20 grinding
bits, and reports the existing prover's soundness calculation. That calculation
is not an independent cryptographic review.

## Checking an interrupted payment

The prepared testnet CLI saves the signed transaction's hash before each
broadcast of `prepare2` and `settle2`. A failed journal write stops the send.
The file contains the testnet payer, vault and hashes. It contains no keys,
proofs or note secrets. Keep the file private for real users because these
identifiers link the two operations.

From the repository root, check a run without a signer. The example uses the
17 December USDC hashes reconstructed from the existing public transaction log.

```sh
node tools/client/src/check-receipt.ts experiments/two-input/testnet/2026-12-17T07-52-15-966Z
```

The command reads the testnet RPC. Only `settled` exits successfully. It
checks the transaction hashes, caller, contract, method, ordered inputs, both
outputs, exact memo and receipt window. The last valid ledger is the prepare
ledger plus 17,280. An already confirmed settlement stays confirmed after that
window. A preparation alone cannot confirm a payment or guarantee it can still
settle. Missing transactions, including those outside RPC history, remain
unknown. Keep notes reserved pending reconciliation. The command never submits
transactions, releases reservations or restores discarded test account keys.

## Reproduce

Requires Circom, Rust, Stellar CLI, Python 3 and Node 24, plus the existing
Stellar client dependencies (`npm ci` in `tools/client`). The Gloam monorepo
supplies the prover source; a node_modules directory supplies circomlib.

```sh
python3 run.py /path/to/gloam /path/to/node_modules
python3 vault.py
# From the repository root, explicit network execution with fresh Friendbot keys:
node tools/client/src/experiment-two-input.ts testnet usdc
# XLM instead: testnet xlm; the earlier direct method: testnet xlm --direct
```

The runner copies source into ignored `build/`, compiles the circuit, exercises
valid and invalid witnesses, checks that the blob encodes the R1CS exactly,
creates two real randomized proofs, verifies them with the native prover, then
measures the compiled verifier WASM under Soroban's metered test host. It checks
binding of all five public inputs and rejects tampered proofs and noncanonical
public inputs. Generated results are in `build/result.json`; `result.json` keeps
them with the vault measurements, and the circuit 4 figures under
`previous_statement`.

The nested component grouping change only affects the row/column layout. Use
`--raw-layout` as the third argument to measure the upstream layout unchanged.
The exact blob-versus-R1CS check is mandatory for either layout.

`vault.py` used to copy the default vault into the ignored experiment workspace and add
the separately pinned verifier and `prepare2`, `settle2` entry points (and
`transfer2` unless `--mainnet`). Since 19 December that code is `contracts/gloam-vault`
itself (see [the reference](../../docs/reference.md#mainnet-build-19-december-2026)); `vault.py` now builds it and runs these
tests. It keeps the existing one-input path, which
uses the memo-bound transfer (circuit 5, `fixtures/transfer_memo.pqc`). Its host tests explicitly seed a synthetic starting tree; the
network CLI instead makes real token deposits. Neither script edits the default
contract source. The CLI scans the new `Combined` event and encrypted memos,
checks the resulting roots and balances, and removes its temporary witness files.

Experimental verifier and vault retention target 1,000,000 ledgers, with a
500,000-ledger refresh threshold. An initial deployment attempt with the original
3,000,000-ledger verifier target exceeded the SDK transaction fee field's uint32
maximum; its failed manifest is retained. No notes had been deposited in that
attempt. Shorter retention changes rent and maintenance needs, not proof checks.

The host benchmark disables resource enforcement so an oversized experiment can
still be measured. `staged_cpu_fits` is a comparison with the recorded 400M CPU
limit, not a successful network transaction. Transaction envelopes, the vault's
own checks/tree writes, storage limits and live network simulation must also fit.

## Testnet app deployment

`previous-testnet.json` pins the 17 December app vault, deployed at ledger 6300168, now withdrawal only in the app. `december-testnet.json` pins the one of 19 to 23 December, and `app-testnet.json` the current one (the mainnet build with payroll, see [the reference](../../docs/reference.md#payroll-23-december-2026)).
Only this build writes a persistent history alongside successful deposits,
payments (one or two inputs) and withdrawals. It retains the existing public
event fields, including the encrypted memo. No private opening is recorded.
The list head and count are instance fields. Each immutable row is keyed by
a tagged commitment or withdrawal nullifier fixed before simulation. A numeric
slot raced against unrelated writes on a discarded test vault. The linked
layout avoids that slot race. Other contract state can still change between
simulation and broadcast.

Call `history` with 32 zero bytes, then with the returned cursor until zero.
Each result contains total count, tree root, at most eight records newest
first and the next cursor. Restart a read if count or root changed. Check
indices, spent nullifiers and intermediate roots in chronological order.
Clients reconstruct activity with a vault-specific backup. A network reset
requires a fresh deployment. Persistent entries can be archived.

### Testnet maintenance

[Stellar testnet storage renewal](../../.github/workflows/stellar-testnet-renewal.yml)
runs daily at 04:23 UTC on the default branch `pq-verifier`. Use Run workflow
in GitHub Actions for an extra check. It needs only read access. A fresh
Friendbot signer is created in memory only if entries need extending.
The workflow checks a second inventory after renewal, retries up to twice
and fails visibly if verification cannot complete. Check Actions after
inactivity, network resets or changes to the default branch.

From `tools/client`, run `node src/history-lifetime.ts` for a read-only JSON
inventory. Exit 2 flags low or missing entries. Save the inventory before
expiry. The scheduled `--auto-testnet` option renews only live entries below
500,000 remaining ledgers to 1,000,000. The manual `--renew-testnet` option
tops up all live entries below the target. Both print the pre-renewal inventory
and check each batch after settlement. Each batch uses at most 5 test XLM.
Large code and verifier entries are processed separately.

Coverage includes the app vault, tree with recent roots, assets, commitment and spend
markers, activity records and all four verifiers with their code and blob
parts. The inventory excludes temporary staging data, prepared receipts,
governance proposals and external token contracts. A changed deployment
requires updated pins. Treat an archived entry or reset as an incident.
Automatic renewal cannot undo a reset.

The first two [renewal](https://stellar.expert/explorer/testnet/tx/f98597cead6fae387e59514ec1fe863a3fde48dc59728eea78bdcdd64d26a888)
[batches](https://stellar.expert/explorer/testnet/tx/f8333bf14d9cb7189088467758aed30d5c2c1d730c3333e22a62cf563bb65a00)
confirmed 17 entries across ledgers 6297771 and 6297772. To extend a single
data entry with the Stellar CLI and a dedicated test signer, run

```sh
stellar contract extend --network testnet --source-account "$TEST_SIGNER" --id "$VAULT" --key-xdr "$KEY_XDR" --durability persistent --ledgers-to-extend 1000000
```

Use the instance or code options for those rows. See the [Stellar restoration guide](https://developers.stellar.org/docs/tools/cli/cookbook/restore-contract-storage)
if archived. A simulation alone does not extend lifetime.

After the standard build and `circuits/build.py`, `python3 browser.py` builds
one prover WASM for shield, unshield, the memo-bound transfer (5) and this
statement (6), and prints SHA-256 pins for the browser and phone. It writes new
file names (`pq/stellar-memo-prover.wasm`, `pq/transfer_memo.pqc`,
`transfer_memo.wasm`, `pq/transfer2_memo.pqc`, `transfer2_memo.wasm`) because
browsers cache the old ones. The app vault uses both new verifiers. The
withdrawal-only view uses the previous `legacy-testnet.json` deployment.
The renewal workflow checks both and derives standalone root entries only
for the previous vault. Use `STELLAR_LEGACY=1` for its inventory.

To reproduce the app deployment with fresh disposable test accounts, run
`node src/deploy-app-testnet.ts testnet /path/to/gloam_vault.wasm /tmp/new-manifest.json`
from tools/client. This creates another testnet instance and requires the
pinned code and verifier contracts from the recorded experiment to be live.
The testnet apps use
`prepare2` followed by `settle2`. The standard SDK remains separate.
On the previous deployment the app round trips
settled [XLM](https://stellar.expert/explorer/testnet/tx/a6ed30c1bf098df78516e64eee27394c4f7249acbf0389c571f0b95cee076906)
and [USDC](https://stellar.expert/explorer/testnet/tx/1ed404c7fa0608085dfa005cdadee78353c33598a05db30bacef3042b96fcf26)
from two deposits with recipient and change withdrawals.

## Remaining product work

A production version needs wider resource coverage, a stable reviewed circuit/verifier
and vault interface, general client/SDK support for two-input planning and the
new event, recovery/indexing support, and external review. The testnet UI is gated. Existing immutable deployments are unchanged.

Tests establish the listed behavior for the examined cases, not a security proof
or production readiness. Both XLM (direct) and USDC (prepared) combining have run on testnet. The full
carry-boundary sweep was local host metering, not a sweep of network states.
