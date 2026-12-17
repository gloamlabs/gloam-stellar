import { generateReceiveKey, openSealedTicket } from "@gloamtrade/sdk";
import { Asset } from "@stellar/stellar-sdk";
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { recoverChange, saveChange } from "./change.ts";
import type { History } from "./history.ts";
import { makeNote } from "./note.ts";
import { planPayment } from "./payment.ts";
import { Chain, TESTNET } from "./stellar.ts";
import { NoteTree } from "./tree.ts";
import { Vault } from "./vault.ts";

async function fixture(t: TestContext, amounts: bigint[], amount: bigint) {
  const dir = await mkdtemp(join(tmpdir(), "stellar-change-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const key = await generateReceiveKey({ postQuantum: true });
  const asset = Asset.native().contractId(TESTNET.passphrase);
  const tree = new NoteTree();
  const notes = amounts.map(a => {
    const n = makeNote(a, asset);
    return { ...n, index: tree.insert(n.commitment) };
  });
  const plan = planPayment({ notes, tree, asset, amount, allowTwo: true, unavailable: new Set() });
  const v = new Vault(new Chain(), "CBFWLC2ADVW5YCTUOTCKGE5PWE2UJNTNTQHZW6M7KP7MN37JLGKBBEMZ", 5);
  v.root = async () => tree.root();
  v.isSpent = async () => false;
  const memo = Buffer.from("sealed payee message");
  await saveChange(dir, v, plan, memo, key);
  const leaves = [plan.payment.commitment, plan.changeOutput.commitment];
  tree.insert(123n); // another deposit landed between planning and settlement
  const index = tree.size;
  leaves.forEach(l => tree.insert(l));
  const nullifiers = plan.inputs.map(i => i.note.nullifier);
  const history: History = {
    vault: v.id, passphrase: TESTNET.passphrase, tree, spent: new Set(nullifiers),
    events: [{ kind: plan.kind === "pair" ? "combined" : "transfer", ledger: 9, index, leaves, nullifiers, root: tree.root() }],
    memos: [{ commitment: leaves[0]!, memo, index }],
  };
  const recover = (overrides: Partial<History> = {}) => recoverChange(dir, v, key, "test", { ...history, ...overrides });
  return { dir, key, v, plan, history, index, memo, recover };
}

test("reopen a sender backup and find change at the actual event index", async t => {
  const { dir, plan, key, v, memo, index, recover } = await fixture(t, [10n], 7n);
  const file = join(dir, "change.local.sealed");
  const sealed = await readFile(file, "utf8");
  assert.equal((await stat(file)).mode & 0o777, 0o600);
  assert.ok(!sealed.includes(String(plan.change!.secret)));
  const decoded = await openSealedTicket(sealed, key);
  assert.ok(!decoded.includes(String(plan.payment.secret)));
  assert.ok(!decoded.includes(String(plan.inputs[0].note.secret)));
  await assert.rejects(saveChange(dir, v, plan, memo, key), /EEXIST/);
  const r = await recover();
  assert.ok(r.state === "matched" && r.memoMatches);
  assert.deepEqual(r.change, { ...plan.change, index: index + 1 });
  v.isSpent = async () => true;
  const spent = await recover();
  assert.ok(spent.state === "matched" && spent.status === "spent" && spent.change === null);
});

test("never infer settlement from spent inputs or a single output", async t => {
  const { recover, history } = await fixture(t, [4n, 3n], 6n);
  const ev = history.events[0]!;
  assert.deepEqual(await recover({ events: [], spent: new Set() }), { state: "unresolved" });
  assert.deepEqual(await recover({ events: [] }), { state: "conflict" });
  assert.deepEqual(await recover({ events: [{ ...ev, nullifiers: [...ev.nullifiers].reverse() }] }), { state: "conflict" });
  assert.deepEqual(await recover({ events: [{ ...ev, leaves: [1n, ev.leaves[1]!] }] }), { state: "conflict" });
  const mismatch = await recover({ memos: [] });
  assert.ok(mismatch.state === "matched" && !mismatch.memoMatches && mismatch.change?.amount === 1n);
});

test("an exact payment has no spendable change", async t => {
  const { recover } = await fixture(t, [4n, 3n], 7n);
  assert.deepEqual(await recover(), { state: "matched", ledger: 9, memoMatches: true, change: null, status: "exact" });
});

test("refuse wrong key, wrong scope, stale tree and damaged backup", async t => {
  const { dir, v, history, recover } = await fixture(t, [8n], 5n);
  await assert.rejects(recoverChange(dir, v, await generateReceiveKey(), "test", history));
  await assert.rejects(recover({ vault: "other" }), /Refresh/);
  await assert.rejects(recover({ passphrase: "other" }), /Refresh/);
  v.root = async () => 7n;
  await assert.rejects(recover(), /Refresh/);
  await writeFile(join(dir, "change.local.sealed"), "corrupt");
  await assert.rejects(recover());
});
