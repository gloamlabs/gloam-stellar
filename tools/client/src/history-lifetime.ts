// Read-only unless explicitly asked to renew using a disposable Friendbot account.
// No user wallet, local key store, event indexer or production network.
import { Account, Address, Keypair, SorobanDataBuilder, Networks, Operation, TransactionBuilder, rpc, scValToNative, xdr } from "@stellar/stellar-sdk";
import { readFileSync } from "node:fs";
import { TESTNET } from "./stellar.ts";

import { mode, plan, TARGET, vaultEntries } from "./renewal.ts";
const run = mode(process.argv.slice(2));
const renew = run !== "inspect";
// STELLAR_VAULT: app (the current app vault), december (the one before payroll, 19 to 23
// December), previous (the 17 December one) or legacy (the first). The app opens the last three
// for withdrawal only. STELLAR_LEGACY=1 still means legacy.
const FILES = { app: "app-testnet.json", december: "december-testnet.json", previous: "previous-testnet.json", legacy: "legacy-testnet.json" } as const;
const which = process.env.STELLAR_VAULT ?? (process.env.STELLAR_LEGACY === "1" ? "legacy" : "app");
if (!(which in FILES)) throw Error("STELLAR_VAULT must be app, december, previous or legacy");
const legacy = which === "legacy";
const file = FILES[which as keyof typeof FILES];
const app = JSON.parse(readFileSync(new URL("../../../experiments/two-input/" + file, import.meta.url), "utf8"));
const server = new rpc.Server(TESTNET.rpcUrl);
if (app.network !== "testnet" || (await server.getNetwork()).passphrase !== Networks.TESTNET)
  throw Error("Wrong network");

const keys = new Map<string, xdr.LedgerKey>();
const records: unknown[] = [];
const verifiers = new Set<string>([...Object.values(app.verifiers as Record<string, string>), app.combine, ...(app.payroll ? [app.payroll] : [])]);
// The first two vaults reuse the phase-one shield and cash-out verifiers (code a5b5a7e2);
// the later ones have all their verifiers from one build.
const codes = new Set([app.code_hash,
  ...(which === "app" || which === "december" ? [] : ["a5b5a7e29cc0ee9c1c1731672aabb78d6ad55d4896dcf58c2fbf5d4c80a8ab35"]),
  legacy ? "7bd58fe23657837c00d115744480c6771438deef2cef4c495dbbefecaa60ed2b" : app.verifier_code_hash]);
for (const contract of verifiers) {
  const tx = new TransactionBuilder(new Account(app.owner, "0"), { fee: "1000", networkPassphrase: Networks.TESTNET })
    .addOperation(Operation.invokeContractFunction({ contract, function: "ready", args: [] })).setTimeout(120).build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim) || !sim.result || scValToNative(sim.result.retval) !== true)
    throw Error("Verifier unavailable: " + contract);
  const footprint = sim.transactionData.build().resources.footprint;
  for (const key of [...footprint.readOnly, ...footprint.readWrite]) keys.set(key.toXDR("base64"), key);
}
let cursor = Buffer.alloc(32), count = -1, scanned = 0;
do {
  const tx = new TransactionBuilder(new Account(app.owner, "0"), { fee: "1000", networkPassphrase: Networks.TESTNET })
    .addOperation(Operation.invokeContractFunction({ contract: app.contract, function: "history",
      args: [xdr.ScVal.scvBytes(cursor)] })).setTimeout(120).build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim) || !sim.result) throw Error("Cannot read vault. Check archival status and the testnet deployment.");
  const [total, , entries, next] = scValToNative(sim.result.retval);
  if (!Number.isSafeInteger(total) || total < 0 || total > 2 ** 21 || !Array.isArray(entries) || !(next instanceof Uint8Array))
    throw Error("Invalid history");
  records.push(...entries);
  if (count === -1) count = total;
  // A page is up to 8 records, and fewer when one is a payroll (the vault's `history`).
  if (count !== total || entries.length > Math.min(8, total - scanned) || (!entries.length && scanned < total) || next.length !== 32)
    throw Error("History changed or incomplete. Run the inventory again.");
  scanned += entries.length;
  cursor = Buffer.from(next);
  if (cursor.equals(Buffer.alloc(32)) !== (scanned === count)) throw Error("Invalid page boundary");
  const footprint = sim.transactionData.build().resources.footprint;
  for (const key of [...footprint.readOnly, ...footprint.readWrite]) keys.set(key.toXDR("base64"), key);
} while (scanned < count);

