// Keep a deployed vault alive: find every storage entry it and its verifiers depend on (code,
// instances, circuit blobs, the tree, listed assets, every journal record and spent or seen
// flag) and extend the ones running low with the network's own TTL extension. Anyone can pay
// for that; it changes no state and needs no authority over the vault.
//
//   node src/keeper.ts <deployment.json> [--rpc <url>]            inspect (read-only)
//   node src/keeper.ts <deployment.json> [--rpc <url>] --renew    extend what is due
//   node src/keeper.ts <deployment.json> [--rpc <url>] --restore  also bring back what was archived
//   --min-days <n>                                                 count as due under n days (default 45)
//   --tree-alert <percent>                                         how full the tree may be (default 50)
//
// The tree holds 1,048,576 notes for the life of the vault and cannot be emptied or replaced; when
// it is full, deposits and private sends stop and only cash outs go on. Past the alert the run
// fails until the figure is raised, so a new vault is started long before that.
//
// Renewing pays from STELLAR_KEEPER_SECRET on mainnet (an account that only pays rent; it
// holds no role in the vault) and from a fresh Friendbot account on testnet. Spending caps:
// GLOAM_KEEPER_MAX_TX_XLM per transaction (default 150) and GLOAM_KEEPER_MAX_RUN_XLM per run
// (default 500). A batch over the first is skipped and the run goes on; past the second it stops.
// The code, instances, blobs, tree and assets are renewed first, before the journal is read, and
// nothing that goes wrong with one part stops the rest. Exit code 1: something needs a person
// (an archived entry, a skipped batch, a failed read or send, a filling tree). Exit code 2 from an
// inspection: something is due.
import { readFileSync } from "node:fs";
import { Account, Address, Keypair, Networks, Operation, SorobanDataBuilder, TransactionBuilder, rpc, scValToNative, xdr } from "@stellar/stellar-sdk";
import { TESTNET } from "./stellar.ts";
import { vaultEntries } from "./renewal.ts";

const DAY = 17_280;
/** Renew an entry once it has under this many ledgers left: 15 days before the vault's own
 *  30-day mark, so a user's call never finds the vault due and pays its renewal. */
export const DUE = 45 * DAY;
/** ...up to this many (the vault's KEEP_TTL, and mainnet's minimum for a new entry). */
export const EXTEND_TO = 120 * DAY;
const STROOPS = 10_000_000n;
/** Notes the vault's tree holds (contracts/gloam-vault/src/tree.rs: DEPTH 20). */
const CAPACITY = 1 << 20;
// At mainnet rent on 21 Dec 2026 (tools/fees.py), taking everything from 30 days back to 120
// costs about 200 XLM (from 45 days, about 165): the verifier code about 80 in one transaction,
// the vault code about 50, the blobs about 65. Rent rises with the network's state size, hence
// the room above that.
const xlm = (name: string, fallback: bigint) => {
  const v = process.env[name];
  if (v === undefined || v === "") return fallback;
  if (!/^[0-9]+$/.test(v)) throw Error(name + " must be a whole number of XLM");
  return BigInt(v);
};
export const MAX_BATCH_XLM = xlm("GLOAM_KEEPER_MAX_TX_XLM", 150n);
export const MAX_RUN_XLM = xlm("GLOAM_KEEPER_MAX_RUN_XLM", 500n);

const usage = "Usage: node src/keeper.ts <deployment.json> [--rpc <url>] [--min-days <n>] [--tree-alert <percent>] [--renew | --restore]";
const args = process.argv.slice(2);
const restore = args.includes("--restore");
const renew = restore || args.includes("--renew");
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
const treeAlert = Number(option("--tree-alert") ?? 50);
if (!(treeAlert > 0 && treeAlert <= 100)) throw Error("--tree-alert must be a percentage above 0, up to 100");
const rest = args.filter((a) => a !== "--renew" && a !== "--restore");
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

