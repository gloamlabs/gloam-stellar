// Read-only unless explicitly asked to renew using a disposable Friendbot account.
// No user wallet, local key store, event indexer or production network.
import { Account, Address, Keypair, SorobanDataBuilder, Networks, Operation, TransactionBuilder, rpc, scValToNative, xdr } from "@stellar/stellar-sdk";
import { readFileSync } from "node:fs";
import { TESTNET } from "./stellar.ts";

const renew = process.argv[2] === "--renew-testnet";
if (process.argv.length > 2 && !renew) throw Error("Unknown option");
const app = JSON.parse(readFileSync(new URL("../../../experiments/two-input/app-testnet.json", import.meta.url), "utf8"));
const server = new rpc.Server(TESTNET.rpcUrl);
if (app.network !== "testnet" || (await server.getNetwork()).passphrase !== Networks.TESTNET)
  throw Error("Wrong network");

const keys = new Map<string, xdr.LedgerKey>();
let cursor = Buffer.alloc(32), count = -1, scanned = 0;
do {
  const tx = new TransactionBuilder(new Account(app.owner, "0"), { fee: "1000", networkPassphrase: Networks.TESTNET })
    .addOperation(Operation.invokeContractFunction({ contract: app.contract, function: "history",
      args: [xdr.ScVal.scvBytes(cursor)] })).setTimeout(120).build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim) || !sim.result) throw Error("Cannot read vault. Check archival status and the testnet deployment.");
  const [total, , entries, next] = scValToNative(sim.result.retval);
  if (count === -1) count = total;
  if (count !== total || entries.length !== Math.min(8, total - scanned) || next.length !== 32)
    throw Error("History changed or incomplete. Run the inventory again.");
  scanned += entries.length;
  cursor = Buffer.from(next);
  if (cursor.equals(Buffer.alloc(32)) !== (scanned === count)) throw Error("Invalid page boundary");
  const footprint = sim.transactionData.build().resources.footprint;
  for (const key of [...footprint.readOnly, ...footprint.readWrite]) keys.set(key.toXDR("base64"), key);
} while (scanned < count);

const rows = [];
const list = [...keys.values()];
const due: xdr.LedgerKey[] = [];
for (let i = 0; i < list.length; i += 50) {
  const { latestLedger, entries } = await server.getLedgerEntries(...list.slice(i, i + 50));
  const live = new Map(entries.map(e => [e.key.toXDR("base64"), e.liveUntilLedgerSeq]));
  for (const key of list.slice(i, i + 50)) {
    const until = live.get(key.toXDR("base64"));
    const remaining = until === undefined ? null : until - latestLedger;
    const action = remaining === null ? "check restoration" : remaining < 500000 ? "extend" : "ok";
    if (remaining !== null && remaining < (renew ? 1000000 : 500000)) due.push(key);
    if (key.type === "contractData") {
      if (Address.fromScAddress(key.value.contract).toString() !== app.contract)
        throw Error("Unexpected contract in history");
      const k = key.value.key;
      const instance = k.type === "scvLedgerKeyContractInstance";
      const kind = instance ? "Instance" : scValToNative(k)[0];
      if (!["Tree", "Record", "Instance"].includes(kind)) throw Error("Unexpected storage key");
      rows.push({ kind, keyXdr: instance ? undefined : k.toXDR("base64"), until, remaining, action });
    } else if (key.type === "contractCode") {
      if (key.value.hash.toXDR("hex") !== app.code_hash) throw Error("Unexpected code");
      rows.push({ kind: "Code", wasmHash: app.code_hash, until, remaining, action });
    } else throw Error("Unexpected footprint");
  }
}
if (rows.filter(r => r.kind === "Record").length !== count) throw Error("Missing journal keys");
console.log(JSON.stringify({ network: app.network, contract: app.contract, count, rows }, null, 2));
if (renew && rows.some(r => r.remaining === null)) throw Error("Restore archived entries before renewal");
if (!renew && rows.some(r => r.action !== "ok")) process.exitCode = 2;
if (renew && due.length) {
  const signer = Keypair.random();
  await server.fundAddress(signer.publicKey(), TESTNET.friendbot!);
  for (let i = 0; i < due.length; i += 16) {
    const batch = due.slice(i, i + 16);
    const tx = new TransactionBuilder(await server.getAccount(signer.publicKey()), {
      fee: "1000", networkPassphrase: Networks.TESTNET,
      sorobanData: new SorobanDataBuilder().setReadOnly(batch).build(),
    }).addOperation(Operation.extendFootprintTtl({ extendTo: 1000000 })).setTimeout(120).build();
    const assembled = await server.prepareTransaction(tx);
    if (BigInt(assembled.fee) > 50000000n) throw Error("Renewal exceeds 5 test XLM per batch");
    assembled.sign(signer);
    const hash = Buffer.from(assembled.hash()).toString("hex");
    console.error("Testnet renewal", hash);
    const sent = await server.sendTransaction(assembled);
    if (sent.hash !== hash || sent.status !== "PENDING") throw Error("Check renewal before retrying");
    const result = await server.pollTransaction(hash);
    if (result.status !== "SUCCESS") throw Error("Renewal not confirmed");
    const check = await server.getLedgerEntries(...batch);
    if (check.entries.length !== batch.length ||
        check.entries.some(e => (e.liveUntilLedgerSeq ?? 0) < result.ledger + 999999))
      throw Error("Lifetime did not reach target");
    console.error("Renewed", batch.length, "entries at ledger", result.ledger);
  }
}
