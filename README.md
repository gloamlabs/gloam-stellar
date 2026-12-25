# Gloam on Stellar

Private USDC on Stellar. Hold a balance only you can see, pay a person or a whole team, let an AI
agent pay, and move money in from and out to other networks. A private payment does not show who
paid, who was paid or how much.

Status: a working prototype on Stellar testnet. No outside review yet, and nothing on mainnet.
MIT licensed.

## What it does

| | |
| --- | --- |
| **Hold** | Add USDC from any Stellar wallet, or bring it in from another network. It becomes a balance only your key can read and spend. |
| **Pay** | Send to a private address, with a payment request, or with a claim link that works for someone who has no account yet. |
| **Pay a team** | One proof pays up to 25 people in one transaction. Everyone is paid, or nobody is. Each person opens only their own line. |
| **Cash out** | To any Stellar address that holds USDC, or to another network through Circle's CCTP. |
| **Prove** | Show one person that you hold at least an amount, or that you made a payment, and nothing else. |
| **Agents** | An SDK and an MCP server give an AI agent its own private balance, inside limits its owner sets. |

Gloam's relay sends private payments and pays their network fee, so they cost a person no XLM and
that person's public account appears in none of them. The proof fixes the amounts and the recipient,
so the relay can send a payment as it was made or not at all.

## Who it is for

Anyone who gets paid or pays in stablecoins and does not want it all on a public record: a
freelancer whose client can see every other client, a company whose salaries can be read by its own
staff, an agent whose spending tells competitors what its owner is doing.

## How to run

You need Git, Make, Node.js 24, Rust (with rustup) and the Stellar CLI 30. No API key, no
wallet, no `.env` file.

```sh
rustup target add wasm32v1-none
git clone https://github.com/gloamlabs/gloam-stellar.git
cd gloam-stellar
make demo
```

That one command builds the contracts, makes throwaway testnet accounts, buys testnet USDC and
runs three things for real, one after the other:

1. **A private payment.** Deposit 1 USDC, send 0.6 privately, the recipient reads and secures it, everyone cashes
   out, and the vault ends empty.
2. **A payroll.** One proof pays 25 people. Each opens only their own line, and one cashes out.
3. **Another network.** A private balance is cashed out to Arc testnet through Circle, and USDC comes back.

It takes about seven minutes the first time. These are real transactions and nothing is mocked. A
failure at any step stops the run with an error.

| Command | What it does |
| --- | --- |
| `make demo` | All three |
| `make vault-testnet` | Only the private payment |
| `make payroll-testnet` | Only the payroll |
| `make exit-testnet` | Only the round trip to another network |
| `make test` | All contract and verifier tests, on real proofs |
| `make client-test` | The client's tests |

If the testnet USDC market is empty, the first two also run in XLM:
`node tools/client/src/cli.ts testnet xlm` and `node tools/client/src/experiment-payroll.ts testnet xlm`.

### The app, links, proofs and agents