const reader = new Account(Keypair.random().publicKey(), "0");
const problems: string[] = [];
const fail = (what: string) => {
  problems.push(what);
  console.error("problem: " + what);
};
const byId = (m: Map<string, xdr.LedgerKey>, ks: xdr.LedgerKey[]) => { for (const k of ks) m.set(k.toXDR("base64"), k); };
const footprint = (sim: rpc.Api.SimulateTransactionSuccessResponse) => {
  const fp = sim.transactionData.build().resources.footprint;
  return [...fp.readOnly, ...fp.readWrite];
};
async function simulate(contract: string, fn: string, callArgs: xdr.ScVal[] = []) {
  const tx = new TransactionBuilder(reader, { fee: "100", networkPassphrase: passphrase! })
    .addOperation(Operation.invokeContractFunction({ contract, function: fn, args: callArgs })).setTimeout(120).build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim) || !sim.result) throw Error(`Cannot read ${contract}.${fn}`);
  return sim;
}
const dataKey = (contract: string, key: xdr.ScVal) => xdr.LedgerKey.contractData(new xdr.LedgerKeyContractData({
  contract: Address.fromString(contract).toScAddress(), key, durability: xdr.ContractDataDurability.persistent,
}));
const instanceKey = (contract: string) => dataKey(contract, xdr.ScVal.scvLedgerKeyContractInstance());
const codeKey = (hash: string) => xdr.LedgerKey.contractCode(new xdr.LedgerKeyContractCode({ hash: Buffer.from(hash, "hex") }));

// The core: what every payment needs, found without the journal. Each verifier's ready() reads
// its instance, code and every blob part; the vault's instance, code, tree and listed assets are
// named directly.
const core = new Map<string, xdr.LedgerKey>();
const verifiers = new Set<string>([...Object.values(d.verifiers as Record<string, string>), d.combine, d.payroll]);
for (const v of verifiers) {
  try {
    const sim = await simulate(v, "ready");
    if (scValToNative(sim.result!.retval) !== true) fail("verifier not ready: " + v);
    byId(core, footprint(sim));
  } catch {
    fail(`cannot read verifier ${v}; renewing its instance and code only`);
    byId(core, [instanceKey(v), codeKey(d.verifier_code_hash)]);
  }
}
const assets = (d.limits as { asset: string }[]).map((l) => l.asset);
byId(core, [instanceKey(d.contract), codeKey(d.code_hash), dataKey(d.contract, xdr.ScVal.scvVec([xdr.ScVal.scvSymbol("Tree")]))]);
byId(core, vaultEntries(d.contract, assets, []));
// Cash outs to other chains (contracts/gloam-exit-factory), where the deployment has them: the
// factory and both codes. An exit is used once and is left to lapse.
const exits = d.exit as { factory: string; factory_code_hash: string; exit_code_hash: string } | undefined;
if (exits) byId(core, [instanceKey(exits.factory), codeKey(exits.factory_code_hash), codeKey(exits.exit_code_hash)]);

// What each entry is, and how long it has left.
const codes = new Set([d.code_hash, d.verifier_code_hash, ...(exits ? [exits.factory_code_hash, exits.exit_code_hash] : [])]);
type Row = { key: xdr.LedgerKey; what: string; left: number | null };
async function classify(keys: Map<string, xdr.LedgerKey>): Promise<Row[]> {
  const rows: Row[] = [];
  const list = [...keys.values()];
  for (let i = 0; i < list.length; i += 50) {
    const slice = list.slice(i, i + 50);
    const { latestLedger, entries } = await busy(() => server.getLedgerEntries(...slice));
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
        const allowed = c === d.contract ? ["Instance", "Tree", "Record", "Asset", "Seen", "Spent"] : verifiers.has(c) ? ["Instance", "Blob"] : c === exits?.factory ? ["Instance"] : [];
        if (!allowed.includes(kind) || key.value.durability !== xdr.ContractDataDurability.persistent) throw Error(`Unexpected entry ${kind} of ${c}`);
        what = `${kind} ${c.slice(0, 6)}`;
      } else throw Error("Unexpected footprint entry");
      const u = until.get(key.toXDR("base64"));
      rows.push({ key, what, left: u === undefined ? null : u - latestLedger });
    }
  }
  return rows;
}
const isDue = (r: Row) => r.left !== null && r.left > 0 && r.left < due;
const isArchived = (r: Row) => r.left === null || r.left <= 0;

