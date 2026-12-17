import { generateReceiveKey, type ReceiveKey } from "@gloamtrade/sdk";
import { Asset, Keypair } from "@stellar/stellar-sdk";
import assert from "node:assert/strict";
import { test } from "node:test";
import { FIELD_ORDER, memoInput } from "./field.ts";
import type { History, TreeEvent } from "./history.ts";
import { openPayment, scanPayments, sealPayment, securedSecret } from "./memo.ts";
import { makeNote, type Note } from "./note.ts";
import { poseidon3 } from "./poseidon.ts";
import type { Proof, Prover } from "./prover.ts";
import { receivedPayments, securePayment } from "./secure.ts";
import { Chain, TESTNET } from "./stellar.ts";
import { NoteTree } from "./tree.ts";
import { Vault } from "./vault.ts";

const asset = Asset.native().contractId(TESTNET.passphrase);
const VAULT = "CBFWLC2ADVW5YCTUOTCKGE5PWE2UJNTNTQHZW6M7KP7MN37JLGKBBEMZ";

/**
 * A vault in memory: a payer shields `amount` and pays all of it to the payee's key. `land`
 * applies a private send the way the contract does (refusing a spent nullifier), so the
 * tests can play the payer taking the payment back at any point.
 */
async function fixture(amount = 6_000_000n) {
  const payee = await generateReceiveKey({ postQuantum: true });
  const tree = new NoteTree();
  const spent = new Set<bigint>();
  const events: TreeEvent[] = [];
  const memos: History["memos"] = [];
  const h = (): History => ({ vault: VAULT, passphrase: TESTNET.passphrase, tree, events: [...events], spent: new Set(spent), memos: [...memos] });
  const land = (nullifier: bigint, leaves: [bigint, bigint], memo: Uint8Array) => {
    if (spent.has(nullifier)) throw new Error("Error(Contract, #5)");
    spent.add(nullifier);
    const index = tree.size;
    leaves.forEach(l => tree.insert(l));
    events.push({ kind: "transfer", index, leaves, nullifiers: [nullifier], root: tree.root(), ledger: 100 + events.length });
    memos.push({ commitment: leaves[0], index, memo });
    return index;
  };
  const takeBack = (n: Note) => { spent.add(n.nullifier); };

  const deposit = makeNote(amount, asset);
  events.push({ kind: "shield", index: tree.insert(deposit.commitment), leaves: [deposit.commitment], nullifiers: [], root: tree.root(), ledger: 99 });
  const payment = makeNote(amount, asset);
  const zero = zeroChange(payment);
  const index = land(deposit.nullifier, [payment.commitment, zero], await sealPayment(payment, VAULT, payee.tag));

  const v = new Vault(new Chain(), VAULT, 5);
  const calls = { transfer: 0 };
  v.history = async () => h();
  v.isSpent = async (_source, n) => spent.has(n);
  v.isKnownRoot = async () => true;
  v.transfer = async (_step, _sender, proof, memo) => {
    calls.transfer++;
    const [, nullifier, pay, change] = proof.publicInputs as [bigint, bigint, bigint, bigint, bigint];
    land(nullifier, [pay, change], memo);
    return { record: { hash: "secure-hash" } } as Awaited<ReturnType<Vault["transfer"]>>;
  };
  return { payee, v, h, land, takeBack, calls, payment: { ...payment, index } };
}

function zeroChange(n: Note): bigint {
  return poseidon3(12345n + n.amount, 0n, n.assetInput);
}

/** Proves nothing: returns the public inputs the real prover would, after its own checks. */
function fakeProver(before?: () => void): Pick<Prover, "transfer"> {
  return {
    async transfer({ root, input, payment, change, memo }) {
      assert.equal(payment.amount + change.amount, input.amount, "the whole amount moves");
      assert.equal(change.amount, 0n);
      before?.();
      return { circuit: "transfer_memo", proof: new Uint8Array([1]), publicInputs: [root, input.nullifier, payment.commitment, change.commitment, memoInput(memo)] } as Proof;
    },
  };
}

