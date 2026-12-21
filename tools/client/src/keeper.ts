// Keep a deployed vault alive: find every storage entry it and its verifiers depend on (code,
// instances, circuit blobs, the tree, listed assets, every journal record and spent or seen
// flag) and extend the ones running low with the network's own TTL extension. Anyone can pay
// for that; it changes no state and needs no authority over the vault.
//
//   node src/keeper.ts <deployment.json> [--rpc <url>]            inspect (read-only)
//   node src/keeper.ts <deployment.json> [--rpc <url>] --renew    extend what is due
//   --min-days <n>                                                 count as due under n days (default 30)
//
// Renewing pays from STELLAR_KEEPER_SECRET on mainnet (an account that only pays rent; it
// holds no role in the vault) and from a fresh Friendbot account on testnet. Spending caps:
// GLOAM_KEEPER_MAX_TX_XLM per transaction (default 150) and GLOAM_KEEPER_MAX_RUN_XLM per run
// (default 500); over either, it stops before sending and says so.
// Exit code 2 from an inspection: something is due.
import { readFileSync } from "node:fs";
import { Account, Address, Keypair, Networks, Operation, SorobanDataBuilder, TransactionBuilder, rpc, scValToNative, xdr } from "@stellar/stellar-sdk";
import { TESTNET } from "./stellar.ts";
import { vaultEntries } from "./renewal.ts";

const DAY = 17_280;
/** Renew an entry once it has under this many ledgers left (the vault's own KEEP_THRESHOLD). */
export const DUE = 30 * DAY;
/** ...up to this many (the vault's KEEP_TTL, and mainnet's minimum for a new entry). */
export const EXTEND_TO = 120 * DAY;
const STROOPS = 10_000_000n;
// At mainnet rent on 21 Dec 2026 (tools/fees.py), taking everything from 30 days back to 120
// costs about 180 XLM: the verifier code about 80 in one transaction, the vault code about 50,
// the blobs about 47. Rent rises with the network's state size, hence the room above that.
const xlm = (name: string, fallback: bigint) => {
  const v = process.env[name];
  if (v === undefined || v === "") return fallback;
  if (!/^[0-9]+$/.test(v)) throw Error(name + " must be a whole number of XLM");
  return BigInt(v);
};
export const MAX_BATCH_XLM = xlm("GLOAM_KEEPER_MAX_TX_XLM", 150n);
export const MAX_RUN_XLM = xlm("GLOAM_KEEPER_MAX_RUN_XLM", 500n);

const usage = "Usage: node src/keeper.ts <deployment.json> [--rpc <url>] [--min-days <n>] [--renew]";
const args = process.argv.slice(2);
const renew = args.includes("--renew");
const option = (name: string) => {
  const i = args.indexOf(name);
  if (i === -1) return undefined;
  const v = args[i + 1];
  if (!v || v.startsWith("--")) throw Error(usage);
  args.splice(i, 2);
  return v;
};
const rpcArg = option("--rpc");
const minDays = option("--min-days");
const rest = args.filter((a) => a !== "--renew");
const file = rest[0];
if (!file || rest.length !== 1) throw Error(usage);
// Renew early with --min-days (say, before a long absence); never past the extension target.
const due = minDays === undefined ? DUE : Number(minDays) * DAY;
if (!Number.isInteger(due) || due <= 0 || due >= EXTEND_TO) throw Error("--min-days must be a whole number of days below 120");
const d = JSON.parse(readFileSync(file, "utf8"));
const passphrase = d.network === "mainnet" ? Networks.PUBLIC : d.network === "testnet" ? Networks.TESTNET : null;
if (!passphrase || d.passphrase !== passphrase) throw Error("deployment.json names an unknown network");
const url = rpcArg ?? (d.network === "testnet" ? TESTNET.rpcUrl : process.env.GLOAM_MAINNET_RPC);
if (!url) throw Error("Mainnet: pass --rpc or set GLOAM_MAINNET_RPC");
const server = new rpc.Server(url);
if ((await server.getNetwork()).passphrase !== passphrase) throw Error("The RPC is on another network");

