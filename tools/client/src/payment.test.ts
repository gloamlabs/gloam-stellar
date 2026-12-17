import assert from "node:assert/strict";
import { test } from "node:test";
import { Asset, Networks } from "@stellar/stellar-sdk";
import { MAX_AMOUNT, memoInput } from "./field.ts";
import { makeNote, type Note } from "./note.ts";
import { planPayment, twoInputWitness } from "./payment.ts";
import { poseidon2, poseidon3 } from "./poseidon.ts";
import { NoteTree } from "./tree.ts";

const asset = Asset.native().contractId(Networks.TESTNET);
const other = new Asset("USDC", "GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5").contractId(Networks.TESTNET);
function wallet(...amounts: bigint[]) {
  const tree = new NoteTree();
  function append(n: Note) { return { ...n, index: tree.insert(n.commitment) }; }
  const notes = amounts.map(amount => append(makeNote(amount, asset)));
  return { notes, tree, asset, unavailable: new Set<bigint>(), append };
}

test("ordinary payments prefer the smallest single note even over an exact pair", () => {
  const w = wallet(8n, 2n, 4n, 7n);
  const p = planPayment({ ...w, amount: 6n, allowTwo: true });
  assert.equal(p.kind, "single");
  assert.equal(p.inputs[0].note.index, 3);
  assert.equal(p.change?.amount, 1n);
  assert.equal(p.changeOutput, p.change);
  assert.throws(() => twoInputWitness(p, new Uint8Array()), /single-input/);
  assert.deepEqual(w.notes.map(n => n.amount), [8n, 2n, 4n, 7n]);
});

test("combining needs explicit opt-in and never becomes three partial payments", () => {
  const w = wallet(3n, 4n, 5n);
  assert.throws(() => planPayment({ ...w, amount: 6n }), /single/);
  assert.throws(() => planPayment({ ...w, amount: 10n, allowTwo: true }), /one or two/);
});

test("an exact payment produces a padding commitment but no spendable change", () => {
  for (const w of [wallet(7n), wallet(3n, 4n)]) {
    const p = planPayment({ ...w, amount: 7n, allowTwo: true });
    assert.equal(p.change, null);
    assert.equal(p.changeOutput.amount, 0n);
    assert.ok(p.changeOutput.secret > 0n);
    assert.equal(p.changeOutput.commitment, poseidon3(p.changeOutput.secret, 0n, p.payment.assetInput));
    assert.notEqual(p.changeOutput.commitment, p.payment.commitment);
    assert.throws(() => makeNote(0n, asset));
  }
});

test("pair selection minimizes change, uses real leaf positions and preserves witness order", () => {
  const w = wallet(8n, 6n, 2n, 5n, 9n);
  const p = planPayment({ ...w, amount: 10n, allowTwo: true, notes: [...w.notes].reverse() });
  assert.equal(p.kind, "pair");
  assert.deepEqual(p.inputs.map(i => i.note.index), [0, 2]);
  const memo = new TextEncoder().encode("sealed message");
  const { input, publicInputs } = twoInputWitness(p, memo);
  assert.deepEqual(publicInputs, [w.tree.root(), w.notes[0]!.nullifier, w.notes[2]!.nullifier, p.payment.commitment, p.changeOutput.commitment, memoInput(memo)]);
  assert.equal(input.memo, memoInput(memo));
  assert.notEqual(twoInputWitness(p, new Uint8Array()).input.memo, input.memo);
  for (const [i, {note}] of p.inputs.entries()) {
    const root = input.pathElements[i]!.reduce((n, sibling, h) =>
      input.pathIndices[i]![h] ? poseidon2(sibling, n) : poseidon2(n, sibling), note.commitment);
    assert.equal(root, p.root);
  }
});

test("exclude reserved, spent, foreign, unconfirmed and repeated inputs", () => {
  const w = wallet(4n, 9n, 3n);
  assert.notEqual(other, asset);
  const foreign = w.append(makeNote(8n, other));
  w.unavailable.add(w.notes[1]!.nullifier);
  const notes = [foreign, ...w.notes, makeNote(6n, asset), w.notes[0]!];
  const p = planPayment({ ...w, notes, amount: 6n, allowTwo: true });
  assert.equal(p.change?.amount, 1n);
  assert.deepEqual(p.inputs.map(i => i.note.index), [0, 2]);
  w.unavailable.add(w.notes[2]!.nullifier);
  assert.throws(() => planPayment({ ...w, notes, amount: 6n, allowTwo: true }), /one or two/);
});

test("stale paths and corrupt saved fields fail before proving", () => {
  const w = wallet(3n, 9n);
  for (const patch of [{ index: 1 }, { index: 0.5 }, { amount: 99n }, { secret: 0n }, { nullifier: 0n }, { assetInput: 1n }]) {
    assert.throws(() => planPayment({ ...w, notes: [{ ...w.notes[0]!, ...patch }], amount: 2n }));
  }
});

test("amounts stay bigint and enforce Stellar's positive i128 bounds", () => {
  const w = wallet(MAX_AMOUNT - 1n, MAX_AMOUNT - 2n);
  for (const amount of [0n, -1n, MAX_AMOUNT + 1n]) assert.throws(() => planPayment({ ...w, amount }), /amount/);
  const p = planPayment({ ...w, amount: MAX_AMOUNT, allowTwo: true });
  assert.equal(p.change?.amount, MAX_AMOUNT - 3n);
});

test("the pair search agrees with exhaustive selection across a fragmented balance", () => {
  const w = wallet(11n, 3n, 7n, 6n, 8n, 3n, 12n, 4n);
  const sums = w.notes.flatMap((a, i) => w.notes.slice(i + 1).map(b => a.amount + b.amount));
  for (let amount = 13n; amount <= 23n; amount++) {
    const p = planPayment({ ...w, amount, allowTwo: true });
    const best = sums.filter(s => s >= amount).reduce((a, b) => a < b ? a : b);
    assert.equal(p.kind, "pair");
    assert.equal(p.changeOutput.amount, best - amount);
    assert.notEqual(p.inputs[0].note.nullifier, p.inputs[1].note.nullifier);
  }
});
