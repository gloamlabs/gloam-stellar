// Read-only. Export public testnet XDR for the offline Soroban host rehearsal.
import {
  Account,
  Address,
  Networks,
  Operation,
  TransactionBuilder,
  rpc,
  scValToNative,
  xdr,
} from "@stellar/stellar-sdk";
import { readFileSync } from "node:fs";
import { TESTNET } from "./stellar.ts";

const app = JSON.parse(
  readFileSync(
    new URL("../../../experiments/two-input/app-testnet.json", import.meta.url),
    "utf8",
  ),
);
const inventory = JSON.parse(readFileSync(process.argv[2]!, "utf8"));
const server = new rpc.Server(TESTNET.rpcUrl, { timeout: 30000 });
const network = await server.getNetwork();
if (
  network.passphrase !== Networks.TESTNET ||
  Number(network.protocolVersion) !== 30 ||
  inventory.network !== "testnet" ||
  inventory.contract !== app.contract
)
  throw Error("Expected the pinned protocol 30 testnet deployment");
const config = xdr.LedgerKey.configSetting(
  new xdr.LedgerKeyConfigSetting({
    configSettingId: xdr.ConfigSettingId.configSettingStateArchival,
  }),
);
const setting = (await server.getLedgerEntries(config)).entries[0]?.val;
if (
  setting?.type !== "configSetting" ||
  setting.value.type !== "configSettingStateArchival"
)
  throw Error("No TTL config");
const { maxEntryTtl, minTemporaryTtl, minPersistentTtl } = setting.value.value;
const rows = inventory.rows as {
  kind: string;
  contract?: string;
  wasmHash?: string;
  keyXdr?: string;
}[];
const entries = [];
let ledger = 0;
for (let i = 0; i < rows.length; i += 10) {
  const keys = rows.slice(i, i + 10).map((row) =>
    row.kind === "Code"
      ? xdr.LedgerKey.contractCode(
          new xdr.LedgerKeyContractCode({
            hash: Buffer.from(row.wasmHash!, "hex"),
          }),
        )
      : xdr.LedgerKey.contractData(
          new xdr.LedgerKeyContractData({
            contract: Address.fromString(row.contract!).toScAddress(),
            durability: xdr.ContractDataDurability.persistent,
            key:
              row.kind === "Instance"
                ? xdr.ScVal.scvLedgerKeyContractInstance()
                : xdr.ScVal.fromXDR(row.keyXdr!, "base64"),
          }),
        ),
  );
  const batch = await server.getLedgerEntries(...keys);
  ledger = batch.latestLedger;
  if (batch.entries.length !== keys.length)
    throw Error("Missing entry. Refresh inventory while state is live.");
  for (const entry of batch.entries) {
    if (entry.lastModifiedLedgerSeq === undefined || !entry.liveUntilLedgerSeq)
      throw Error("Missing entry metadata");
    const value = new xdr.LedgerEntry({
      lastModifiedLedgerSeq: entry.lastModifiedLedgerSeq,
      data: entry.val,
      ext: xdr.LedgerEntryExt.fromXDR(Buffer.alloc(4)),
    });
    entries.push({
      key: entry.key.toXDR("hex"),
      value: value.toXDR("hex"),
      until: entry.liveUntilLedgerSeq,
    });
  }
}
const calls: { method: string; invocation: string; result: string }[] = [];
async function capture(contract: string, method: string, args: xdr.ScVal[]) {
  const op = Operation.invokeContractFunction({
    contract,
    function: method,
    args,
  });
  const tx = new TransactionBuilder(new Account(app.owner, "0"), {
    fee: "1000",
    networkPassphrase: Networks.TESTNET,
  })
    .addOperation(op)
    .setTimeout(180)
    .build();
  const sim = await server.simulateTransaction(tx);
  if (
    rpc.Api.isSimulationError(sim) ||
    rpc.Api.isSimulationRestore(sim) ||
    !sim.result ||
    op.body.type !== "invokeHostFunction"
  )
    throw Error("Expected live state for " + method);
  calls.push({
    method,
    invocation: op.body.value.hostFunction.toXDR("hex"),
    result: sim.result.retval.toXDR("hex"),
  });
  return scValToNative(sim.result.retval);
}
const start = Buffer.alloc(32);
let cursor = start,
  seen = 0;
let expectedRoot: Buffer | undefined;
do {
  const [count, root, page, next] = await capture(app.contract, "history", [
    xdr.ScVal.scvBytes(cursor),
  ]);
  expectedRoot ??= Buffer.from(root);
  if (
    count !== inventory.count ||
    !expectedRoot.equals(root) ||
    page.length !== Math.min(8, count - seen) ||
    seen >= count ||
    next.length !== 32
  )
    throw Error("History changed. Refresh inventory.");
  seen += page.length;
  cursor = Buffer.from(next);
} while (!cursor.equals(start));
if (seen !== inventory.count) throw Error("Incomplete snapshot");
// The current root lives inside the tree. Old journal roots can legitimately
// age out of the 256-entry window and have no separate storage entries.
if (!expectedRoot || (await capture(app.contract, "is_known_root", [
  xdr.ScVal.scvBytes(expectedRoot),
])) !== true) throw Error("Current journal root is missing from the vault");
// Check every flag individually against the expected value for a settled row.
// These calls are local to the rehearsal, avoiding an RPC per marker.
const methods = new Map([
  ["Spent", "is_spent"],
  ["Seen", "is_seen"],
  ["Asset", "asset"],
]);
for (const row of rows) {
  const method = methods.get(row.kind);
  if (!method) continue;
  const key = xdr.ScVal.fromXDR(row.keyXdr!, "base64");
  if (key.type !== "scvVec" || !key.value?.[1])
    throw Error("Missing key argument");
  const args = [key.value[1]];
  if (method === "asset") await capture(app.contract, method, args);
  else {
    const op = Operation.invokeContractFunction({
      contract: app.contract,
      function: method,
      args,
    });
    if (op.body.type !== "invokeHostFunction") throw Error("Bad invocation");
    calls.push({
      method,
      invocation: op.body.value.hostFunction.toXDR("hex"),
      result: xdr.ScVal.scvBool(true).toXDR("hex"),
    });
  }
}
for (const contract of [
  ...(Object.values(app.verifiers) as string[]),
  app.combine,
  ...(app.payroll ? [app.payroll] : []),
])
  if ((await capture(contract, "ready", [])) !== true)
    throw Error("Verifier unavailable");
console.log(
  JSON.stringify({
    ledger,
    maxEntryTtl,
    minTemporaryTtl,
    minPersistentTtl,
    entries,
    calls,
  }),
);