The app, the relay, the SDK and the MCP server are in [gloamlabs/gloam](https://github.com/gloamlabs/gloam).
Its Stellar parts have their own live testnet runs, also with throwaway keys. You need pnpm 10 as well.

```sh
git clone https://github.com/gloamlabs/gloam.git
cd gloam
pnpm install --frozen-lockfile
cd app
t() { ../mcp/node_modules/.bin/tsx --tsconfig tsconfig.json "scripts/$1.mts" testnet; }
t stellar-claim-testnet      # claim links: paid, claimed, raced for, taken back
t stellar-agent-testnet      # an AI agent on the MCP server, stopped by its limits
t stellar-relay-testnet      # an account from a wallet's signature, and the relay
t selftest-stellar-requests  # payment requests, offline
t selftest-stellar-prove     # proofs of funds and of payment, offline
```

Each live run takes two to four minutes. They share the app's testnet vault, so run them one at a time.

## See it on testnet

From the runs of 25 December 2026. Each folder has every transaction with its cost:
[private payment](testnet/vault/2026-12-25T20-09-10-159Z/summary.json), [payroll](experiments/payroll/testnet/2026-12-25T20-12-12-691Z/summary.json), [another network](experiments/exit/testnet/2026-12-25T20-29-19-258Z/summary.json).

| What | Where |
| --- | --- |
| **Private payment**, vault | [`CCIRAZT6S4QAKZJTXFM362DB7FLREYMEY5WWOJQYSQHEOOBOCB7QPHIK`](https://stellar.expert/explorer/testnet/contract/CCIRAZT6S4QAKZJTXFM362DB7FLREYMEY5WWOJQYSQHEOOBOCB7QPHIK) |
| Someone is paid privately | [`0607c8e04c8f…`](https://stellar.expert/explorer/testnet/tx/0607c8e04c8f8c996937794bca3dc0cd4a38789213d90f7a4990e599b07e5efd) |
| They secure it, then cash out | [`66d448f50886…`](https://stellar.expert/explorer/testnet/tx/66d448f508865cc8119f2fa1694040234d51b5b544bf7a81b142864ac1e973cf), [`b1019607bab9…`](https://stellar.expert/explorer/testnet/tx/b1019607bab99c9ff6589a1a0bba5e371741e57d5ab2c64f065f7a4a2c49caba) |
| **Payroll**, vault | [`CBRZN5BQZKVUSIHLCO2JNINZIMHHGVIUOK6UTEFETNVWMQ226EAAXS4J`](https://stellar.expert/explorer/testnet/contract/CBRZN5BQZKVUSIHLCO2JNINZIMHHGVIUOK6UTEFETNVWMQ226EAAXS4J) |
| The proof is checked, then 25 people are paid | [`5d29e01b7d4c…`](https://stellar.expert/explorer/testnet/tx/5d29e01b7d4c97303a60991a9a9c84777e69a91adefe7e9ba3e76bf0334ef500), [`ff95e66171db…`](https://stellar.expert/explorer/testnet/tx/ff95e66171dbe2bf4ad866217479de4be9e345413838c56ae16657cf9cf4168f) |
| One of them cashes out | [`5595d017865a…`](https://stellar.expert/explorer/testnet/tx/5595d017865af358e2ab452d6f3ac800f56a8e287ce31f7775c2fd48ce7de6f5) |
| **Another network**, vault | [`CDXAHSO3YTMQB7ZM2QHG4AIGG4YDQ5EHU2C25VLQL5NLMTU4YDBTJC6Z`](https://stellar.expert/explorer/testnet/contract/CDXAHSO3YTMQB7ZM2QHG4AIGG4YDQ5EHU2C25VLQL5NLMTU4YDBTJC6Z) |
| Cashed out of the vault, then burned towards Arc | [`84dfd2d04fdd…`](https://stellar.expert/explorer/testnet/tx/84dfd2d04fdd4896420b91babd4832bd4e5b5c4d879d55591f671a162f038268), [`d9eb18a40b41…`](https://stellar.expert/explorer/testnet/tx/d9eb18a40b41a8a83d1275bf3e659069ec401990cd497e9da980e8c2854ba6cd) |
| Arrived on Arc testnet | [`0x525249d370…`](https://testnet.arcscan.app/tx/0x525249d370d6dbb9fac08435fad996265b2d74b825b805ab2f4fc9de73593f29) |
| USDC back on Stellar | [`dd84f59e2ecb…`](https://stellar.expert/explorer/testnet/tx/dd84f59e2ecb96bf555afb8e8acf64b70b9df70c1db3cc928df58a3eed4c4cc9) |
| **Claim link**, claimed | [`d4bdbe6546d9…`](https://stellar.expert/explorer/testnet/tx/d4bdbe6546d9db58ee1b4ce8d12fe2ddedf668d8f005ede36afef85afc597c77) |
| **AI agent** pays a team, then one person | [`74ab150f3a4e…`](https://stellar.expert/explorer/testnet/tx/74ab150f3a4ef9ee52c94485518a7a39478345f7e63183be317f770ffe6d9f5e), [`42d6a8eb8e80…`](https://stellar.expert/explorer/testnet/tx/42d6a8eb8e80762fef67336e76b4eb79cc2a7a62f733fec23875ea59ba95141d) |

Those vaults are test records. Do not send money to them.

## How it works

Money in the vault is held as notes. A note is a sealed amount that only its owner's key can spend, and the
vault keeps only its fingerprint. To pay, the sender's own machine makes a proof that says: I own a note in this
vault, it has not been spent, and it splits into these new notes with nothing made or lost. The vault
checks the proof, marks the old note spent and adds the new ones. It never learns whose they are.

The proofs are post-quantum: hash-based, with no trusted setup. The vault checks each one in full inside
a Soroban contract. The payment messages use ML-KEM-768 together with P-256.

The vault has no admin withdrawal, no code upgrade and no way to swap a verifier. The owner can
list assets and change limits and fees (at most 1%), after a three-day wait for anything that
loosens them.

### A payroll, step by step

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

A 25-person payroll fits the network's 400M instruction limit with about 5% to spare. (The network asks a
transaction to declare more than it will use, so the records show close to 400M.)

## What is new here, and what is not

Everything in this repository, and every Stellar part of the main one, was built since 14 December 2026, the
day submissions opened. The commit history of both shows it.

- The proof verifier rewritten in Rust to fit Soroban's limits (a first straight port used
  820M instructions for a deposit; it now uses about 190M).
- The vault contract, with proofs sent in parts.
- The private payment circuit that ties the encrypted message to the proof, the two-note payment, and the payroll.
- Cash outs to other networks, through an address that can only burn USDC to one destination.
- A deploy kit with a read-only check and a storage keeper.
- In the main repository: private accounts that come back when you sign in, the relay, the app's Stellar
  screens, claim links, requests, proofs, payroll, CCTP in and out, the SDK's Stellar module and the MCP
  server's Stellar tools.

Gloam existed before the event on other chains. The proof system, the prover, the deposit and cash out
circuits, the encrypted message format and the app around them come from there and are not claimed as
new work.

## What is not done

- **No outside review.** We reviewed it ourselves and fixed what we found. Do not put real money in it.
- **No mainnet deployment.** The deploy kit is ready and has been rehearsed on testnet.
- **The app's Stellar screens are not public.** They are merged and switched off on gloam.trade until
  mainnet, so there is no live link to click. The runs above use the same code.
- **Deposits and cash outs are public**, with their amounts and addresses. Someone who deposits and cashes out the
  same odd amount can be matched. A payroll shows its time and its number of payments.
- **A payment is final once the person secures it or cashes it out.** Until then the payer, who made the
  note, could still spend it. Securing moves it to a note the payer never knew.
- **Not everything is post-quantum.** The payments are. Stellar's own transaction signatures are not, and the
  shareable proofs of funds and of payment still use an older proof system (Groth16).
- **One heavy proof fills most of a ledger**, so the vault does about one private payment or payroll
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
