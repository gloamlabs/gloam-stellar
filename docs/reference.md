# Reference

How the vault, its verifiers and the deploy kit work, what each call costs, and what every
testnet run measured. The [README](../README.md) is the short version and has how to run it.
Sections are dated: a later one replaces what an earlier one says about the same thing.

## Deploying to mainnet

`tools/deploy.sh mainnet` deploys the recorded build with the owner, fee and deposit limits in
[deploy/mainnet/config.json](../deploy/mainnet/config.json), then checks the result. Nothing in
the repository holds a key: the payer is the deployer's own Stellar CLI identity (or a Ledger,
with `GLOAM_DEPLOY_SIGN=--sign-with-ledger`), and it only pays. The vault's owner and fee
recipient come from the config; the verifiers have no owner.

It stops before sending anything unless:

- `deploy/mainnet/build.json` is clean, the four `.wasm` files (vault, verifier, exit, exit
  factory) hash to it, the config pins the same hashes, and the vault has no direct `transfer2`;
- the config has an owner, a fee recipient, a fee of 0 to 100 basis points and a deposit
  limit for each asset, and each asset is the Stellar asset contract of the code and issuer the
  config gives, with the decimals it reports (Circle's USDC is `CCW67TSZ…JMI75`, named
  `USDC:GA5ZSEJY…KZVN`);
