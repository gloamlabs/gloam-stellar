# Gloam on Stellar

Entry for Stellar Hacks: Full Orbit.

**In one line.** A private USDC balance on Stellar: pay a person, a team or an agent, and the public ledger
does not show who paid, who was paid or how much.

**Run it.** `make demo` ([setup](README.md#how-to-run)). It needs no key or wallet. In about seven minutes it
makes a private payment, pays 25 people with one proof, and cashes out to another network and back.

**Network.** Stellar testnet.

## Against the four questions

**Working product.** The command above does all of it with real proofs and testnet USDC, and stops with an
error if any step fails. [Contract IDs and transactions](README.md#see-it-on-testnet) are in the README. Claim
links, payment requests, proofs of funds, and an AI agent paying through the MCP server
[each have a run of their own](README.md#the-app-links-proofs-and-agents).

**Innovation.** The proofs are hash-based, need no trusted setup and are checked in full inside a Soroban
contract. One proof can cover 25 payments. Fitting that under the 400M instruction limit is
most of the work in this repository, and [the reference](docs/reference.md#how-it-fits) explains how. A cash out to
another network goes through an address that can only burn USDC to the one destination it was made for.

**Market fit.** People already get paid, pay teams and run agents in stablecoins, on ledgers where anyone can
read all of it. Gloam gives them one private balance for those payments. They can still prove a payment or
a balance to the person who needs to see it.

**Code quality.** `make test` runs the contracts on real proofs, including forged, swapped, replayed and
wrong-length ones. The contracts have no admin withdrawal and no upgrade. Prover files are pinned by hash.

## Built during the event

The first commit here is from 14 December 2026, and every Stellar part of
[gloamlabs/gloam](https://github.com/gloamlabs/gloam) came after it. Gloam's proof system, prover, deposit and cash out
circuits, app and SDK existed before on other chains. The README lists
[what is new and what is not](README.md#what-is-new-here-and-what-is-not).

## Not finished

No outside review, no mainnet deployment, and the app's Stellar screens are not public yet. The full list is in
[What is not done](README.md#what-is-not-done).