const sender = Keypair.random();

test("a received payment reads open, not final, until it is secured", async () => {
  const { payee, v, payment } = await fixture();
  const [scanned] = await scanPayments(v, payee);
  assert.ok(scanned && scanned.commitment === payment.commitment);
  assert.equal(scanned.secured, false);
  assert.equal(scanned.spent, false);
  const [r] = await receivedPayments(v, payee);
  assert.equal(r!.state, "open");
  assert.equal(r!.secured, null);
});

test("securing moves the payment into a note only the payee can derive, and only then is it final", async () => {
  const { payee, v, h, payment, calls } = await fixture();
  const result = await securePayment({ vault: v, key: payee, sender, prover: fakeProver(), payment });
  assert.ok(result.status === "secured" && !result.already && result.hash === "secure-hash");
  assert.equal(calls.transfer, 1);
  assert.equal(result.note.amount, payment.amount);
  assert.equal(result.note.secret, securedSecret(payee, TESTNET.passphrase, VAULT, payment.nullifier));
  assert.notEqual(result.note.secret, payment.secret);
  // The payer's copy of the secret now opens a spent note.
  assert.ok(h().spent.has(payment.nullifier));
  const view = await receivedPayments(v, payee);
  assert.equal(view.length, 1, "the secured note is the same payment, not a second one");
  assert.equal(view[0]!.state, "secured");
  assert.equal(view[0]!.secured!.commitment, result.note.commitment);
  assert.equal(view[0]!.secured!.spent, false);
  const scanned = await scanPayments(v, payee);
  assert.deepEqual(scanned.map(n => [n.secured, n.spent]), [[false, true], [true, false]]);
});

test("securing again finds the earlier move and sends nothing", async () => {
  const { payee, v, payment, calls } = await fixture();
  const first = await securePayment({ vault: v, key: payee, sender, prover: fakeProver(), payment });
  const again = await securePayment({ vault: v, key: payee, sender, prover: fakeProver(), payment });
  assert.ok(first.status === "secured" && again.status === "secured" && again.already);
  assert.equal(again.note.commitment, first.note.commitment);
  assert.equal(calls.transfer, 1);
});

test("a payer who took the payment back first: nothing is sent and nothing is received", async () => {
  const { payee, v, payment, takeBack, calls } = await fixture();
  takeBack(payment);
  const result = await securePayment({ vault: v, key: payee, sender, prover: fakeProver(() => assert.fail("no proof for a spent note")), payment });
  assert.deepEqual(result, { status: "spent" });
  assert.equal(calls.transfer, 0);
  const [r] = await receivedPayments(v, payee);
  assert.equal(r!.state, "spent");
});

test("a payer who takes it back while the proof is made: the move is not sent", async () => {
  const { payee, v, payment, takeBack, calls } = await fixture();
  const result = await securePayment({ vault: v, key: payee, sender, prover: fakeProver(() => takeBack(payment)), payment });
  assert.deepEqual(result, { status: "spent" });
  assert.equal(calls.transfer, 0);
});

test("a payer who wins the race on chain: the failed move reports spent, not received", async () => {
  const { payee, v, payment, land } = await fixture();
  v.transfer = async () => {
    // The payer's own send of the note lands first; then the vault refuses the payee's.
    land(payment.nullifier, [makeNote(payment.amount, asset).commitment, 777n], new Uint8Array([9]));
    throw new Error("secure-payment: simulation failed: HostError: Error(Contract, #5)");
  };
  assert.deepEqual(await securePayment({ vault: v, key: payee, sender, prover: fakeProver(), payment }), { status: "spent" });
  assert.equal((await receivedPayments(v, payee))[0]!.state, "spent");
});

test("a move whose reply was lost is settled from the chain", async () => {
  const { payee, v, payment } = await fixture();
  const send = v.transfer;
  v.transfer = async (...args) => {
    await send(...args);
    throw new Error("secure-payment: outcome unknown. Check before retrying.");
  };
  const result = await securePayment({ vault: v, key: payee, sender, prover: fakeProver(), payment });
  assert.ok(result.status === "secured" && !result.already && result.hash === undefined);
});