- the owner is an account no single key can act for or take over (two or more signers, each below
  the medium and the high threshold, together reaching them) and, on mainnet, its keys have signed
  a transaction of its own together ([the owner account](#the-owner-account)); or it is a contract
  account;
- the fee recipient can hold every listed asset;
- Circle's contract in the config burns the USDC in the config (cash outs to other chains);
- every verifier runs the recorded verifier code before the vault is given it;
- `GLOAM_MAINNET_CONFIRM` is `deploy <vault sha> <verifier sha> <config sha>`, the first 8
  characters of each. The config holds the owner, which can never be changed, so the script prints
  what it is about to deploy and the line to confirm it with.

It then uploads the verifier code, deploys and fills the five verifiers (circuits 1, 5, 3, 6, 7),
uploads the vault code, deploys the vault, does the same for the exit and its factory, and writes
`deployment.json` in its output folder.
Each finished step is recorded there, so a run that stops can be continued with the same
`GLOAM_DEPLOY_OUT`.

```sh
make mainnet
GLOAM_MAINNET_RPC=<rpc> GLOAM_DEPLOY_SOURCE=<identity> \
GLOAM_MAINNET_CONFIRM="deploy <vault> <verifier> <config>" tools/deploy.sh mainnet
```

`tools/deploy.sh testnet` runs the same script on testnet with a throwaway Friendbot account.
On 21 December it deployed the mainnet build with a two-of-two owner
(testnet/deploy-kit/2026-12-21T19-06-33Z, vault `CC67A7AU…`); with a single-key owner it stopped before
sending anything.
On 23 December it deployed the build with payrolls, five verifiers and the vault, and every check
below passed (testnet/deploy-kit/2026-12-23-payroll, vault `CAR6AIPT…`).

### The owner account

The vault's owner is fixed at the deploy, so a mistyped or lost key could never be put right in the
vault. The owner is an account with three keys, and any two of them act for it. `tools/owner.sh`
opens it, and every key signs a harmless transaction (it names the site on the account) before the
vault is given it. Keep the second key and the spare somewhere else, on another device or a hardware
wallet: the script only needs their addresses.

A key made with `--secure-store` lives in the computer's own keychain, has no recovery phrase and
cannot be copied out. That is why there is a spare: if that computer is lost, the other two still act
for the owner, and can put a new key in its place. Payments, cash outs and fee collection never need
the owner.

```sh
export GLOAM_MAINNET_RPC=<rpc>
stellar keys generate gloam-owner --secure-store
tools/owner.sh mainnet create <payer> gloam-owner <second key's G address> <spare key's G address>  # 5 XLM, from the payer
tools/owner.sh mainnet prove gloam-owner   # then sign with the second key in Stellar Lab, and submit
tools/owner.sh mainnet prove gloam-owner   # once more, with the spare
tools/owner.sh mainnet check <owner's G address>
```

`create` can be run again if it stops. `tools/owner.sh testnet` does the same with throwaway keys,
where `prove` also takes the other key as an identity.

In an emergency, two keys stop deposits of an asset at once. Payments and cash outs go on, and
opening deposits again takes three days in public:

```sh
tools/owner.sh mainnet close gloam-owner <vault> <asset>   # then sign with another key in Stellar Lab
```

On testnet, 25 and 26 December: the deploy ran whole twice with a two-key owner and USDC without a
limit, the second time paid by a key in the keychain, and every check below passed (vaults
`CDNNCRCJ…` and `CBS5ENLX…`). A three-key owner was made and proven, a key that is not its own was
refused, the second key and the spare put a new key in the first one's place without it, and `close`
shut deposits on the first of those vaults. In the first run one step was refused for its sequence number, because
another transaction of the payer had gone out in between, and the script sent it again.

After a deploy:

- `node src/check-deployment.ts <deployment.json>` (in tools/client) checks, read-only, that
  every contract runs the recorded code, each verifier is its circuit and fully loaded, the
  vault's owner, fee, verifiers (`verifiers` and `prepared_verifiers`) and limits are the
  deployed ones, no other asset is listed, no rule change is waiting (it names one the day it is
  queued, with three days to go), no single key can act for the owner, the exit factory has
  Circle's contract and the recorded exit code, and nothing is close to archival.
- `node src/keeper.ts <deployment.json> [--renew | --restore]` lists every entry the vault and its
  verifiers depend on (code, instances, blobs, tree, assets, journal records, spent and seen
  flags) and extends any under 45 days to 120 (`--min-days` changes the mark). The vault renews
  its own code, tree and assets inside a user's call once they are under 30 days, so the keeper
  goes first and no user pays that. It renews the code, instances, blobs, tree and assets before
  reading the journal, and nothing that goes wrong with one part (a payment landing during the
  read, an archived entry, a batch over the cap) stops the rest; the run then exits 1. It pays
  from `STELLAR_KEEPER_SECRET`, an account with no role in the vault, skips a batch above
  150 XLM and stops a run at 500 XLM. At today's mainnet rent a full renewal is about 200 XLM every
  three months: the verifier code about 80, the vault code about 50, the five circuit blobs
  (522 KB) about 65. On testnet it renewed an entry of the deployment above to 120 days.
  `--restore` also brings back what was archived. The run fails once the tree is half full
  (`--tree-alert` changes the mark); see [Limits of the vault](#limits-of-the-vault).
- [stellar-mainnet-keeper.yml](../.github/workflows/stellar-mainnet-keeper.yml) runs both daily
  once `deploy/mainnet/deployment.json` is committed, with the repository variable
  `GLOAM_MAINNET_RPC` and the secret `STELLAR_KEEPER_SECRET`.

A second review on 21 December (of 6429a16: the mainnet build and this kit) found no way for
anyone to take funds. It found four things, fixed here: the check could not see the vault's
two-input verifier, so a vault built with another contract answering "circuit 6, ready" passed
(now read from the vault, and the script checks every verifier's code before the
vault is given it); the keeper's 30-day mark matched the vault's, so the first user after it
could pay the vault's renewal (now 45 days); the keeper stopped the whole run on routine events
(now it carries on and reports); and the owner check accepted signers that could never reach
the account's thresholds (now refused). The script also derives each asset's contract id from
its code and issuer, reads its decimals from the token, and waits out an unconfirmed send
before sending again. Circle can freeze USDC held by any account, the vault included
(`auth_revocable` on the issuer); that is the issuer's power, not something the vault can
change.

Still to do before the mainnet deploy: an independent review of this build, the owner
account's signers, the fee recipient, and a keeper account. USDC has no deposit limit
(`"none"` in the config); the owner can still close deposits at once.

## Limits of the vault

- **Notes.** The tree holds 1,048,576 notes for the life of the vault. A deposit takes one, a
  private send two, and accepting a payment two more, so that is about 262,000 payments that are
  then accepted. Nothing empties or replaces the tree: when it is full, deposits and private sends
  stop, and every note in it can still be cashed out. Filling it on purpose costs at least
  36,000 XLM at December 2026 fees. The plan is a new vault well before that, with the app
  reading both, the way it already reads its earlier testnet vaults.
- **Speed.** Every deposit, send and cash out adds a journal record to the vault, so they run one
  after another, and one heavy proof fills most of what a ledger allows one after another: about
  one private send or cash out per ledger (five seconds). Someone paying more for the same room
  goes first. Gloam's relay raises its bid when its transactions are passed over.
- **Recent roots.** A proof is made against one of the last 256 roots. In ordinary use that is
  hours. Someone settling 256 prepared sends at once replaces them all in about a minute, for
  60 XLM or more; a proof made too late is refused, nothing is lost, and it is made again.
- **Dearer execution.** The network can vote to change what an instruction costs. Checking a
  payroll uses about 95% of what a transaction may use today, a two-note send 92%, a private send
  86% and a cash out 79%. A rise beyond that room would stop them. The verifiers are fixed, so one
  that uses less means a new vault, and the notes in this one would wait for the network to give
  the room back.

## Payroll, 23 December 2026

One note pays up to 25 people with one proof (circuit 7,
[`payroll.circom`](../experiments/payroll/payroll.circom)). `stage` brings the proof, `prepare_many`
checks it and pays nobody, and `settle_many` spends the note and adds every payment and the
change in one transaction, so everyone is paid or nobody is. The payments' encrypted messages
go in together, and the proof binds them the way a private send's proof binds its own.

On testnet, with real proofs and fresh Friendbot accounts, one note paid 25 people in four
transactions, 25 seconds from proving to settled. Each person opened exactly their own line
from the vault's journal, and the last one cashed out
([manifest](../experiments/payroll/testnet/2026-12-23T18-35-53-301Z/manifest.json),
[transactions](../experiments/payroll/testnet/2026-12-23T18-35-53-301Z/summary.json)).

- **Cost of the check.** `prepare_many` uses about 380M of the 400M instructions a transaction
  may use. Over 60 proofs the verifier's own cost stayed between 354.5M and 358.8M, so the
  room left does not depend on which proof it is, but it is only about 5%. A network vote that
  makes execution dearer would stop payrolls before single payments and cash outs, which use less
  ([Limits of the vault](#limits-of-the-vault)). The node declares about 4% more than it measured, so the client caps the
  declared figure at the limit.
- **Rent.** A payroll's journal entry holds every encrypted line, about 29 KB for 25 people.
  At mainnet's rent on 23 December that is about 7.3 XLM for the 120 days a new entry must be
  paid for, against about 12 XLM for 25 single payments. Testnet's rent rate is higher: the run
  above paid 11.1 XLM.
- **What is public.** That a payroll happened, how many payments it made and when. Not who
  sent it, who was paid or any amount. A payer can add payments of nothing to itself so the
  count shows less.

[experiments/payroll](../experiments/payroll/README.md) has how to build and measure it. Like the
rest of this repository it has had no external review.

## Mainnet build, 19 December 2026

The hardened vault and its verifier are now the crates themselves, not patches applied by
the experiment scripts: `contracts/gloam-vault` has the two-input send (`prepare2`,
`settle2`), the history archive and the combine verifier, and `crates/gloam-pq-verify` with
`contracts/pq-verifier` pins circuit 6 beside 1, 3 and 5. One verifier build serves every
circuit, one instance per circuit.

- The default build is the mainnet one: no direct `transfer2`, and storage lifetimes of
  120 days for the vault (the network's minimum for a new persistent entry) and about
  173 days for the verifier.
- The `testnet` feature adds the direct `transfer2` and the testnet lifetimes. At a98cb22,
  this source with it gives exactly the code deployed on testnet: vault `2740d079…` (CD4FDXT…)
  and verifier `230bce31…`. `make testnet-build` checks the current source against the
  testnet deployment, so it fails until testnet is redeployed after a change.
- `keep` also renews every listed asset's entry. History rows and spent or seen flags are
  renewed from outside with the network's own TTL extension (a mainnet keeper).
- `make mainnet` builds both, checks the vault's interface and writes the hashes, versions and
  commit to `deploy/mainnet/build.json`. A deploy uploads exactly those files.

`make rehearse-testnet` (tools/rehearse-testnet.sh) runs the mainnet build on testnet: five
fresh verifiers from the mainnet verifier build, then the one-input flow (shield, private send,
secure, take back, cash out, fees) and the two-input flow (two deposits, `prepare2`, `settle2`,
both outputs cashed out) and the payroll (25 people in one proof), each on a fresh vault from
the mainnet vault build. The first
rehearsal, on 20 December (testnet/rehearsal/2026-12-19T23-13-52Z), completed both flows with
vault `a063ff2b…` and verifier `e4f30cfc…`. A replayed two-input proof is refused for its
existing outputs and a replayed settlement for its consumed receipt.

The app's testnet vault from then until payroll was that build: `CA27TNJS…`
([december-testnet.json](../experiments/two-input/december-testnet.json), ledger 6339826). Since
23 December it is the build with payroll: `CDFAOUIU…` ([app-testnet.json](../experiments/two-input/app-testnet.json),
ledger 6405575), with the same caps (10 per deposit, 100 in all, per asset) and no fee. The app opens a backup for an earlier vault
withdrawal only.

### What an operation costs

Most of a payment's fee is storage rent. Every operation writes new persistent entries (the
journal row with its encrypted memos, the commitment and nullifier markers), and the vault keeps
them for `KEEP_TTL`. Mainnet requires 120 days for any new persistent entry
(`min_persistent_ttl` 2,073,600), so the mainnet build keeps them exactly that long. Rent per
byte follows the network's live Soroban state size against its target.

Fees charged on testnet, in XLM, from the one-input runs in `testnet/vault`:

| Operation | 17 Dec, testnet build | 20 Dec, testnet build | 20 Dec, mainnet build |
| --- | ---: | ---: | ---: |
| Shield | 0.084 | 0.332 | 0.583 |
| Private send | 0.062 | 1.611 | 3.269 |
| Cash out | 0.045 | 0.267 | 0.503 |

The same code cost far more on 20 December than on 17 December: testnet's rent rate rose
(about 6.27 GB of live state against its 7 GB target). The mainnet build roughly doubles the
testnet build because its entries live 120 days instead of up to 1,000,000 ledgers.

Mainnet on 20 December held about 1.72 GB against a 3 GB target, which puts its rent at the
network floor, about a seventh of testnet's rate. On that basis a mainnet private send would
cost about 0.5 XLM and a shield or cash out about 0.1. The rate starts rising once mainnet state
passes about 2 GB and is ten times the floor at 3 GB. The encrypted memos in the journal are
most of the bytes; moving them out of contract storage is the main lever if mainnet rent rises.

No mainnet deployment exists, and none should happen before an independent review of this
code.

## Hardening for mainnet, 17 December 2026

Three changes from the 17 December security review. The testnet vaults in the later
sections were deployed before them and keep the old behaviour.

- **The private send's proof binds its payment message.** The transfer circuit has a fifth
  public input, the memo word: Keccak-256 of the exact message bytes with the top three bits
  cleared. The vault computes it from the message it is given, so a proof copied from the
  ledger only lands with the payer's own message. This is a new circuit,
  [`circuits/transfer_memo.circom`](../circuits/transfer_memo.circom) (id 5), built by
  [`circuits/build.py`](../circuits/build.py) with its own blob, digest and verifier parts. The
  vault refuses a transfer verifier for any other circuit. The client seals the message
  before proving. The two-input experiment's statement binds its message the same way
  (id 6).
- **Recent roots live inside the tree's entry.** The vault used to write one entry per root,
  under a key named by the new root, so any deposit or payment that landed between another
  call's simulation and its inclusion made that call touch a key outside its footprint, and
  the network refused it. The vault now keeps its last 256 roots in the tree's own entry, and
  every key a call writes is known before it is simulated. A proof made against a root stays
  good while 255 newer roots land. The client simulates and sends the final call again if it
  still fails on resources or the footprint.
- **A prepared two-input receipt lives as long as the deadline it records** (one day). The
  experiment's prepared path used to keep it only the network minimum, about an hour on
  testnet. Building the experiment with `vault.py --mainnet` leaves out its direct
  `transfer2`, which runs within 5 percent of the instruction limit.

Measured on the test host with the mainnet limits (before, then after):

| Call | Instructions | Entries read / written | Write bytes |
| --- | ---: | ---: | ---: |
| Shield | 199.7M, then 200.7M | 14 / 7, then 13 / 6 | 1,976, then 10,088 |
| Private send (staged) | 317.4M, then 317.3M | 15 / 7, then 13 / 6 | 1,496, then 9,608 |
| Cash out (staged) | 294.5M, then 289.6M | 15 / 6, then 15 / 6 | 944, then 944 |

Proof sizes and instruction counts vary a little from proof to proof. Each insert now
rewrites about 8 KB more of the tree's entry (about 3,500 stroops at mainnet's write rate)
instead of creating a new persistent entry (about 0.02 XLM with its minimum rent). Keeping
the larger tree entry costs about 1.4 XLM more per 120 days of rent.

Fresh testnet runs on 17 December, with new Friendbot accounts, completed both flows on
the hardened code:

| Run | Vault | Records |
| --- | --- | --- |
| One input, XLM | `CAZ5ZZLG3FXMGISZ6G4WOKLRGLPB3YWG6NO5U7XG53N7R2JTDXUBWU7A` | [Manifest](../testnet/vault/2026-12-17T14-52-12-041Z/manifest.json), [transactions](../testnet/vault/2026-12-17T14-52-12-041Z/summary.json) |
| Two inputs, prepared, XLM | `CBNDQYLZIW6ZP7MSK2FFM73BQ7N5IUX6Z4DY5DN3G4FZLMF24XRWK3LE` | [Manifest](../experiments/two-input/testnet/2026-12-17T14-45-41-002Z/manifest.json), [transactions](../experiments/two-input/testnet/2026-12-17T14-45-41-002Z/summary.json) |

The memo-bound transfer verifier is `CCDVQVRCZA3LNAOCKIDIRHFPLNNW5U3OW3WJQRKOWMKES7ZTGAHZ77D6`
(circuit 5) and the two-input verifier is `CDD4NZG7NEOKSTW35MUVI5O4ZQ6DTZ47MOBGU74CJCVXARMBYUYN62D6`
(circuit 6), both from the experiment's verifier build. Against the morning's one-input
run on the earlier code, the shield's charged fee went from 0.0814 to 0.0788 XLM and the
private send's from 0.0649 to 0.0600 XLM, each writing one entry fewer. The private send
declared 341,904,941 instructions (85.5% of the limit). The hardened app testnet vault of 17 December ([previous-testnet.json](../experiments/two-input/previous-testnet.json)) uses both new verifiers. The prior vault remains available for withdrawals.

## Vault result, 16 December 2026

Complete runs passed with XLM and Circle's canonical testnet USDC asset contract.
Each run deposited one token, sent 0.6 privately with 0.4 change, opened the
recipient's encrypted message, cashed out both notes, collected the 0.5% fees,
and checked that the vault held no remaining tokens or fees. Payer, recipient and
treasury were distinct, freshly generated Friendbot accounts. Their keys were
never saved. These addresses are test records, not deposit destinations.

| Asset | Vault | Transaction records |
| --- | --- | --- |
| USDC | `CBFWLC2ADVW5YCTUOTCKGE5PWE2UJNTNTQHZW6M7KP7MN37JLGKBBEMZ` | [Manifest](../testnet/vault/2026-12-16T00-48-55-473Z/manifest.json), [hashes, sizes, resources and fees](../testnet/vault/2026-12-16T00-48-55-473Z/summary.json) |
| XLM | `CC7XHJNUHHUKN5GVZYV6E4AD76WFUJHHAIRVWDODHBWMHZCB4CEVAIP7` | [Manifest](../testnet/vault/2026-12-16T00-44-38-378Z/manifest.json), [hashes, sizes, resources and fees](../testnet/vault/2026-12-16T00-44-38-378Z/summary.json) |

Measured USDC vault calls (including the vault's accounting and tree writes):

| Call | Envelope bytes | Declared instructions | Charged fee, XLM |
| --- | ---: | ---: | ---: |
| Shield | 62,368 | 211,573,089 | 0.0683155 |
| Stage private-send proof | 32,568 | 3,416,250 | 0.0125532 |
| Private send | 124,204 | 340,071,780 | 0.0591866 |
| Stage cash-out proof | 33,272 | 3,475,749 | 0.0128192 |
| Cash out | 121,900 | 315,970,738 | 0.0421960 |

These are testnet measurements, not price or throughput promises. The separate
verifier measurements below predate the vault integration.

The vault has no admin withdrawal, code upgrade, owner transfer or verifier
replacement entry point. Owner and verifiers are fixed at construction. Asset
listing, higher deposit limits and fee changes wait three days; lower limits and
a lower fee can take effect immediately. Fees are capped at 1%, and collection
can transfer only accrued fees to the configured recipient. User withdrawals do
not require owner cooperation.

The tree has depth 20. Nullifiers prevent repeat spends. Stellar asset and
recipient addresses map to circuit field elements using SHA-256 of their ScVal
XDR with the top three bits cleared; the client and vault check the same mapping.
The client rebuilds the tree from events and verifies every resulting root.
Encrypted memos use the Gloam SDK receive-key format, including its post-quantum
hybrid when the recipient supplies that key type. A private send's proof binds the
exact message bytes, and the vault accepts proofs made against any of its last 256 roots.

## The client

### Choosing payment notes

The [TypeScript planner](../tools/client/src/payment.ts) accepts a single vault's
verified event tree, indexed notes, asset contract, amount in base units and a
set of spent or locally reserved nullifiers. It chooses the smallest available
single note that covers the amount. With `allowTwo: true` on the experimental
vault, it can instead choose the pair with the least change when no single
note suffices. If neither works it stops before proving. It never breaks one
payment into separate transfers.

For exact amounts the wallet receives no change note. The circuit still gets
a fresh zero-value commitment. A plan contains secrets, so keep it local.
The caller must supply current spent and reserved state, reserve the selected
notes and recheck the root and nullifiers before submission. Planning alone
does not reserve funds or reconcile a lost transaction response.

Both testnet commands use [one history reader](../tools/client/src/history.ts)
for commitments, encrypted messages and spent nullifiers. The reader requires
events from deployment and checks each reconstructed root. The commands
compare the final root and selected inputs against the contract before sending.

The [Node reservation helper](../tools/client/src/reservations.ts) locks one or
two inputs together in a local SQLite transaction before proving. Reuse the
same private `notes.local.sqlite` file for a given wallet across restarts.
It stores hashed input identifiers and their state. Treat it as private
metadata. The demos use disposable accounts and a separate file per run.
A proof failure or lost reply leaves the inputs locked. There is no automatic
unlock, cross-device coordination or recovery of signing keys from this file.

### Receiving: a payment is final once secured

The payer makes the note it sends, so the payer knows that note's secret and can
spend it too. A payment the recipient has only scanned is not yet the recipient's.
The client reports each incoming payment with [`receivedPayments`](../tools/client/src/secure.ts):
`open` until secured, `secured` once moved, and `spent` if it was spent before it
could be secured. Never count an `open` or `spent` payment as received.

[`securePayment`](../tools/client/src/secure.ts) moves the whole amount into a new note
whose secret only the recipient's receive key can derive, with a zero-value change
note, and seals that note back to the same key. It reports the payment final only
once the vault's history shows that move. If the payer spends the note first, the
move cannot land and the payment reads `spent`. Calling it again finds an earlier
move instead of making a second one. This is the same step the EVM app and the SDK's
sweep take before they treat a payment as received.

On 17 December 2026 (UTC) a [testnet USDC run](../testnet/vault/2026-12-17T23-24-57-943Z/manifest.json)
secured a payment before cashing it out, and had a payer take a second payment back
before it was secured. That payment read `spent`, the vault confirmed the secured
note, and the run ended with an empty vault.

### Recovering sender change on testnet

Both payment demos now write [a sealed change record](../tools/client/src/change.ts)
before staging a payment proof. The record is encrypted for the sender's own
Gloam receive key. Give each payment a distinct local directory. Never upload
the file, private keys or note data with the public transaction summaries.

Use `recoverChange` with the same sender key and vault to replay events. A match
requires the ordered input nullifiers, both output commitments and a tree root
checked against the vault. Check `memoMatches` separately before reporting
delivery. A missing memo can coexist with real change. This method does not
prove that a particular person decrypted the memo. A conflicting or unresolved
spend never releases reservations. A spent change note or exact payment never
returns an input for reuse.

The commands reopen the encrypted file and use the restored note for cash-out.
They deliberately discard the demo keys at process exit. Restart recovery in an
app still needs a durable, user-controlled receive key, the sealed record and
retained vault history. This is not a general wallet backup.

On 17 December 2026 the planner completed a [single-note XLM run](../testnet/vault/2026-12-17T07-53-26-358Z/summary.json)
and a [two-note USDC run](../experiments/two-input/testnet/2026-12-17T07-52-15-966Z/summary.json)
on Stellar testnet. Both runs checked the recipient memo, cashed out both outputs
and confirmed an empty vault.

The ordinary vault spends one input note per payment. A separate
[two-input experiment](../experiments/two-input/README.md) evaluates atomic combining;
it is not enabled in the default vault. Persistent contract storage needs TTL
maintenance, and the event-based client needs retained history or an indexer for
long-lived use. Production key management, archival recovery, application
integration and external review remain outstanding.

## Verifier baseline

Every circuit verifies inside one transaction's 400,000,000-instruction limit, on testnet.
Shield proofs fit one transaction. Transfer and unshield proofs are larger than the
132,096-byte transaction size limit, so they take two: the first stages the start of the
proof, the second sends the last 120,000 bytes and verifies.

| Circuit  | Proof     | Instructions (testnet)      | Test host | Memory | Transactions | Mainnet fee |
|----------|-----------|-----------------------------|-----------|--------|--------------|-------------|
| shield   | 60,960 B  | 188.7M (47% of 400M)        | 177.4M    | 2.0 MB | 1            | 0.019 XLM   |
| transfer | 152,800 B | 3.3M, then 316.0M (79%)     | 295.0M    | 2.8 MB | 2            | 0.068 XLM   |
| unshield | 150,528 B | 3.1M, then 311.3M (78%)     | 290.4M    | 2.8 MB | 2            | 0.066 XLM   |

"Instructions (testnet)" is what each transaction declared after simulation on testnet, where
all three returned true (below). "Test host" is the same wasm under soroban-env-host 30.0.1
with the mainnet limits, which also gives memory (limit 41.9 MB). The network figure is 6 to 7
percent higher. Mainnet fees come from `tools/fees.py` with the live mainnet settings and the
testnet sizes; they match what testnet charged for the same transactions, apart from rent,
which is about 30 percent of testnet's on mainnet today. The inclusion fee (100 stroops, more
under surge pricing) comes on top. Most of a fee is the per-KiB charge for transaction size
and history, then CPU, then rent on the staged part.

The limit that decides the design is transaction size, then CPU. Ledger entry size (64 KiB),
reads, writes, events and memory are far from their limits. Per ledger (about every 5
seconds) Soroban runs 3 clusters of at most 580M instructions each and 864,000 bytes of
transactions. A 316M verify_staged leaves no room for a second one in its cluster, so a ledger
holds at most 3 transfer or unshield verifications, or 9 shield verifications, and that is the
whole network's Soroban capacity, shared with everyone else. Those are verifications alone: calls
that also change the vault write its journal, so they share one cluster, and a ledger holds one
private send or cash out of a vault.

## Testnet

`tools/testnet.sh` deploys the three verifiers with a throwaway friendbot-funded identity,
loads the blobs, and sends the real proofs; `testnet/summary.json` has every transaction.

| Contract | Address |
|----------|---------|
| shield   | `CBOGOFKXQBURSPNLBACTZF574DZAYPNARHBGO3ELTG3SRJ6AF32MBDEH` |
| transfer | `CCSQD2FCI7L4NGYRWWW6KCOWRG3LY6JFM6UXAFCB7GENR47NDLMGRXCC` |
| unshield | `CBAFEO2BFYLELHBOIM6JS4LYNDVBAPN74GTOTIDO4E6FHONVGM5VTDZL` |

| Transaction | Size | Fee charged | Hash |
|-------------|------|-------------|------|
| shield verify | 61,504 B | 0.0191 XLM | `2a3633e904ddba49a074f335bafb3d9ac11a55b4c180650015a3266c630393db` |
| transfer stage (32,800 B) | 33,544 B | 0.0849 XLM | `a145e10542d556f9f512c8a00790a1fdb6ba9c8d10a5e4630c861ccb2211691d` |
| transfer verify_staged | 121,216 B | 0.0361 XLM | `1b46a46d8df3ea362d27335f785bb55b5d5db2725fc278713964535c5d5dbdb6` |
| unshield stage (30,528 B) | 31,272 B | 0.0791 XLM | `95f6a44e0412c31c9ba2c3abf0371202bc5c79aa79093866528da88ba3353dcd` |
| unshield verify_staged | 121,296 B | 0.0360 XLM | `fdcf6ff5cb5fda965a04e2aa409fec8164e4132dc97a6fecee0cb3d386d0c2ac` |

Staging on testnet pays a day of temporary rent at testnet's rate (0.07 XLM of the 0.08).

Keeping the verifiers costs rent. The code is shared by the three instances but is rented at
about 641,400 bytes (Soroban counts the parsed module's memory), eight times its 78,581 wasm
bytes. On testnet, renting the code for 3,000,000 ledgers (about 174 days) cost 511 XLM and the
three blobs 206 XLM. At mainnet's rate that is about 155 and 62 XLM, about 1.25 XLM a day,
paid by whoever calls `keep()`. A smaller module costs less rent.

## How it fits

Soroban runs contracts in a metered wasm interpreter that charges about one unit per
executed instruction (four CPU instructions each), so the cost of the verifier is the number
of wasm instructions it executes. A first straight port used 820M for shield. What brought
it down:

- Field arithmetic in wasm, not host calls. BN254 scalar field elements are nine 29-bit
  limbs (products fit `i64.mul`, a whole column adds up in one `u64`), in generated
  straight-line Montgomery code (`tools/gen_mont.py`). A multiplication costs about 3,800
  CPU in wasm against 7,400 for the host's `bn254_fr_mul` (12,300 through the SDK), and
  every host call also allocates about 400 bytes. Host Keccak is used: 4 to 7 times cheaper
  than Keccak in wasm.
- Sums of products reduce once per 35 products (unreduced 18-column accumulators), about
  2,000 CPU per product.
- Each query evaluates the 597-coefficient opening polynomial by baby and giant steps on
  those sums (1.46M CPU per query, against 2.07M for Horner); powers of the root of unity
  come from two small tables.
- Field elements from the proof stay in plain form (no conversion), and the matrix rows of
  the circuit blob use an index dot kernel.
- Limbs are stored as `u32`, so copies stay inline instead of a byte-wise `memcpy`, and loop
  strength reduction is off for the wasm build (`.cargo/config.toml`) so load offsets fold.

Where the cost goes, transfer (from `make bench`): queries 191M (85 queries), matrix
evaluation 54M, Merkle multiproof 15M, opening 9M, the rest under 4M.

## The contracts

`contracts/pq-verifier`: one instance per circuit, like the EVM vaults' verifiers.

- `__constructor(circuit)`, then `load(index, part)` for each 60,000-byte part of the circuit
  blob. Anyone can load a part; it is refused unless its Keccak is the one compiled in for
  that part (slices of the blob whose Keccak is the circuit's pinned digest, checked by a
  test). A part can only ever hold its one right value: no owner, no setter. `verify` refuses
  until every part is in (`ready()`). The blob is not a constructor argument because a
  deploy's authorization entry repeats the constructor arguments, which put the transfer and
  unshield deploys over the transaction size limit on testnet.
- `verify(proof, public_inputs) -> bool`.
- `stage(sender, proof_hash, index, part)`: part at most 64,000 bytes, kept in temporary
  storage under (sender, Keccak of the whole proof, index). The sender authorizes
  (proof_hash, index, Keccak of the part).
- `verify_staged(sender, proof_hash, parts, tail, public_inputs) -> bool`: joins the sender's
  parts with the tail, removes the parts, and verifies only if the joined proof hashes to
  `proof_hash`. The sender authorizes (proof_hash, parts, public_inputs); the tail is bound by
  the hash. A part cannot be swapped and nobody can use or finish another sender's staged
  proof. Authorizing the hashes rather than the bytes matters on the network: an
  authorization entry carries its arguments, so authorizing the bytes would put them in the
  transaction twice.
- `keep()`: extends the TTL of the instance and blob.

`contracts/pq-bench`: host functions against wasm for field operations and Keccak, and the
cost of each verifier phase. Not for deployment.

`crates/gloam-pq-verify`: the verifier itself, `no_std` with no dependencies; Keccak comes
from the caller. Same checks in the same order as `verifier.rs` in `packages/pq-prover`.

`contracts/gloam-exit` and `contracts/gloam-exit-factory`: cash outs to other chains over
Circle's CCTP. An exit is an address made from its terms: the destination domain, the
recipient, the most Circle may take, the delivery hook and a salt. All it can do is burn the
USDC it holds under those terms. A cash out pays that address, and `send` on the factory puts
the exit there and burns, in one transaction. Anybody may call it. Other terms are another
address, so nobody can send the money elsewhere or raise the fee. Money that comes later goes
the same way with another `send`. The factory has no owner and no upgrade. There is also no way
back: if Circle's contract will not take the burn, the USDC waits at the exit until it does. Over
Circle's limit for one message, `send` burns as much as it takes and another `send` the rest. Terms
Circle always refuses (a fee below zero, no recipient) have no address.
Circle counts six decimals and Stellar seven, so the last digit stays at the exit.

`tools/client/src/experiment-exit.ts` deploys a testnet factory (`deploy`) and runs a cash out
from the app's testnet vault to Arc testnet and back (`run`), with throwaway keys. Records are in
`experiments/exit`. On testnet `send` took 4.7M instructions and 0.011 XLM.

`tools/deploy.sh` deploys the factory with the vault and records it in `deployment.json` as
`exit`, so the check compares its code and `config` and the keeper renews it. An exit's address does
not depend on the factory's exit code or Circle's contract, so a factory given a wrong one would
hand out the same addresses and never be able to send from them. Its constructor therefore makes
one exit and reads it back, and the script checks Circle's contract before it sends anything.

## Tests

```
make test     # builds the wasm, then all tests
make costs    # per-circuit cost and the staged flow, numbers printed
make bench    # host against wasm, cost per phase
make fees     # fees from the live mainnet settings
tools/testnet.sh          # deploy on testnet and verify the real proofs there
```

- Field arithmetic against arkworks (random and edge values, sums past the reduction limit).
- Real proofs of all four circuits (two each) verify, natively and in the contract: shield,
  the earlier transfer, the memo-bound transfer the vault uses, and unshield.
- Refused: flipped bytes across the proof, wrong public inputs, public inputs and proof
  elements that are not canonical (at or above the field order), wrong lengths, a wrong blob
  at deploy.
- Blob loading: only the pinned parts load (a changed byte, the wrong index, a short part,
  another circuit's part are refused), and nothing verifies until every part is in.
- Staging: two-transaction flow for transfer and unshield; another sender cannot write,
  read or finish a staged proof, a swapped part is refused, and the authorized arguments are
  the hashes and public inputs, not the proof bytes.

`fixtures/` holds proofs made with `pq-cli fixtures` from the monorepo and the circuit blobs
(their Keccak matches the pinned digests). The memo-bound transfer's blob and proofs come from
`circuits/build.py`, which recompiles the monorepo's transfer circuit first and checks that
its prover still rebuilds the monorepo's blob byte for byte. `limits/` holds the network settings read from
testnet and mainnet RPCs (`stellar network settings`).
