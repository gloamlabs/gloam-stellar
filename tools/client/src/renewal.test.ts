import assert from "node:assert/strict";
import test from "node:test";
import { Keypair, scValToNative } from "@stellar/stellar-sdk";
import { mode, plan, vaultEntries, TARGET, THRESHOLD } from "./renewal.ts";

test("default is read-only, automatic renewals leave healthy entries alone", () => {
  assert.equal(mode([]), "inspect");
  assert.throws(() => mode(["--mainnet"]));
  assert.throws(() => mode(["--auto-testnet", "extra"]));
  const auto = mode(["--auto-testnet"]);
  assert.equal(plan(THRESHOLD, auto), "ok");
  assert.equal(plan(THRESHOLD - 1, auto), "extend");
  assert.equal(plan(TARGET - 1, mode(["--renew-testnet"])), "extend");
  assert.equal(plan(TARGET, auto), "ok");
  for (const ttl of [null, 0, -1, NaN]) assert.equal(plan(ttl, auto), "check restoration");
});

test("inventory covers settled notes, spent markers and asset accounting", () => {
  const id = Keypair.random().publicKey();
  const word = (n: number) => Buffer.alloc(32, n);
  const keys = vaultEntries(id, [id], [
    ["Deposit", 1, 0, word(1), word(2)],
    ["Payment", 2, 1, word(3), word(4), word(5), [word(6)]],
    ["Payment", 3, 3, word(7), word(8), word(9), [word(10),word(11)]],
    ["Withdrawal", 4, word(12)],
  ]);
  const tags = keys.map(k => {
    assert.equal(k.type, "contractData");
    return scValToNative(k.value.key)[0];
  });
  assert.deepEqual(tags, ["Asset", "Seen", "Seen", "Seen", "Spent", "Seen", "Seen", "Spent", "Spent", "Spent"]);
  // Only pre-migration vaults have standalone root keys, including the empty root.
  assert.equal(vaultEntries(id, [], [["Deposit", 1, 0, word(1), word(2)]], true).length, 3);
  assert.equal(new Set(keys.map(k => k.toXDR("base64"))).size, keys.length);
  for (const bad of [["Stage"], ["Withdrawal", 1, word(0).slice(1)], ["Payment", 1, 1, word(1), word(2), word(3), []]])
    assert.throws(() => vaultEntries(id, [], [bad]));
});
