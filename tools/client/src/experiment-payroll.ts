// A payroll on testnet with real proofs: one note pays up to 25 people in one go, each person
// opens their own line, and one of them cashes out. Fresh Friendbot keys only, held in memory.
//
//   node src/experiment-payroll.ts testnet [usdc|xlm] [people] [--verifiers <file>]     (or: make payroll-testnet)
//
// Needs the vault's build (`make build` or `make mainnet`). The prover, the circuit and its
// witness generator are the ones the web app uses, each pinned by SHA-256 (artifacts.ts). The
// verifiers are the app testnet vault's unless a file names others.
import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { Asset, Keypair, scValToNative, type xdr } from "@stellar/stellar-sdk";
import { p256 } from "@noble/curves/nist.js";
import { ml_kem768 } from "@noble/post-quantum/ml-kem.js";
import { loadPayrollFiles, loadProverFiles } from "./artifacts.ts";
import { fromWord, memoInput, randomSecret, toWord } from "./field.ts";
import { makeNote, type Note } from "./note.ts";
import { MAX_LINES, openPayroll, sealPayroll, type OwnKey } from "./payrollMessage.ts";
import { poseidon3 } from "./poseidon.ts";
import { Prover } from "./prover.ts";
import { keccak256 } from "./keccak.ts";
import { Chain, TESTNET } from "./stellar.ts";
import { fundTestnetUsdc, TESTNET_USDC } from "./testnetUsdc.ts";
import { addr, bytes, constructorArgs, u32, vec, Vault, word } from "./vault.ts";
import * as pq from "../vendor/pq-prover.mjs";

const args = process.argv.slice(2);
const flag = args.indexOf("--verifiers");
const verifiersFile = flag >= 0 ? args.splice(flag, 2)[1] : undefined;
const symbol = (args[1] ?? "usdc").toUpperCase();
const people = Number(args[2] ?? MAX_LINES);
if (args[0] !== "testnet" || args.length > 3 || !["XLM", "USDC"].includes(symbol) || (flag >= 0 && !verifiersFile) || !Number.isInteger(people) || people < 1 || people > MAX_LINES) {
  console.error("Usage: node src/experiment-payroll.ts testnet [usdc|xlm] [people, 1 to 25] [--verifiers <file>] (fresh Friendbot accounts)");
  process.exit(2);
}
const root = fileURLToPath(new URL("../../../", import.meta.url));
const file = JSON.parse(await readFile(verifiersFile ?? join(root, "experiments/two-input/app-testnet.json"), "utf8"));
const pinned = (verifiersFile ? file : { ...file.verifiers, combine: file.combine, payroll: file.payroll, verifier_code_hash: file.verifier_code_hash }) as Record<string, string>;
const wasm = await readFile(join(root, "target/wasm32v1-none/release/gloam_vault.wasm"));
const files = await loadPayrollFiles();
assert.ok((await readFile(join(root, "fixtures/payroll.pqc"))).equals(files.blob), "the pinned circuit must be the committed one");