// Sending: one account pays, asked for only when there is something to send.
const heavy = (k: xdr.LedgerKey) => k.type === "contractCode" ||
  (k.type === "contractData" && k.value.key.type === "scvVec" && scValToNative(k.value.key)[0] === "Blob");
let spent = 0n, renewed = 0, restored = 0, stopped = false;
let signer: Keypair | undefined;
async function payer(): Promise<Keypair> {
  if (signer) return signer;
  if (d.network === "mainnet") {
    const secret = process.env.STELLAR_KEEPER_SECRET;
    if (!secret) throw Error("Set STELLAR_KEEPER_SECRET to the keeper account's secret");
    return (signer = Keypair.fromSecret(secret));
  }
  const fresh = Keypair.random();
  await server.fundAddress(fresh.publicKey(), TESTNET.friendbot!);
  return (signer = fresh);
}
/** Extend these entries, or restore archived ones: code and blobs one per transaction (they are
 *  large), the rest sixteen at a time. */
async function send(keys: xdr.LedgerKey[], how: "renewal" | "restore") {
  const batches = keys.filter(heavy).map((k) => [k]);
  const small = keys.filter((k) => !heavy(k));
  for (let i = 0; i < small.length; i += 16) batches.push(small.slice(i, i + 16));
  for (const batch of batches) {
    if (stopped) return;
    try {
      const from = await payer();
      const data = new SorobanDataBuilder();
      const tx = new TransactionBuilder(await busy(() => server.getAccount(from.publicKey())), {
        fee: "1000", networkPassphrase: passphrase!,
        sorobanData: (how === "renewal" ? data.setReadOnly(batch) : data.setReadWrite(batch)).build(),
      }).addOperation(how === "renewal" ? Operation.extendFootprintTtl({ extendTo: EXTEND_TO }) : Operation.restoreFootprint({})).setTimeout(120).build();
      const ready = await busy(() => server.prepareTransaction(tx));
      const fee = BigInt(ready.fee);
      if (fee > MAX_BATCH_XLM * STROOPS) {
        fail(`skipped ${batch.length} entries: the ${how} would cost ${Number(fee) / 1e7} XLM, over ${MAX_BATCH_XLM} XLM (raise GLOAM_KEEPER_MAX_TX_XLM if rent rose)`);
        continue;
      }
      if (spent + fee > MAX_RUN_XLM * STROOPS) {
        fail(`stopped: this run would pass ${MAX_RUN_XLM} XLM after ${Number(spent) / 1e7} XLM`);
        stopped = true;
        return;
      }
      ready.sign(from);
      const hash = Buffer.from(ready.hash()).toString("hex");
      const sent = await server.sendTransaction(ready);
      if (sent.status !== "PENDING") {
        fail(`${how} ${hash} not accepted (${sent.status})`);
        continue;
      }
      // From here it may land whatever the answers say, so it counts against the run's cap.
      spent += fee;
      const result = await server.pollTransaction(hash);
      if (result.status !== "SUCCESS") {
        fail(`${how} ${hash} not confirmed (${result.status})`);
        continue;
      }
      const check = await busy(() => server.getLedgerEntries(...batch));
      const until = how === "renewal" ? result.ledger + EXTEND_TO - 1 : result.ledger + 1;
      if (check.entries.length !== batch.length || check.entries.some((e) => (e.liveUntilLedgerSeq ?? 0) < until))
        fail(`${how} ${hash} landed but an entry did not reach its target`);
      else if (how === "renewal") renewed += batch.length;
      else restored += batch.length;
      console.error(`${how === "renewal" ? "renewed" : "restored"} ${batch.length} entries, tx ${hash}, ${fee} stroops`);
    } catch (e) {
      fail(`a ${how} of ${batch.length} entries failed: ${(e as Error).message}`);
    }
  }
}
/** Look at one part of what the vault depends on, and in a renewing run renew it. */
async function part(name: string, keys: Map<string, xdr.LedgerKey>): Promise<Row[]> {
  let rows: Row[];
  try {
    rows = await classify(keys);
    if (restore && rows.some(isArchived)) {
      await send(rows.filter(isArchived).map((r) => r.key), "restore");
      rows = await classify(keys);
    }
  } catch (e) {
    fail(`${name} not looked at (${(e as Error).message})`);
    return [];
  }
  // An archived entry cannot be extended, only restored (--restore, or the next call that uses it).
  const archived = rows.filter(isArchived);
  if (archived.length) fail("archived, restore needed: " + archived.map((r) => r.what).join(", "));
  if (renew) await send(rows.filter(isDue).map((r) => r.key), "renewal");
  return rows;
}

