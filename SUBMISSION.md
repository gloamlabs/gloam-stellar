# Gloam: private payroll on Stellar

Entry for Stellar Hacks: Full Orbit.

**In one line.** Pay a whole team in USDC with one proof, and the public ledger shows no names and no amounts.

**Run it.** `make payroll-testnet` ([setup](README.md#how-to-run)). It needs no key or wallet, and
pays 25 people on testnet in about 25 seconds after the build.

**Network.** Stellar testnet.

## Against the four questions

**Working product.** The command above runs the whole thing with real proofs and testnet USDC, and stops
with an error if any step fails. [Contract IDs and transactions](README.md#see-it-on-testnet) from
the last run are in the README. During a run it also checks that a changed message is refused, that
checking a proof pays nobody, that a payroll cannot settle twice, and that each person opens
only their own line.

**Innovation.** One proof covers 25 payments, so a payroll is one settlement and not 25. The proofs are
hash-based, need no trusted setup and are checked in full inside a Soroban contract. Fitting that
under the 400M instruction limit is most of the work in this repository, and
[the reference](docs/reference.md#how-it-fits) explains how.

**Market fit.** Companies already pay people in stablecoins, and a public ledger shows every salary. This is
for the person who runs that payroll. They fund a private balance and pay the whole list in one go. Their
team can cash out on Stellar, or to another chain through Circle's CCTP.

**Code quality.** `make test` runs the contracts on real proofs, including forged, swapped, replayed and
wrong-length ones. The contracts have no admin withdrawal and no upgrade. Prover files are pinned by hash.

## Built during the event

The first commit here is from 14 December 2026. Gloam's proof system, prover, deposit and cash out circuits
and SDK existed before, in [gloamlabs/gloam](https://github.com/gloamlabs/gloam). The README lists
[what is new and what is not](README.md#what-is-new-here-and-what-is-not).

## Not finished

No outside review, no mainnet deployment, and the app's Stellar screens are not public yet. The full list is in
[What is not done](README.md#what-is-not-done).
