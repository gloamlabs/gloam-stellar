// Synthetic notes only; no wallet state, keys or network access.
import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { NoteTree } from '../../tools/client/src/tree.ts';
import { poseidon2, poseidon3 } from '../../tools/client/src/poseidon.ts';
import { FIELD_ORDER, memoInput, toWord } from '../../tools/client/src/field.ts';

const require = createRequire(import.meta.url);
const dir = new URL('./build/circuit/', import.meta.url);
const builder = require('./build/circuit/transfer2_js/witness_calculator.js');
const calc = await builder(await readFile(new URL('transfer2_js/transfer2.wasm', dir)));
type Note = { amount: bigint; secret: bigint; asset: bigint; commitment: bigint; nullifier: bigint };
const note = (amount: bigint, secret: bigint, asset = 123n): Note => {
  const commitment = poseidon3(secret, amount, asset);
  return { amount, secret, asset, commitment, nullifier: poseidon2(secret, commitment) };
};
// The fixture's payment message: the largest the vault takes (8,192 bytes), so the tests
// measure the most expensive message. The proof binds its word, not the bytes.
export const FIXTURE_MEMO = new Uint8Array(8192).fill(7);
function input(a = note(40n, 101n), b = note(30n, 102n), pay = 60n, change = 10n, memo = FIXTURE_MEMO) {
  const tree = new NoteTree();
  tree.insert(a.commitment);
  tree.insert(b.commitment);
  return {
    root: tree.root(), nullifiers: [a.nullifier, b.nullifier],
    newCommitment0: poseidon3(201n, pay, a.asset), newCommitment1: poseidon3(202n, change, a.asset),
    memo: memoInput(memo),
    secretIn: [a.secret, b.secret], amountIn: [a.amount, b.amount], asset: a.asset,
    pathElements: [tree.path(0).pathElements, tree.path(1).pathElements],
    pathIndices: [tree.path(0).pathIndices, tree.path(1).pathIndices],
    secretPay: 201n, amountPay: pay, secretChange: 202n, amountChange: change,
  };
}
const good = input();
const witness = await calc.calculateWitness(good, true);
assert.deepEqual(witness.slice(1, 7), [good.root, ...good.nullifiers, good.newCommitment0, good.newCommitment1, good.memo]);
await writeFile(new URL('transfer2.wtns', dir), Buffer.from(await calc.calculateWTNSBin(good, true)));
const after = new NoteTree();
after.insert(note(40n, 101n).commitment);
after.insert(note(30n, 102n).commitment);
after.insert(good.newCommitment0);
after.insert(good.newCommitment1);
await writeFile(new URL('state.pub', dir), Buffer.concat([
  note(40n, 101n).commitment, note(30n, 102n).commitment, after.root(),
].map(x => Buffer.from(toWord(x)))));
// More than one valid amount split, including exact payment and the i128 boundary.
for (const v of [input(undefined, undefined, 70n, 0n), input(note((1n << 127n) - 1n, 101n), note(1n, 102n), (1n << 127n) - 1n, 1n)]) {
  await calc.calculateWitness(v, true);
}
// Any message gives a valid witness; the public input decides which one the vault accepts.
for (const m of [new Uint8Array(), new TextEncoder().encode('encrypted memo')]) {
  const v = input(undefined, undefined, undefined, undefined, m);
  assert.equal((await calc.calculateWitness(v, true))[6], v.memo);
}
const checks: string[] = ['40 + 30 pays 60 with 10 change', 'exact payment with zero change', 'i128 maximum amount',
  'the memo word is public input 6', 'empty and short messages'];
const invalid: [string, ReturnType<typeof input>][] = [
  ['duplicate note', input(note(40n, 101n), note(40n, 101n), 60n, 20n)],
  ['mixed assets', input(note(40n, 101n), note(30n, 102n, 124n))],
  ['value creation', input(undefined, undefined, 61n, 10n)],
  ['value destruction', input(undefined, undefined, 59n, 10n)],
  ['zero input', input(note(0n, 101n), note(70n, 102n))],
  ['zero input secret', input(note(40n, 0n))],
  ['zero payment', input(undefined, undefined, 0n, 70n)],
  ['input above i128', input(note(1n << 127n, 101n), note(1n, 102n), (1n << 127n) - 1n, 2n)],
  ['output above i128', input(note((1n << 127n) - 1n, 101n), note(1n, 102n), 1n << 127n, 0n)],
  ['field-wrapped conservation', input(undefined, undefined, FIELD_ORDER - 1n, 71n)],
];
function changed(label: string, edit: (v: ReturnType<typeof input>) => void) {
  const v = input(); edit(v); invalid.push([label, v]);
}
changed('unknown root', v => v.root++);
changed('forged second nullifier', v => v.nullifiers[1]++);
changed('wrong second path', v => v.pathElements[1][3]++);
changed('non-boolean path index', v => v.pathIndices[1][0] = 2);
changed('zero output secret', v => { v.secretPay = 0n; v.newCommitment0 = poseidon3(0n, v.amountPay, v.asset); });
changed('duplicate outputs', v => {
  v.amountPay = v.amountChange = 35n; v.secretChange = v.secretPay;
  v.newCommitment0 = v.newCommitment1 = poseidon3(v.secretPay, 35n, v.asset);
});
for (const [label, v] of invalid) {
  await assert.rejects(() => calc.calculateWitness(v, true), undefined, label);
  checks.push(`refused: ${label}`);
}
await writeFile(new URL('witness-checks.json', dir), JSON.stringify({ checks }, null, 2) + '\n');
console.log(`${checks.length} witness checks passed`);
