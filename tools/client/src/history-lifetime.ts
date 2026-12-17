// Read-only inventory for the app testnet journal. No user wallet or event indexer required.
import { Account, Networks, Operation, TransactionBuilder, rpc, scValToNative, xdr } from "@stellar/stellar-sdk";
import { readFileSync } from "node:fs";
import { TESTNET } from "./stellar.ts";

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
for (let i = 0; i < list.length; i += 50) {
  const { latestLedger, entries } = await server.getLedgerEntries(...list.slice(i, i + 50));
  const live = new Map(entries.map(e => [e.key.toXDR("base64"), e.liveUntilLedgerSeq]));
  for (const key of list.slice(i, i + 50)) {
    const until = live.get(key.toXDR("base64"));
    const remaining = until === undefined ? null : until - latestLedger;
    const action = remaining === null ? "check restoration" : remaining < 500000 ? "extend" : "ok";
    if (key.type === "contractData") {
      const k = key.value.key;
      const instance = k.type === "scvLedgerKeyContractInstance";
      const kind = instance ? "Instance" : scValToNative(k)[0];
      rows.push({ kind, keyXdr: instance ? undefined : k.toXDR("base64"), until, remaining, action });
    } else if (key.type === "contractCode") {
      rows.push({ kind: "Code", wasmHash: app.code_hash, until, remaining, action });
    }
  }
}
if (rows.filter(r => r.kind === "Record").length !== count) throw Error("Missing journal keys");
console.log(JSON.stringify({ network: app.network, contract: app.contract, count, rows }, null, 2));
if (rows.some(r => r.action !== "ok")) process.exitCode = 2;