const reader = new Account(Keypair.random().publicKey(), "0");
const keys = new Map<string, xdr.LedgerKey>();
const addFootprint = (sim: rpc.Api.SimulateTransactionSuccessResponse) => {
  const fp = sim.transactionData.build().resources.footprint;
  for (const key of [...fp.readOnly, ...fp.readWrite]) keys.set(key.toXDR("base64"), key);
};
async function simulate(contract: string, fn: string, callArgs: xdr.ScVal[] = []) {
  const tx = new TransactionBuilder(reader, { fee: "100", networkPassphrase: passphrase! })
    .addOperation(Operation.invokeContractFunction({ contract, function: fn, args: callArgs })).setTimeout(120).build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim) || !sim.result) throw Error(`Cannot read ${contract}.${fn}: archived entries must be restored first`);
  return sim;
}

// The verifiers: ready() reads the instance, the code and every blob part.
const verifiers = new Set<string>([...Object.values(d.verifiers as Record<string, string>), d.combine]);
for (const v of verifiers) {
  const sim = await simulate(v, "ready");
  if (scValToNative(sim.result!.retval) !== true) throw Error("Verifier not ready: " + v);
  addFootprint(sim);
}
// The vault: every page of its journal (instance, code, tree, records).
const records: unknown[] = [];
let cursor = Buffer.alloc(32), count = -1;
do {
  const sim = await simulate(d.contract, "history", [xdr.ScVal.scvBytes(cursor)]);
  const [total, , entries, next] = scValToNative(sim.result!.retval);
  if (!Number.isSafeInteger(total) || !Array.isArray(entries) || !(next instanceof Uint8Array)) throw Error("Invalid history");
  if (count === -1) count = total;
  if (total !== count) throw Error("The journal grew while it was read; run again");
  records.push(...entries);
  cursor = Buffer.from(next);
  addFootprint(sim);
} while (records.length < count);
const assets = (d.limits as { asset: string }[]).map((l) => l.asset);
for (const key of vaultEntries(d.contract, assets, records)) keys.set(key.toXDR("base64"), key);

// What each entry is, and how long it has left.
const codes = new Set([d.code_hash, d.verifier_code_hash]);
const rows: { what: string; left: number | null }[] = [];
const dueKeys: xdr.LedgerKey[] = [];
const archived: string[] = [];
const list = [...keys.values()];
for (let i = 0; i < list.length; i += 50) {
  const slice = list.slice(i, i + 50);
  const { latestLedger, entries } = await server.getLedgerEntries(...slice);
  const until = new Map(entries.map((e) => [e.key.toXDR("base64"), e.liveUntilLedgerSeq]));
  for (const key of slice) {
    let what: string;
    if (key.type === "contractCode") {
      const hash = key.value.hash.toXDR("hex");
      if (!codes.has(hash)) throw Error("Unexpected code " + hash);
      what = "Code " + hash.slice(0, 8);
    } else if (key.type === "contractData") {
      const c = Address.fromScAddress(key.value.contract).toString();
      const k = key.value.key;
      const kind = k.type === "scvLedgerKeyContractInstance" ? "Instance" : String(scValToNative(k)[0]);
      const allowed = c === d.contract ? ["Instance", "Tree", "Record", "Asset", "Seen", "Spent"] : verifiers.has(c) ? ["Instance", "Blob"] : [];
      if (!allowed.includes(kind) || key.value.durability !== xdr.ContractDataDurability.persistent) throw Error(`Unexpected entry ${kind} of ${c}`);
      what = `${kind} ${c.slice(0, 6)}`;
    } else throw Error("Unexpected footprint entry");
    const u = until.get(key.toXDR("base64"));
    const left = u === undefined ? null : u - latestLedger;
    rows.push({ what, left });
    if (left === null || left <= 0) archived.push(what);
    else if (left < due) dueKeys.push(key);
  }
}
const blobs = rows.filter((r) => r.what.startsWith("Blob")).length;
const instances = rows.filter((r) => r.what.startsWith("Instance")).length;
if (instances !== verifiers.size + 1 || blobs < verifiers.size || rows.filter((r) => r.what.startsWith("Tree")).length !== 1)
  throw Error("Incomplete storage footprint");