for (const key of vaultEntries(app.contract, Object.values(app.assets), records, legacy)) keys.set(key.toXDR("base64"), key);
const rows = [];
const list = [...keys.values()];
const due: xdr.LedgerKey[] = [];
for (let i = 0; i < list.length; i += 50) {
  const { latestLedger, entries } = await server.getLedgerEntries(...list.slice(i, i + 50));
  const live = new Map(entries.map(e => [e.key.toXDR("base64"), e.liveUntilLedgerSeq]));
  for (const key of list.slice(i, i + 50)) {
    const until = live.get(key.toXDR("base64"));
    const remaining = until === undefined ? null : until - latestLedger;
    const action = plan(remaining, run);
    if (action === "extend") due.push(key);
    if (key.type === "contractData") {
      const contract = Address.fromScAddress(key.value.contract).toString();
      if (contract !== app.contract && !verifiers.has(contract))
        throw Error("Unexpected contract in history");
      const k = key.value.key;
      const instance = k.type === "scvLedgerKeyContractInstance";
      const kind = instance ? "Instance" : scValToNative(k)[0];
      const allowed = contract === app.contract ? ["Tree", "Record", "Instance", "Asset", "Seen", "Spent", ...(legacy ? ["Root"] : [])] : ["Instance", "Blob"];
      if (!allowed.includes(kind) || key.value.durability !== xdr.ContractDataDurability.persistent) throw Error("Unexpected storage key");
      rows.push({ contract, kind, keyXdr: instance ? undefined : k.toXDR("base64"), until, remaining, action });
    } else if (key.type === "contractCode") {
      const wasmHash = key.value.hash.toXDR("hex");
      if (!codes.has(wasmHash)) throw Error("Unexpected code");
      rows.push({ kind: "Code", wasmHash, until, remaining, action });
    } else throw Error("Unexpected footprint");
  }
}
if (rows.filter(r => r.kind === "Blob").length !== (app.payroll ? 10 : 7) ||
    rows.filter(r => r.kind === "Instance").length !== verifiers.size + 1 ||
    rows.filter(r => r.kind === "Code").length !== codes.size ||
    rows.filter(r => r.kind === "Tree").length !== 1) throw Error("Incomplete app storage footprint");
if (rows.filter(r => r.kind === "Record").length !== count) throw Error("Missing journal keys");
console.log(JSON.stringify({ network: app.network, contract: app.contract, count, rows }, null, 2));
if (renew && rows.some(r => r.action === "check restoration")) throw Error("Restore archived entries before renewal");
if (!renew && rows.some(r => r.action !== "ok")) process.exitCode = 2;
if (renew && due.length) {
  const signer = Keypair.random();
  await server.fundAddress(signer.publicKey(), TESTNET.friendbot!);
  // Keep large WASM and verifier chunks separate from ordinary journal batches.
  const heavy = (key: xdr.LedgerKey) => key.type === "contractCode" ||
    (key.type === "contractData" && key.value.key.type === "scvVec" && scValToNative(key.value.key)[0] === "Blob");
  const small = due.filter(k => !heavy(k));
  const batches = due.filter(heavy).map(k => [k]);
  for (let i = 0; i < small.length; i += 16) batches.push(small.slice(i, i + 16));
  for (const batch of batches) {
    const tx = new TransactionBuilder(await server.getAccount(signer.publicKey()), {
      fee: "1000", networkPassphrase: Networks.TESTNET,
      sorobanData: new SorobanDataBuilder().setReadOnly(batch).build(),
    }).addOperation(Operation.extendFootprintTtl({ extendTo: TARGET })).setTimeout(120).build();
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
        check.entries.some(e => (e.liveUntilLedgerSeq ?? 0) < result.ledger + TARGET - 1))
      throw Error("Lifetime did not reach target");
    console.error("Renewed", batch.length, "entries at ledger", result.ledger);
  }
}
