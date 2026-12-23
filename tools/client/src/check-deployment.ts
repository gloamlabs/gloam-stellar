// Read-only check of a deployed vault against what was meant to be deployed: every contract
// runs the recorded build, the verifiers are the right circuits and fully loaded, and the
// vault's owner, fee, verifiers and deposit limits are the ones in deployment.json. Sends
// nothing and needs no key.
//
//   node src/check-deployment.ts <deployment.json> [--rpc <url>]
//
// Exit code 0: everything matches. 1: something does not (each mismatch is printed).
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { Account, Address, Keypair, Networks, Operation, TransactionBuilder, rpc, scValToNative, xdr } from "@stellar/stellar-sdk";
import { TESTNET } from "./stellar.ts";

const args = process.argv.slice(2);
const file = args[0];
if (!file || (args.length !== 1 && !(args.length === 3 && args[1] === "--rpc")))
  throw Error("Usage: node src/check-deployment.ts <deployment.json> [--rpc <url>]");
const d = JSON.parse(readFileSync(file, "utf8"));
const build = JSON.parse(readFileSync(new URL("../../../deploy/mainnet/build.json", import.meta.url), "utf8"));
const url = args[2] ?? (d.network === "testnet" ? TESTNET.rpcUrl : process.env.GLOAM_MAINNET_RPC);
if (!url) throw Error("Mainnet: pass --rpc or set GLOAM_MAINNET_RPC");
const passphrase = d.network === "mainnet" ? Networks.PUBLIC : d.network === "testnet" ? Networks.TESTNET : null;
if (!passphrase || d.passphrase !== passphrase) throw Error("deployment.json names an unknown network");

const server = new rpc.Server(url);
const problems: string[] = [];
const fail = (what: string) => problems.push(what);
const same = (what: string, got: unknown, want: unknown) => {
  const g = JSON.stringify(got, (_, v) => (typeof v === "bigint" ? v.toString() : v));
  const w = JSON.stringify(want, (_, v) => (typeof v === "bigint" ? v.toString() : v));
  if (g !== w) fail(`${what}: is ${g}, should be ${w}`);
  else console.log(`ok  ${what}`);
};

if ((await server.getNetwork()).passphrase !== passphrase) throw Error("The RPC is on another network");
const reader = new Account(Keypair.random().publicKey(), "0");
async function call(contract: string, fn: string, callArgs: xdr.ScVal[] = []): Promise<unknown> {
  const tx = new TransactionBuilder(reader, { fee: "100", networkPassphrase: passphrase! })
    .addOperation(Operation.invokeContractFunction({ contract, function: fn, args: callArgs })).setTimeout(120).build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim) || !sim.result) throw Error(`${contract}.${fn}: ${rpc.Api.isSimulationError(sim) ? sim.error.split("\n")[0] : "no result"}`);
  return scValToNative(sim.result.retval);
}

/** SHA-256 of the code a contract runs (fetched from the network), its instance storage, and
 *  how many ledgers its instance has left. */
async function instance(contract: string): Promise<{ wasm: string | null; left: number | null; stored: Map<string, unknown> }> {
  const key = xdr.LedgerKey.contractData(new xdr.LedgerKeyContractData({
    contract: Address.fromString(contract).toScAddress(),
    key: xdr.ScVal.scvLedgerKeyContractInstance(),
    durability: xdr.ContractDataDurability.persistent,
  }));
  const { entries, latestLedger } = await server.getLedgerEntries(key);
  const e = entries[0];
  const stored = new Map<string, unknown>();
  if (!e) return { wasm: null, left: null, stored };
  if (e.val.type === "contractData" && e.val.value.val.type === "scvContractInstance") {
    for (const entry of e.val.value.val.value.storage ?? []) {
      const k = scValToNative(entry.key);
      stored.set(Array.isArray(k) ? k.join(":") : String(k), scValToNative(entry.val));
    }
  }
  const code = await server.getContractWasmByContractId(contract).catch(() => null);
  return {
    wasm: code ? createHash("sha256").update(code).digest("hex") : null,
    left: e.liveUntilLedgerSeq === undefined ? null : e.liveUntilLedgerSeq - latestLedger,
    stored,
  };
}

same("vault build is the recorded one", d.code_hash, build.vault.sha256);
same("verifier build is the recorded one", d.verifier_code_hash, build.verifier.sha256);

const DAY = 17_280;
const lifetimes: [string, number | null][] = [];
const verifiers: [string, string, number][] = [
  ["shield", d.verifiers.shield, 1],
  ["transfer", d.verifiers.transfer, 5],
  ["unshield", d.verifiers.unshield, 3],
  ["combine", d.combine, 6],
  ["payroll", d.payroll, 7],
];
for (const [name, id, circuit] of verifiers) {
  const i = await instance(id);
  same(`${name} verifier runs the verifier build`, i.wasm, d.verifier_code_hash);
  same(`${name} verifier checks circuit ${circuit}`, await call(id, "circuit"), circuit);
  same(`${name} verifier is fully loaded`, await call(id, "ready"), true);
  lifetimes.push([`${name} verifier`, i.left]);
}

const v = await instance(d.contract);
same("vault runs the vault build", v.wasm, d.code_hash);
lifetimes.push(["vault", v.left]);
same("vault owner", await call(d.contract, "owner"), d.owner);
same("vault fee", await call(d.contract, "fee"), { bps: d.fee.bps, recipient: d.fee.recipient });
same("vault verifiers", await call(d.contract, "verifiers"), d.verifiers);
// The vault also names the verifiers of its two prepared paths: two notes, and payroll. A vault
// built with any other contract that answers "circuit 6, ready" would otherwise pass.
same("vault two-input and payroll verifiers", await call(d.contract, "prepared_verifiers"), [d.combine, d.payroll]);
for (const l of d.limits as { asset: string; per_deposit: string; total: string }[]) {
  const s = (await call(d.contract, "asset", [Address.fromString(l.asset).toScVal()])) as { per_deposit: bigint; total: bigint; deposited: bigint };
  same(`deposit limits for ${l.asset}`, { per_deposit: s.per_deposit, total: s.total }, { per_deposit: BigInt(l.per_deposit), total: BigInt(l.total) });
  console.log(`    deposited so far: ${s.deposited}`);
}
const history = (await call(d.contract, "history", [xdr.ScVal.scvBytes(Buffer.alloc(32))])) as [number];
console.log(`    journal records: ${history[0]}`);
for (const [name, left] of lifetimes) {
  if (left === null) fail(`${name}: instance not found (archived?)`);
  else if (left < 30 * DAY) fail(`${name}: only ${(left / DAY).toFixed(1)} days left before archival; run the keeper`);
  else console.log(`ok  ${name} lives ${(left / DAY).toFixed(0)} more days`);
}

if (problems.length) {
  console.error(`\n${problems.length} problem(s):`);
  for (const p of problems) console.error("  " + p);
  process.exit(1);
}
console.log(`\nAll checks passed for ${d.contract} on ${d.network}.`);
