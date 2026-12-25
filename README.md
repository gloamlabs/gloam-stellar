# Gloam on Stellar

Private payroll in USDC. One proof pays up to 25 people at once, and the public ledger shows
only that a payroll ran and how many payments it had. It does not show who paid, who was paid
or how much.

Status: a working prototype on Stellar testnet. No outside review yet, and nothing on mainnet.
MIT licensed.

## Who it is for

A company, DAO or agency that pays people in stablecoins. On a public ledger every salary can
be read by coworkers, competitors and anyone who knows one address. Here the team funds a
private balance once, then pays everyone from it in one go. Each person opens their own line
and nobody else's, and can cash out to any Stellar address that holds USDC.

## How to run

You need Git, Make, Node.js 24, Rust (with rustup) and the Stellar CLI 30. No API key, no
wallet, no `.env` file.

```sh
rustup target add wasm32v1-none
git clone https://github.com/gloamlabs/gloam-stellar.git
cd gloam-stellar
make payroll-testnet
```

That one command builds the contracts, makes throwaway testnet accounts, buys 1 testnet USDC,
deploys a new vault and pays 25 people with one real proof. The build takes a few minutes the
first time. The payroll itself takes about 25 seconds. It ends like this:

```
25 people paid at once: https://stellar.expert/explorer/testnet/tx/20790739…
The ledger has 25 payments and no name or amount. Each person opened only their own line:
  person 1: 0.03 USDC
  person 2: 0.0301 USDC
  person 3: 0.0302 USDC
Person 25 cashed out 0.0324 USDC, less the 0.5% fee: https://stellar.expert/explorer/testnet/tx/87baa328…
```

These are real transactions and nothing is mocked. A failure at any step stops the run with an
error. If the testnet USDC market is empty, run the same payroll in XLM with
`node tools/client/src/experiment-payroll.ts testnet xlm`.

| Command | What it does |
| --- | --- |
| `make payroll-testnet` | The payroll above |
| `make vault-testnet` | One private payment in USDC: deposit, send, take back, cash out, about 3 minutes |
| `make test` | All contract and verifier tests on real proofs |
| `make client-test` | The client's tests |

`node tools/client/src/experiment-payroll.ts testnet usdc 5` pays 5 people instead of 25.

## See it on testnet

From the run of 25 December 2026 ([manifest](experiments/payroll/testnet/2026-12-25T19-53-48-462Z/manifest.json),
[every transaction with its cost](experiments/payroll/testnet/2026-12-25T19-53-48-462Z/summary.json)):