const chain = new Chain(TESTNET);
const [payer, relay, treasury, wallet] = Array.from({ length: 4 }, () => Keypair.random()) as [Keypair, Keypair, Keypair, Keypair];
const asset = (symbol === "USDC" ? TESTNET_USDC : Asset.native()).contractId(TESTNET.passphrase);
const out = join(root, "experiments/payroll/testnet", new Date().toISOString().replace(/[:.]/g, "-"));
await mkdir(out, { recursive: true });
const manifest: Record<string, unknown> = { network: "testnet", status: "running", asset, symbol, people, keys: "Generated for this run, held in memory only. Do not deposit into this vault." };
const save = async () => {
  await writeFile(join(out, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
  await writeFile(join(out, "summary.json"), JSON.stringify(chain.records, null, 2) + "\n");
};
chain.onRecord = async (r) => {
  console.log(`${r.step}: ledger ${r.ledger}, ${r.tx_bytes} bytes, ${r.instructions} instructions, ${(r.fee_charged / 1e7).toFixed(4)} XLM (rent ${(r.rent_fee / 1e7).toFixed(4)}), ${r.hash}`);
  await save();
};
const seconds = (from: number) => Math.round((Date.now() - from) / 100) / 10;

try {
  await Promise.all([payer, relay, treasury, wallet].map((k) => chain.fund(k.publicKey())));
  if (symbol === "USDC") await fundTestnetUsdc(chain, payer, [["payer", payer], ["wallet", wallet], ["treasury", treasury]]);
  const verifiers = { shield: pinned.shield!, transfer: pinned.transfer!, unshield: pinned.unshield! };
  const code = await chain.upload("upload-vault", payer, wasm);
  // A rehearsal names the build it must deploy (tools/rehearse-testnet.sh).
  if (process.env.GLOAM_EXPECT_VAULT_SHA) assert.equal(code.toString("hex"), process.env.GLOAM_EXPECT_VAULT_SHA, "vault build");
  const deployed = await chain.create("deploy-vault", payer, code, [
    ...constructorArgs(payer.publicKey(), verifiers, 50, treasury.publicKey(), [{ asset, perDeposit: 100_000_000n, total: 1_000_000_000n }]),
    addr(pinned.combine!), addr(pinned.payroll!),
  ]);
  Object.assign(manifest, { vault: deployed.id, verifiers, combine: pinned.combine, payroll: pinned.payroll, vault_code_hash: code.toString("hex"), verifier_code_hash: pinned.verifier_code_hash });
  const vault = new Vault(chain, deployed.id, deployed.record.ledger);
  const prover = new Prover({ ...(await loadProverFiles()), prover: files.prover });
  const from = makeNote(10_000_000n, asset);
  await vault.shield("shield", payer, asset, from.amount, await prover.shield(from));

  // The people, and what each is paid: a payslip nobody else can read.
  const team: { own: OwnKey; kem: Uint8Array; note: Note }[] = Array.from({ length: people }, (_, i) => {
    const sk = p256.utils.randomSecretKey(), kem = ml_kem768.keygen();
    return { own: { point: p256.getPublicKey(sk, false), p256: sk, kem: kem.secretKey }, kem: kem.publicKey, note: makeNote(300_000n + BigInt(i) * 1_000n, asset, randomSecret()) };
  });

  const started = Date.now();
  const { tree } = await vault.history();
  const path = tree.path(0);
  const payments = team.map((p) => p.note.commitment);
  const amountChange = from.amount - team.reduce((sum, p) => sum + p.note.amount, 0n);
  const secretChange = randomSecret();
  const change = poseidon3(secretChange, amountChange, from.assetInput);
  const memo = sealPayroll(vault.id, team.map((p) => ({ to: { point: p.own.point, kem: p.kem }, commitment: toWord(p.note.commitment), secret: toWord(p.note.secret), amount: p.note.amount })), new Uint8Array(12));
  const slots = <T,>(f: (i: number) => T, empty: T) => Array.from({ length: MAX_LINES }, (_, i) => (i < people ? f(i) : empty));
  const publicInputs = [tree.root(), from.nullifier, ...slots((i) => payments[i]!, 0n), change, memoInput(memo)];
  const proving = Date.now();
  const proved = await pq.prove("payroll", files.blob, files.witness, {
    root: tree.root(), nullifier: from.nullifier, payments: slots((i) => payments[i]!, 0n), change, memo: memoInput(memo),
    secretIn: from.secret, amountIn: from.amount, asset: from.assetInput, pathElements: path.pathElements, pathIndices: path.pathIndices,
    used: slots(() => 1n, 0n), secretPay: slots((i) => team[i]!.note.secret, 0n), amountPay: slots((i) => team[i]!.note.amount, 0n),
    secretChange, amountChange,
  });
  assert.deepEqual(proved.publicInputs, publicInputs, "the proof must be for this payroll");
  assert.ok(await pq.verify("payroll", proved.proof, publicInputs));
  const proof = Buffer.from(proved.proof);
  Object.assign(manifest, { proof_bytes: proof.length, memo_bytes: memo.length, prove_seconds: seconds(proving) });

  // Sent by an account that is not the payer's, as the relay does.
  const statement = [word(tree.root()), word(from.nullifier), vec(payments.map(word)), word(change)];
  const staged = await vault.stage("stage", relay, proof);
  const prepare: xdr.ScVal[] = [addr(relay.publicKey()), bytes(staged.hash), u32(staged.parts), bytes(staged.tail), ...statement];
  const other = bytes(Buffer.alloc(32, 1));
  assert.match(String(await chain.simulateError(relay.publicKey(), vault.id, "prepare_many", [...prepare, other])), /Error\(Contract, #7\)/, "another message must be refused");
  await chain.invoke("prepare-payroll", relay, vault.id, "prepare_many", [...prepare, bytes(keccak256(memo))]);
  assert.equal((await vault.history()).tree.size, 1, "checking the proof pays nobody");
  const settle = [addr(relay.publicKey()), ...statement, bytes(memo)];
  await chain.invoke("settle-payroll", relay, vault.id, "settle_many", settle, { resendIfStale: true });
  manifest.payroll_seconds = seconds(started);
  assert.ok(await chain.simulateError(relay.publicKey(), vault.id, "settle_many", settle), "a payroll settles once");

  // What the vault kept is enough for everyone to be paid.
  const after = await vault.history();
  assert.equal(after.tree.size, 1 + people + 1);
  assert.equal(after.tree.root(), await vault.root(payer.publicKey()));
  assert.ok(after.spent.has(from.nullifier));
  const [total, , rows] = scValToNative(await chain.read(payer.publicKey(), vault.id, "history", [bytes(Buffer.alloc(32))])) as [number, unknown, unknown[][]];
  assert.equal(total, 2);
  const row = rows[0]!;
  assert.equal(row[0], "Payroll");
  const listed = row[4] as Uint8Array[], stored = new Uint8Array(row[7] as Uint8Array);
  assert.deepEqual(listed.map((w) => fromWord(w)), payments);
  assert.deepEqual(stored, memo);
  const found: (Note & { index: number })[] = [];
  const reading = Date.now();
  for (const [i, p] of team.entries()) {
    const mine = [...openPayroll(vault.id, stored, listed.map((w) => new Uint8Array(w)), p.own)].filter((l) => l !== null);
    assert.equal(mine.length, 1, "each person opens one line");
    const note = makeNote(mine[0]!.amount, asset, fromWord(mine[0]!.secret));
    assert.equal(mine[0]!.line, i);
    assert.equal(note.commitment, payments[i]);
    assert.equal(after.tree.leaf(1 + i), note.commitment);
    found.push({ ...note, index: 1 + i });
  }
  manifest.read_ms_per_person = Math.round((Date.now() - reading) / people);
  // The last person on the list cashes out: their note is as good as any other.
  const paid = found.at(-1)!;
  const balance = async () => BigInt(scValToNative(await chain.read(payer.publicKey(), asset, "balance", [addr(wallet.publicKey())])));
  const before = await balance();
  await vault.unshield("cash-out", relay, await prover.unshield({ root: after.tree.root(), note: paid, path: after.tree.path(paid.index), recipient: wallet.publicKey() }), asset, wallet.publicKey());
  assert.equal((await balance()) - before, paid.amount - (paid.amount * 50n) / 10_000n);
  const steps = chain.records.filter((r) => /^stage-\d|prepare-payroll|settle-payroll/.test(r.step));
  Object.assign(manifest, {
    status: "complete", transactions: steps.length,
    payroll_fee_xlm: steps.reduce((sum, r) => sum + r.fee_charged, 0) / 1e7,
    prepare_instructions: steps.find((r) => r.step === "prepare-payroll")!.instructions,
    checks: ["another message refused", "checking the proof pays nobody", "everyone paid in one transaction", "a payroll settles once", "each person opens exactly their own line from the vault's journal", "the last person cashed out"],
  });
  await save();
  console.log(JSON.stringify(manifest, null, 2));
  const settled = steps.find((r) => r.step === "settle-payroll")!, shown = (x: bigint) => `${Number(x) / 1e7} ${symbol}`;
  console.log([
    "",
    `${people} people paid at once: https://stellar.expert/explorer/testnet/tx/${settled.hash}`,
    `The ledger has ${people} payments and no name or amount. Each person opened only their own line:`,
    ...found.slice(0, 3).map((n, i) => `  person ${i + 1}: ${shown(n.amount)}`),
    `Person ${people} cashed out ${shown(paid.amount)}, less the 0.5% fee: https://stellar.expert/explorer/testnet/tx/${chain.records.at(-1)!.hash}`,
    `Records: ${out}`,
  ].join("\n"));
} catch (e) {
  manifest.status = "failed";
  await save();
  throw e;
}