if (rows.filter((r) => r.what.startsWith("Record")).length !== count) throw Error("Missing journal records");
const least = Math.min(...rows.map((r) => r.left ?? 0));
console.log(JSON.stringify({ network: d.network, contract: d.contract, records: count, entries: rows.length, due: dueKeys.length, archived, leastDaysLeft: +(least / DAY).toFixed(1) }, null, 2));
if (archived.length) throw Error("Archived entries: restore them before anything else (" + archived.join(", ") + ")");
if (!renew) {
  if (dueKeys.length) process.exitCode = 2;
  process.exit();
}
if (!dueKeys.length) process.exit();

// Renew: code and blobs one per transaction (they are large), the rest sixteen at a time.
let signer: Keypair;
if (d.network === "mainnet") {
  const secret = process.env.STELLAR_KEEPER_SECRET;
  if (!secret) throw Error("Set STELLAR_KEEPER_SECRET to the keeper account's secret");
  signer = Keypair.fromSecret(secret);
} else {
  signer = Keypair.random();
  await server.fundAddress(signer.publicKey(), TESTNET.friendbot!);
}
const heavy = (k: xdr.LedgerKey) => k.type === "contractCode" ||
  (k.type === "contractData" && k.value.key.type === "scvVec" && scValToNative(k.value.key)[0] === "Blob");
const batches = dueKeys.filter(heavy).map((k) => [k]);
const small = dueKeys.filter((k) => !heavy(k));
for (let i = 0; i < small.length; i += 16) batches.push(small.slice(i, i + 16));
/** Retry what an overloaded RPC turns away (it changes nothing), up to five times. */
async function busy<T>(f: () => Promise<T>): Promise<T> {
  for (let i = 0; ; i++) {
    try {
      return await f();
    } catch (e) {
      const code = (e as { code?: number }).code;
      if (i === 4 || (code !== -32004 && code !== 429)) throw e;
      await new Promise((r) => setTimeout(r, 3000 * (i + 1)));
    }
  }
}
let spent = 0n;
for (const batch of batches) {
  const tx = new TransactionBuilder(await server.getAccount(signer.publicKey()), {
    fee: "1000", networkPassphrase: passphrase,
    sorobanData: new SorobanDataBuilder().setReadOnly(batch).build(),
  }).addOperation(Operation.extendFootprintTtl({ extendTo: EXTEND_TO })).setTimeout(120).build();
  const ready = await busy(() => server.prepareTransaction(tx));
  const fee = BigInt(ready.fee);
  if (fee > MAX_BATCH_XLM * STROOPS) throw Error(`One renewal would cost ${fee} stroops, over ${MAX_BATCH_XLM} XLM: stopped`);
  if (spent + fee > MAX_RUN_XLM * STROOPS) throw Error(`This run would pass ${MAX_RUN_XLM} XLM: stopped after ${spent} stroops`);
  ready.sign(signer);
  const hash = Buffer.from(ready.hash()).toString("hex");
  const sent = await server.sendTransaction(ready);
  if (sent.status !== "PENDING") throw Error(`Renewal ${hash} not accepted (${sent.status}); check it before running again`);
  const result = await server.pollTransaction(hash);
  if (result.status !== "SUCCESS") throw Error(`Renewal ${hash} not confirmed`);
  spent += fee;
  const check = await server.getLedgerEntries(...batch);
  if (check.entries.length !== batch.length || check.entries.some((e) => (e.liveUntilLedgerSeq ?? 0) < result.ledger + EXTEND_TO - 1))
    throw Error(`Renewal ${hash} landed but an entry did not reach its target`);
  console.error(`renewed ${batch.length} entries, tx ${hash}, ${fee} stroops`);
}
console.error(`Renewed ${dueKeys.length} entries for ${spent} stroops (${Number(spent) / 1e7} XLM)`);