test("a move that failed and did not land still throws", async () => {
  const { payee, v, payment } = await fixture();
  v.transfer = async () => { throw new Error("secure-payment: rejected: txInsufficientBalance"); };
  await assert.rejects(securePayment({ vault: v, key: payee, sender, prover: fakeProver(), payment }), /txInsufficientBalance/);
  assert.equal((await receivedPayments(v, payee))[0]!.state, "open");
});

test("a payer cannot pass a note off as secured", async () => {
  const { payee, v, land } = await fixture();
  // The payer seals a note that names another of its own spends as the payment it secures.
  const own = makeNote(5n, asset);
  const forged = makeNote(5n, asset);
  land(own.nullifier, [forged.commitment, 888n], await sealPayment(forged, VAULT, payee.tag, { secures: own.nullifier }));
  const scanned = await scanPayments(v, payee);
  const f = scanned.find(n => n.commitment === forged.commitment)!;
  assert.equal(f.secured, false);
  assert.equal(f.secures, undefined);
  const view = await receivedPayments(v, payee);
  assert.equal(view.find(r => r.note.commitment === forged.commitment)!.state, "open");
});

test("a note with the payee's own secret only counts when its send spent the payment it names", async () => {
  const { payee, v, land, payment } = await fixture();
  // Right secret for `payment`, but created by a send that spent something else.
  const other = makeNote(5n, asset);
  const look = makeNote(payment.amount, asset, securedSecret(payee, TESTNET.passphrase, VAULT, payment.nullifier));
  land(other.nullifier, [look.commitment, 999n], await sealPayment(look, VAULT, payee.tag, { secures: payment.nullifier }));
  const scanned = await scanPayments(v, payee);
  assert.equal(scanned.find(n => n.commitment === look.commitment)!.secured, false);
});

test("the secured secret is the payee's alone and fixed per payment", async () => {
  const a = await generateReceiveKey({ postQuantum: true });
  const b = await generateReceiveKey({ postQuantum: true });
  const n = makeNote(10n, asset).nullifier;
  const s = securedSecret(a, TESTNET.passphrase, VAULT, n);
  assert.ok(s > 0n && s < FIELD_ORDER);
  assert.equal(securedSecret(a, TESTNET.passphrase, VAULT, n), s);
  for (const other of [
    securedSecret(b, TESTNET.passphrase, VAULT, n),
    securedSecret(a, "Public Global Stellar Network ; September 2015", VAULT, n),
    securedSecret(a, TESTNET.passphrase, asset, n),
    securedSecret(a, TESTNET.passphrase, VAULT, n + 1n),
  ]) assert.notEqual(other, s);
  assert.throws(() => securedSecret({ privateJwk: { ...a.privateJwk, d: "" } } as ReceiveKey, TESTNET.passphrase, VAULT, n), /no private part/);
});

test("the secured marker round-trips and a malformed one is refused", async () => {
  const key = await generateReceiveKey({ postQuantum: true });
  const note = makeNote(60n, asset);
  const opened = await openPayment(await sealPayment(note, VAULT, key.tag, { secures: 42n }), note.commitment, VAULT, key);
  assert.deepEqual(opened, { ...note, secures: 42n });
  await assert.rejects(sealPayment(note, VAULT, key.tag, { secures: FIELD_ORDER }), /field element/);
  const { sealToReceiveTag } = await import("@gloamtrade/sdk");
  const base = { v: 1, chain: "stellar", vault: VAULT, asset, amount: "60", secret: note.secret.toString() };
  for (const secures of [42, "-1", "0x2a", FIELD_ORDER.toString(), "1".repeat(80)]) {
    const memo = new TextEncoder().encode(await sealToReceiveTag(JSON.stringify({ ...base, secures }), key.tag));
    assert.equal(await openPayment(memo, note.commitment, VAULT, key), null, String(secures));
  }
});
