// Witness checks and the fixture witness for transfer_memo. Synthetic notes only; no wallet state,
// keys or network access. Run by build.py after circom; writes into build/.
import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { NoteTree } from "../tools/client/src/tree.ts";
import { poseidon2, poseidon3 } from "../tools/client/src/poseidon.ts";
import { FIELD_ORDER, memoInput } from "../tools/client/src/field.ts";

const require = createRequire(import.meta.url);
const dir = new URL("./build/", import.meta.url);
const builder = require("./build/transfer_memo_js/witness_calculator.js");
const calc = await builder(await readFile(new URL("transfer_memo_js/transfer_memo.wasm", dir)));

type Note = { amount: bigint; secret: bigint; asset: bigint; commitment: bigint; nullifier: bigint };
const note = (amount: bigint, secret: bigint, asset = 123n): Note => {
  const commitment = poseidon3(secret, amount, asset);
  return { amount, secret, asset, commitment, nullifier: poseidon2(secret, commitment) };
};
/** The fixture's payment message: any bytes; the proof binds their Keccak word. */
export const FIXTURE_MEMO = new TextEncoder().encode("gloam transfer_memo fixture");

function input(a = note(100n, 101n), pay = 60n, change = 40n, memo = FIXTURE_MEMO) {
  const tree = new NoteTree();
  tree.insert(0x4444n);
  tree.insert(a.commitment);
  const path = tree.path(1);
  return {
    root: tree.root(), nullifier: a.nullifier,
    newCommitment0: poseidon3(201n, pay, a.asset), newCommitment1: poseidon3(202n, change, a.asset),
    memo: memoInput(memo),
    secretIn: a.secret, amountIn: a.amount, asset: a.asset,
    pathElements: path.pathElements, pathIndices: path.pathIndices,
    secretPay: 201n, amountPay: pay, secretChange: 202n, amountChange: change,
  };
}

const good = input();
const witness = await calc.calculateWitness(good, true);
assert.deepEqual(witness.slice(1, 6), [good.root, good.nullifier, good.newCommitment0, good.newCommitment1, good.memo]);
assert.ok(good.memo < 1n << 253n && good.memo < FIELD_ORDER);
await writeFile(new URL("transfer_memo.wtns", dir), Buffer.from(await calc.calculateWTNSBin(good, true)));

const checks: string[] = ["100 pays 60 with 40 change", "the memo word is public input 5"];
// Any message is a valid witness; only the proof's public input decides which one lands.
for (const [label, v] of [
  ["empty message", input(undefined, undefined, undefined, new Uint8Array())],
  ["8,192-byte message", input(undefined, undefined, undefined, new Uint8Array(8192).fill(7))],
  ["exact payment, zero change", input(undefined, 100n, 0n)],
] as const) {
  const w = await calc.calculateWitness(v, true);
  assert.equal(w[5], v.memo);
  checks.push(label);
}
// The transfer statement itself is unchanged: the monorepo circuit's refusals still hold.
const invalid: [string, ReturnType<typeof input>][] = [
  ["value creation", input(undefined, 61n, 40n)],
  ["value destruction", input(undefined, 59n, 40n)],
  ["field-wrapped conservation", input(undefined, FIELD_ORDER - 1n, 101n)],
  ["zero input secret", input(note(100n, 0n))],
];
function changed(label: string, edit: (v: ReturnType<typeof input>) => void) {
  const v = input();
  edit(v);
  invalid.push([label, v]);
}
changed("unknown root", (v) => v.root++);
changed("forged nullifier", (v) => v.nullifier++);
changed("wrong path", (v) => v.pathElements[3]++);
changed("non-boolean path index", (v) => (v.pathIndices[0] = 2));
changed("payment for another asset", (v) => (v.newCommitment0 = poseidon3(201n, 60n, 124n)));
changed("zero payment secret", (v) => {
  v.secretPay = 0n;
  v.newCommitment0 = poseidon3(0n, v.amountPay, v.asset);
});
for (const [label, v] of invalid) {
  await assert.rejects(() => calc.calculateWitness(v, true), undefined, label);
  checks.push(`refused: ${label}`);
}
await writeFile(new URL("witness-checks.json", dir), JSON.stringify({ checks }, null, 2) + "\n");
console.log(`${checks.length} witness checks passed`);