| What | Where |
| --- | --- |
| Vault | [`CDRRW76U7FWVCEEB53UU5S32LCEU3QDQINVDBQDL3C2DPMQFILBEY2GP`](https://stellar.expert/explorer/testnet/contract/CDRRW76U7FWVCEEB53UU5S32LCEU3QDQINVDBQDL3C2DPMQFILBEY2GP) |
| Payroll verifier | [`CCZOURUDARZZGI4ZYQZ34TDJMP6Y3LJ4VJ5QCIXNQUOWAT7FPLVWTJUN`](https://stellar.expert/explorer/testnet/contract/CCZOURUDARZZGI4ZYQZ34TDJMP6Y3LJ4VJ5QCIXNQUOWAT7FPLVWTJUN) |
| The proof is checked | [`d58186a37ca8fb77a22762dc1ba0b04e3507d281a4cf6d25839c29fc96333c8f`](https://stellar.expert/explorer/testnet/tx/d58186a37ca8fb77a22762dc1ba0b04e3507d281a4cf6d25839c29fc96333c8f) |
| 25 people are paid | [`20790739e36d97af2fc432bf3929fd1febdc64ffcda88f92834b9c0fc15c47b0`](https://stellar.expert/explorer/testnet/tx/20790739e36d97af2fc432bf3929fd1febdc64ffcda88f92834b9c0fc15c47b0) |
| One person cashes out | [`87baa328232f2ff92bb7af2cec9549520246377ab309a6b75edccf6d2845c9f6`](https://stellar.expert/explorer/testnet/tx/87baa328232f2ff92bb7af2cec9549520246377ab309a6b75edccf6d2845c9f6) |

Those vaults are test records. Do not send money to them.

## How a payroll works

1. **Fund.** The team deposits USDC into the vault. The deposit is public. The balance it
   becomes is a note only the team can spend.
2. **Prove.** The payer's own machine makes one proof, in about a second: this note exists, it has
   not been spent, and it splits into these 25 payments and the change with nothing made or lost.
3. **Check.** The proof is too big for one Stellar transaction (about 237 KB, the limit is
   132 KB), so it goes in parts. `prepare_many` joins them and checks the proof. This pays nobody.
4. **Settle.** `settle_many` spends the note and adds all 25 payments in one transaction.
   Everyone is paid, or nobody is.
5. **Open.** Each line is encrypted to one person. They find theirs by scanning the vault's own
   records, so they do not depend on a Gloam server.
6. **Cash out.** To any Stellar address that holds USDC, or to another chain through Circle's CCTP.

The proofs are post-quantum: hash-based, with no trusted setup. The vault checks them inside a
Soroban contract, and a 25-person payroll fits the network's 400M instruction limit with about 5%
to spare. (The network asks a transaction to declare more than it will use, so the records show close to 400M.) The payment messages use ML-KEM-768 together with P-256.

The vault has no admin withdrawal, no code upgrade and no way to swap a verifier. The owner can
list assets and change limits and fees (at most 1%), after a three-day wait for anything that
loosens them.

## What is new here, and what is not

Everything in this repository was built since 14 December 2026, the day submissions opened. The
commit history shows it.

- The proof verifier rewritten in Rust to fit Soroban's limits (a first straight port used
  820M instructions for a deposit; it now uses about 190M).
- The vault contract, with proofs sent in parts.
- The payroll circuit and its one-transaction settlement.
- A payment circuit that ties the encrypted message to the proof.
- Cash outs to other chains, through an address that can only burn USDC to one destination.
- A deploy kit with a read-only check and a storage keeper.

Gloam existed before the event on other chains. The proof system, the prover, the deposit and cash out
circuits and the SDK's message format come from [gloamlabs/gloam](https://github.com/gloamlabs/gloam)
(MIT) and are not claimed as new work.

## What is not done

- **No outside review.** We reviewed it ourselves and fixed what we found. Do not put real money in it.
- **No mainnet deployment.** The deploy kit is ready and has been rehearsed on testnet.
- **The app is not public.** The payroll screen for Stellar is
  [in the main repository](https://github.com/gloamlabs/gloam/blob/main/app/src/components/app/StellarPayrollView.tsx)
  and is switched off on gloam.trade until mainnet. This repository runs from the command line.
- **Deposits and cash outs are public**, with their amounts and addresses. A payroll shows its
  time and its number of payments. Someone who deposits and cashes out the same odd amount can be
  matched.
- **A payment is final once the person secures it or cashes it out.** Until then the payer,
  who made the note, could still spend it. Securing moves it to a note the payer never knew. The client
  does this for single payments, and the payroll demo cashes out directly.
- **Stellar's own transaction signatures are not post-quantum.** Our claim covers the proofs only.
- **One heavy proof fills most of a ledger**, so the vault does about one payroll or private send
  every five seconds.

## Find your way around

| Folder | What is in it |
| --- | --- |
| [`contracts/gloam-vault`](contracts/gloam-vault) | The vault |
| [`contracts/pq-verifier`](contracts/pq-verifier), [`crates/gloam-pq-verify`](crates/gloam-pq-verify) | The proof verifier |
| [`contracts/gloam-exit`](contracts/gloam-exit), [`contracts/gloam-exit-factory`](contracts/gloam-exit-factory) | Cash outs to other chains |
| [`experiments/payroll`](experiments/payroll) | The payroll circuit, how to rebuild it, and its runs |
| [`circuits`](circuits) | The private payment circuit |
| [`tools/client`](tools/client) | The TypeScript client and the demo commands |
| [`tools/deploy.sh`](tools/deploy.sh) | The deploy kit |
| [`docs/reference.md`](docs/reference.md) | Costs, limits, design notes and every measured run |
