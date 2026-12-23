import assert from "node:assert/strict";
import { test } from "node:test";
import { ownerRisk } from "./owner.ts";

const account = (thresholds: number[], ...weights: number[]) =>
  ownerRisk({ thresholds: { value: Uint8Array.from(thresholds) }, signers: weights.map((weight) => ({ weight })) } as never);

test("an owner needs two of its keys, for everything", () => {
  assert.equal(account([1, 1, 2, 2], 1), null, "two of two");
  assert.equal(account([1, 0, 2, 3], 1, 1), null, "two of three, all three for the signers");
  assert.equal(account([0, 0, 2, 2], 1, 1), null, "its own key switched off");
  assert.match(account([1, 0, 0, 0])!, /act for it/, "a new account");
  assert.match(account([1, 1, 1, 2], 1)!, /act for it/);
  assert.match(account([1, 1, 2, 2], 2)!, /act for it/, "one heavy key");
  assert.match(account([1, 1, 2, 1], 1)!, /change its signers/, "one key could take the account over");
  assert.match(account([1, 1, 3, 3], 1)!, /never sign/);
  assert.match(account([0, 0, 1, 1])!, /never sign/, "no keys left");
});
