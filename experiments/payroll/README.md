# Payroll: one proof, up to 25 people

Circuit 7 spends one note into up to 25 payments and the change, all in one asset. An unused
slot is the word 0 and carries nothing. The vault's `prepare_many` and `settle_many` use it; the
[reference](../../docs/reference.md#payroll-23-december-2026) has what a live run measured.

```sh
# The circuit, its blob, the prover, the witness checks and the fixtures (about a minute)
python3 run.py <gloam monorepo> <node_modules with circomlib 2.0.5>
# The prover the apps use in the browser (circuits 1, 3, 5, 6 and 7)
python3 browser.py <gloam monorepo>
# A live payroll on testnet with throwaway keys. It needs none of the builds above: the prover,
# the circuit and its witness generator are downloaded and checked against their SHA-256.
make -C ../.. payroll-testnet
# How far the check's cost moves from proof to proof
PROOFS=<dir of proofs for fixtures/payroll.pub> cargo test --release -p gloam-pq-verifier --test wasm payroll_cost_spread -- --ignored --nocapture
```

`run.py` fails if the monorepo's prover changed under its patches. [result.json](result.json)
pins the circuit, its blob and the 25 witness checks, 18 of which must be refused (value made or
lost, an unused slot that carries money, amounts that wrap, another asset, a wrong path).

**Why 25.** The circuit has 14,348 of the 16,384 constraints this size of proof holds. 28 people
fit too, but each person adds to the check, which already uses 95% of a transaction. 25 leaves
about 5%.

**Security.** The parameters are the two-input transfer's (circuit 6), 100.6 bits in the
prover's own model. That is not an independent review.

**Messages.** One message carries every line ([payrollMessage.ts](../../tools/client/src/payrollMessage.ts)).
Each line has its own ML-KEM-768 encapsulation; the elliptic-curve half uses one ephemeral key
for the whole message, so a reader does one Diffie-Hellman per payroll. A line's key also hashes
in the ephemeral key, the reader's key and the ciphertext, and the vault and the payment's
commitment are authenticated with it.
