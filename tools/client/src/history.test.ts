import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Asset, Contract, nativeToScVal, type rpc, xdr } from "@stellar/stellar-sdk";
import { generateReceiveKey } from "@gloamtrade/sdk";
import { toWord } from "./field.ts";
import { readHistory, type History } from "./history.ts";
import { scanPayments, sealPayment } from "./memo.ts";
import { makeNote } from "./note.ts";
import { reservePayment } from "./reservations.ts";
import { Chain, TESTNET } from "./stellar.ts";
import { NoteTree } from "./tree.ts";
import { Vault, u32, word } from "./vault.ts";

const asset = Asset.native().contractId(TESTNET.passphrase);
const vault = "CBFWLC2ADVW5YCTUOTCKGE5PWE2UJNTNTQHZW6M7KP7MN37JLGKBBEMZ";
function event(name: string, topic: bigint, value: object, txHash = "a"): rpc.Api.EventResponse {
  return {
    id: "1", type: "contract", ledger: 10, ledgerClosedAt: "", transactionIndex: 0, operationIndex: 0,
    txHash, contractId: new Contract(vault), topic: [xdr.ScVal.scvSymbol(name), word(topic)],
    value: nativeToScVal(value),
  };
}
function replay(events: rpc.Api.EventResponse[], oldestLedger = 1) {
  const getEvents = async ({ cursor }: rpc.Api.GetEventsRequest) => ({
    events: cursor ? events.slice(200) : events.slice(0, 200), cursor: "next",
    latestLedger: 10, oldestLedger, latestLedgerCloseTime: "", oldestLedgerCloseTime: "",
  });
  return readHistory({ getEvents }, vault, TESTNET.passphrase, 10);
}

test("combined payment and encrypted memo can span RPC pages", async () => {
  const key = await generateReceiveKey({ postQuantum: true });
  const payment = makeNote(4n, asset);
  const tree = new NoteTree();
  tree.insert(1n);
  const a = event("shielded", 1n, { index: u32(0), root: toWord(tree.root()) });
  tree.insert(2n);
  const b = event("shielded", 2n, { index: u32(1), root: toWord(tree.root()) });
  tree.insert(payment.commitment);
  tree.insert(3n);
  const c = event("combined", 4n, { index: u32(2), payment: toWord(payment.commitment), change: toWord(3n),
    nullifier1: toWord(5n), root: toWord(tree.root()) });
  const d = event("payment_memo", payment.commitment, { memo: await sealPayment(payment, vault, key.tag) });
  const h = await replay([...Array(197).fill(event("fees_collected", 1n, {})), a, b, c, d, event("unshielded", 6n, {})]);
  assert.deepEqual([...h.spent], [4n, 5n, 6n]);
  assert.deepEqual(h.events.map(e => e.kind), ["shield", "shield", "combined"]);
  const v = new Vault(new Chain(), vault, 10);
  // A payer-made payment, unspent: open, not secured (secure.ts).
  assert.deepEqual(await scanPayments(v, key, h), [{ ...payment, index: 2, spent: false, secured: false }]);
  await assert.rejects(scanPayments(v, key, { ...h, vault: asset }), /different vault/);
  await assert.rejects(replay([a, b, c, { ...d, txHash: "other" }]), /Unmatched/);
});

test("rejects incomplete, corrupt and repeated events", async () => {
  await assert.rejects(replay([], 11), /deployment/);
  await assert.rejects(replay([event("shielded", 1n, { index: u32(1), root: toWord(1n) })]), /out of order/);
  await assert.rejects(replay([event("shielded", 1n, { index: u32(0), root: toWord(1n) })]), /root mismatch/);
  const e = event("unshielded", 8n, {});
  await assert.rejects(replay([e, e]), /Duplicate/);
  await assert.rejects(replay([{ ...e, contractId: new Contract(asset) }]), /scope/);
  assert.equal((await replay([{ ...e, inSuccessfulContractCall: false }])).spent.size, 0);
  await assert.rejects(replay(Array(400).fill(event("fees_collected", 1n, {}))), /cursor/);
});

test("reads on past a page that ends before the newest ledger", async () => {
  const at = (ledger: bigint) => `${ledger << 32n}-4294967295`;
  const pages = [{ ledger: 4n, events: [] }, { ledger: 7n, events: [event("unshielded", 8n, {})] }, { ledger: 10n, events: [event("unshielded", 9n, {})] }];
  let page = 0;
  const getEvents = async () => {
    const { ledger, events } = pages[page++]!;
    return { events, cursor: at(ledger), latestLedger: 10, oldestLedger: 1, latestLedgerCloseTime: "", oldestLedgerCloseTime: "" };
  };
  assert.deepEqual([...(await readHistory({ getEvents }, vault, TESTNET.passphrase, 1)).spent], [8n, 9n]);
  assert.equal(page, 3);
});

function wallet() {
  const tree = new NoteTree();
  const notes = [3n, 4n].map(amount => {
    const n = makeNote(amount, asset);
    return { ...n, index: tree.insert(n.commitment) };
  });
  const history: History = { vault, passphrase: TESTNET.passphrase, tree, events: [], spent: new Set(), memos: [] };
  return { history, request: { asset, notes, amount: 7n, allowTwo: true } };
}

test("both reservations survive reopening, without persisting note secrets", t => {
  const dir = mkdtempSync(join(tmpdir(), "gloam-test-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const file = join(dir, "notes.local.sqlite");
  const { history, request } = wallet();
  assert.equal(reservePayment(file, history, request).kind, "pair");
  for (const n of request.notes) {
    assert.throws(() => reservePayment(file, history, { ...request, notes: [n], amount: n.amount }), /available/);
    assert.ok(!readFileSync(file).includes(n.secret.toString()));
    assert.ok(!readFileSync(file).includes(n.nullifier.toString()));
  }
  assert.equal(statSync(file).mode & 0o777, 0o600);
  assert.throws(() => reservePayment(file, { ...history, passphrase: "other" }, request), /testnet/);
  assert.equal(reservePayment(file, { ...history, vault: asset }, request).kind, "pair");
});

test("spent observations survive failed selection and stale history without locking other inputs", t => {
  const dir = mkdtempSync(join(tmpdir(), "gloam-test-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const file = join(dir, "notes.local.sqlite");
  const { history, request } = wallet();
  const spent = new Set([request.notes[0]!.nullifier]);
  assert.throws(() => reservePayment(file, { ...history, spent }, request), /available/);
  assert.throws(() => reservePayment(file, history, request), /available/);
  assert.equal(reservePayment(file, history, { ...request, amount: 3n }).inputs[0].note.index, 1);
});
