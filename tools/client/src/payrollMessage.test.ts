import assert from "node:assert/strict";
import { test } from "node:test";
import { p256 } from "@noble/curves/nist.js";
import { ml_kem768 } from "@noble/post-quantum/ml-kem.js";
import { MAX_LINES, MAX_LINE_AMOUNT, messageSize, openPayroll, readPayroll, sealPayroll, type OwnKey } from "./payrollMessage.ts";

const person = (): OwnKey & { to: { point: Uint8Array; kem: Uint8Array } } => {
  const sk = p256.utils.randomSecretKey(), kem = ml_kem768.keygen();
  const point = p256.getPublicKey(sk, false);
  return { point, p256: sk, kem: kem.secretKey, to: { point, kem: kem.publicKey } };
};
const fill = (n: number) => new Uint8Array(32).fill(n);
const VAULT = "CVAULT";
const change = new Uint8Array(12).fill(9);
const own = (...a: Parameters<typeof openPayroll>) => [...openPayroll(...a)].filter((l) => l !== null);

test("each person opens their own line and no other", () => {
  const people = Array.from({ length: 5 }, person);
  const commitments = people.map((_, i) => fill(i + 1));
  const lines = people.map((p, i) => ({ to: p.to, commitment: commitments[i]!, secret: fill(100 + i), amount: BigInt(1000 + i) }));
  const memo = sealPayroll(VAULT, lines, change);
  assert.equal(memo.length, messageSize(5));
  assert.deepEqual(readPayroll(memo, 5)!.change, change);
  for (const [i, p] of people.entries())
    assert.deepEqual(own(VAULT, memo, commitments, p), [{ line: i, secret: fill(100 + i), amount: BigInt(1000 + i) }]);
  assert.deepEqual(own(VAULT, memo, commitments, person()), []);
  // the vault, the payment and the bytes are all authenticated
  assert.deepEqual(own("OTHER", memo, commitments, people[0]!), []);
  assert.deepEqual(own(VAULT, memo, [fill(77), ...commitments.slice(1)], people[0]!), []);
  for (const at of [3, 40, 80, 80 + 500, 80 + 1088, 80 + 1143]) {
    const bad = memo.slice();
    bad[at]! ^= 1;
    assert.deepEqual(own(VAULT, bad, commitments, people[0]!), [], String(at));
  }
});

test("one person paid twice, the largest amount and a line of nothing", () => {
  const a = person(), b = person();
  const commitments = [fill(1), fill(2), fill(3)];
  const memo = sealPayroll(VAULT, [
    { to: a.to, commitment: fill(1), secret: fill(4), amount: MAX_LINE_AMOUNT },
    { to: b.to, commitment: fill(2), secret: fill(5), amount: 0n },
    { to: a.to, commitment: fill(3), secret: fill(6), amount: 1n },
  ], change);
  assert.deepEqual(own(VAULT, memo, commitments, a).map((l) => [l.line, l.amount]), [[0, MAX_LINE_AMOUNT], [2, 1n]]);
  assert.deepEqual(own(VAULT, memo, commitments, b).map((l) => l.amount), [0n]);
});

test("a full payroll fits the vault, and bad ones are refused", () => {
  assert.equal(messageSize(MAX_LINES), 28_680);
  assert.ok(messageSize(MAX_LINES) <= 32_768);
  const a = person();
  const line = { to: a.to, commitment: fill(1), secret: fill(2), amount: 1n };
  assert.throws(() => sealPayroll(VAULT, [], change));
  assert.throws(() => sealPayroll(VAULT, Array(MAX_LINES + 1).fill(line), change));
  assert.throws(() => sealPayroll(VAULT, [{ ...line, amount: -1n }], change));
  assert.throws(() => sealPayroll(VAULT, [{ ...line, amount: MAX_LINE_AMOUNT + 1n }], change));
  const memo = sealPayroll(VAULT, [line], change);
  assert.equal(readPayroll(memo, 2), null);
  assert.equal(readPayroll(memo.slice(0, -1), 1), null);
  assert.deepEqual(own(VAULT, new Uint8Array(memo.length), [fill(1)], a), []);
});
