// Synthetic notes only; no wallet state, keys or network access.
// node witness.ts <build dir> <people>: checks the payroll circuit and writes a full payroll's witness.
import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { NoteTree } from '../../tools/client/src/tree.ts';
import { poseidon2, poseidon3 } from '../../tools/client/src/poseidon.ts';
import { FIELD_ORDER, memoInput, toWord } from '../../tools/client/src/field.ts';

const [where, people] = process.argv.slice(2);
const N = Number(people);
const dir = pathToFileURL(where + '/');
const require = createRequire(import.meta.url);
const builder = require(new URL('payroll_js/witness_calculator.js', dir).pathname);
const calc = await builder(await readFile(new URL('payroll_js/payroll.wasm', dir)));
type Note = { amount: bigint; secret: bigint; asset: bigint; commitment: bigint; nullifier: bigint };
const note = (amount: bigint, secret: bigint, asset = 123n): Note => {
  const commitment = poseidon3(secret, amount, asset);
  return { amount, secret, asset, commitment, nullifier: poseidon2(secret, commitment) };
};
const FIXTURE_MEMO = new Uint8Array(1152 * N + 78).fill(7);
const slots = <T>(f: (i: number) => T) => Array.from({ length: N }, (_, i) => f(i));

/** Pay `amounts` from `from`, the rest as change; slots past the list are unused. */
function input(amounts: bigint[], from = note(100_000n, 101n), memo = FIXTURE_MEMO) {
  const tree = new NoteTree();
  tree.insert(note(5n, 99n).commitment);
  tree.insert(from.commitment);
  const change = from.amount - amounts.reduce((a, b) => a + b, 0n);
  const pay = (i: number) => amounts[i];
  return {
    root: tree.root(), nullifier: from.nullifier,
    payments: slots(i => pay(i) === undefined ? 0n : poseidon3(1000n + BigInt(i), pay(i)!, from.asset)),
    change: poseidon3(202n, change, from.asset), memo: memoInput(memo),
    secretIn: from.secret, amountIn: from.amount, asset: from.asset, ...tree.path(1),
    used: slots(i => pay(i) === undefined ? 0n : 1n),
    secretPay: slots(i => pay(i) === undefined ? 0n : 1000n + BigInt(i)),
    amountPay: slots(i => pay(i) ?? 0n), secretChange: 202n, amountChange: change,
  };
}
type Input = ReturnType<typeof input>;
const full = input(slots(i => BigInt(10 + i)));
const witness = await calc.calculateWitness(full, true);
const pubs = [full.root, full.nullifier, ...full.payments, full.change, full.memo];
assert.deepEqual(witness.slice(1, 1 + pubs.length), pubs);
await writeFile(new URL('payroll.wtns', dir), Buffer.from(await calc.calculateWTNSBin(full, true)));
// The same note paying three people, for the vault's tests of a payroll that is not full.
const few = input([10n, 20n, 30n], undefined, new Uint8Array(1152 * 3 + 78).fill(7));
await writeFile(new URL('payroll-few.wtns', dir), Buffer.from(await calc.calculateWTNSBin(few, true)));
const words = (v: Input) => [v.root, v.nullifier, ...v.payments, v.change, v.memo];
const pack = (xs: bigint[]) => Buffer.concat(xs.map(x => Buffer.from(toWord(x))));
await writeFile(new URL('payroll-few.pub', dir), pack(words(few)));
// The two leaves before the payroll, then the root after each of the two payrolls.
const before = [note(5n, 99n).commitment, note(100_000n, 101n).commitment];
const after = (v: Input) => {
  const tree = new NoteTree();
  for (const leaf of [...before, ...v.payments.filter(p => p !== 0n), v.change]) tree.insert(leaf);
  return tree.root();
};
await writeFile(new URL('payroll-state.pub', dir), pack([...before, after(full), after(few)]));

const checks: string[] = [];
async function ok(label: string, v: Input) { await calc.calculateWitness(v, true); checks.push(label); }
async function no(label: string, v: Input) {
  await assert.rejects(() => calc.calculateWitness(v, true), undefined, label);
  checks.push(`refused: ${label}`);
}
const with_ = (amounts: bigint[], edit: (v: Input) => void) => { const v = input(amounts); edit(v); return v; };
const U64 = 1n << 64n;

checks.push(`${N} people and change`);
await ok('one person', input([60n]));
await ok('three people, the other slots unused', input([1n, 2n, 3n]));
await ok('nothing left over', input([99_999n, 1n]));
await ok('the largest payment', input([U64 - 1n], note((1n << 127n) - 1n, 101n)));
await ok('a zero payment to pad the count', input([5n, 0n]));
await ok('empty messages', input([1n], undefined, new Uint8Array()));
await no('value creation', with_([10n, 20n], v => { v.amountChange++; v.change = poseidon3(202n, v.amountChange, 123n); }));
await no('value destruction', with_([10n, 20n], v => { v.amountChange--; v.change = poseidon3(202n, v.amountChange, 123n); }));
await no('an unused slot that carries money', with_([10n], v => { v.amountPay[3] = 7n; v.amountChange -= 7n; v.change = poseidon3(202n, v.amountChange, 123n); }));
await no('an unused slot with a note', with_([10n], v => { v.payments[3] = poseidon3(5n, 0n, 123n); }));
await no('a used slot shown as unused', with_([10n, 20n], v => { v.payments[1] = 0n; }));
await no('a used flag that is not 0 or 1', with_([10n], v => { v.used[1] = 2n; }));
await no('a payment of 2^64', input([U64], note((1n << 127n) - 1n, 101n)));
await no('payments that wrap the field', with_([10n, 20n], v => {
  v.amountPay[0] = FIELD_ORDER - 5n; v.payments[0] = poseidon3(1000n, v.amountPay[0]!, 123n);
  v.amountChange = 100_000n - 20n + 5n; v.change = poseidon3(202n, v.amountChange, 123n);
}));
await no('change that wraps the field', with_([10n], v => {
  v.amountPay[0] = 100_005n; v.payments[0] = poseidon3(1000n, 100_005n, 123n);
  v.amountChange = FIELD_ORDER - 5n; v.change = poseidon3(202n, v.amountChange, 123n);
}));
await no('a payment in another asset', with_([10n], v => { v.payments[0] = poseidon3(1000n, 10n, 124n); }));
await no('change in another asset', with_([10n], v => { v.change = poseidon3(202n, v.amountChange, 124n); }));
await no('a zero payment secret', with_([10n], v => { v.secretPay[0] = 0n; v.payments[0] = poseidon3(0n, 10n, 123n); }));
await no('a zero change secret', with_([10n], v => { v.secretChange = 0n; v.change = poseidon3(0n, v.amountChange, 123n); }));
await no('a zero input secret', input([10n], note(100_000n, 0n)));
await no('an unknown root', with_([10n], v => { v.root++; }));
await no('a forged nullifier', with_([10n], v => { v.nullifier++; }));
await no('a wrong path', with_([10n], v => { v.pathElements[3]!++; }));
await no('a path index that is not 0 or 1', with_([10n], v => { (v.pathIndices as (number | bigint)[])[0] = 2; }));
await writeFile(new URL('witness-checks.json', dir), JSON.stringify({ checks }, null, 2) + '\n');
await writeFile(new URL('payroll.pub', dir), Buffer.concat(pubs.map(x => Buffer.from(toWord(x)))));
console.log(`${checks.length} witness checks passed`);