const coreRows = await part("the core", core);
const count_ = (p: string) => coreRows.filter((r) => r.what.startsWith(p)).length;
if (coreRows.length && (count_("Instance") !== verifiers.size + (exits ? 2 : 1) || count_("Blob") < verifiers.size || count_("Tree") !== 1 || count_("Code") !== (exits ? 4 : 2)))
  fail("the core footprint is incomplete");

// How much of the tree is used.
let treeUsed: number | null = null;
try {
  const next = scValToNative((await simulate(d.contract, "next_index")).result!.retval);
  if (!Number.isSafeInteger(next) || next < 0) throw Error("invalid next_index");
  treeUsed = +((next / CAPACITY) * 100).toFixed(2);
  if (treeUsed >= treeAlert) fail(`the tree is ${treeUsed}% full (${next} of ${CAPACITY} notes): start the next vault, then raise --tree-alert`);
} catch (e) {
  fail(`tree not read (${(e as Error).message})`);
}

// The journal, newest first. The read follows each record's link to the one before, so
// payments landing meanwhile only add newer records, which this run does not need.
const journal = new Map<string, xdr.LedgerKey>();
let count = -1;
try {
  const records: unknown[] = [];
  const zero = Buffer.alloc(32);
  let cursor = zero;
  do {
    const sim = await simulate(d.contract, "history", [xdr.ScVal.scvBytes(cursor)]);
    const [total, , entries, next] = scValToNative(sim.result!.retval);
    if (!Number.isSafeInteger(total) || !Array.isArray(entries) || !(next instanceof Uint8Array)) throw Error("invalid history");
    if (count === -1) count = total;
    records.push(...entries);
    cursor = Buffer.from(next);
    for (const k of footprint(sim)) if (!core.has(k.toXDR("base64"))) journal.set(k.toXDR("base64"), k);
  } while (!cursor.equals(zero) && records.length <= count);
  if (records.length !== count) throw Error(`read ${records.length} journal records, the vault counts ${count}`);
  for (const k of vaultEntries(d.contract, assets, records)) if (!core.has(k.toXDR("base64"))) journal.set(k.toXDR("base64"), k);
} catch (e) {
  fail(`journal not read (${(e as Error).message}); renewing the core only`);
  journal.clear();
}

const journalRows = await part("the journal", journal);
const all = [...coreRows, ...journalRows];
const live = all.filter((r) => r.left !== null && r.left > 0).map((r) => r.left!);
console.log(JSON.stringify({
  network: d.network, contract: d.contract, records: count, entries: all.length,
  due: all.filter(isDue).length, archived: all.filter(isArchived).map((r) => r.what), treeUsedPercent: treeUsed,
  leastDaysLeft: live.length ? +(Math.min(...live) / DAY).toFixed(1) : null,
}, null, 2));
if (!renew) {
  process.exitCode = problems.length ? 1 : all.some(isDue) ? 2 : 0;
  process.exit();
}

console.error(`Renewed ${renewed} entries${restored ? ` and restored ${restored}` : ""} for ${spent} stroops (${Number(spent) / 1e7} XLM)`);
if (problems.length) {
  console.error(`\n${problems.length} problem(s) need a look.`);
  process.exitCode = 1;
}
