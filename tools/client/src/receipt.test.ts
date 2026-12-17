import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Account, Asset, Keypair, Operation, rpc, TransactionBuilder } from "@stellar/stellar-sdk";
import { inspectReceipt, loadReceipt, saveReceipt, type Receipt } from "./receipt.ts";
import { Chain, TESTNET } from "./stellar.ts";
import { addr, bytes, u32, word } from "./vault.ts";

const signer = Keypair.random();
const payer = signer.publicKey();
const vault = Asset.native().contractId(TESTNET.passphrase);
const expires = 100 + 17_280;

function invocation(method: "prepare2" | "settle2", memo = "message", ledger = 100) {
  const proof = method === "prepare2" ? [word(10n), u32(1), bytes(Buffer.from("tail"))] : [];
  const args = [addr(payer), ...proof, ...[1n, 2n, 3n, 4n, 5n].map(word), bytes(Buffer.from(memo))];
  const tx = new TransactionBuilder(new Account(payer, "0"), { fee: "1000", networkPassphrase: TESTNET.passphrase })
    .addOperation(Operation.invokeContractFunction({ contract: vault, function: method, args })).setTimeout(60).build();
  tx.sign(signer);
  return { status: rpc.Api.GetTransactionStatus.SUCCESS, ledger, latestLedger: ledger,
    txHash: Buffer.from(tx.hash()).toString("hex"), envelopeXdr: tx.toEnvelope(), feeBump: false };
}

const prep = invocation("prepare2");
const paid = invocation("settle2", "message", 102);
const receipt: Receipt = { network: "testnet", vault, payer, prepare: prep.txHash, settle: paid.txHash };

function rpcFor(...rows: ReturnType<typeof invocation>[]) {
  return { getTransaction: async (hash: string) => (rows.find(r => r.txHash === hash) ??
    { status: rpc.Api.GetTransactionStatus.NOT_FOUND }) as rpc.Api.GetTransactionResponse };
}

test("the exact payment remains confirmed after the receipt expires", async () => {
  const result = await inspectReceipt(rpcFor(prep, { ...paid, latestLedger: expires + 1 }), receipt);
  assert.deepEqual(result, { state: "settled", hash: paid.txHash, ledger: 102, expires });
});

test("a prepared receipt alone is never a payment, including at its last ledger", async () => {
  const r = { ...receipt, settle: undefined };
  assert.equal((await inspectReceipt(rpcFor({ ...prep, latestLedger: expires }), r)).state, "prepared-only");
  assert.equal((await inspectReceipt(rpcFor({ ...prep, latestLedger: expires + 1 }), r)).state, "receipt-expired");
});

test("missing records stay unknown, even if the deadline passed", async () => {
  assert.equal((await inspectReceipt(rpcFor(), receipt)).state, "prepare-unknown");
  assert.equal((await inspectReceipt(rpcFor({ ...prep, latestLedger: expires + 1 }), receipt)).state, "settlement-unknown");
  const failed = rpc.Api.GetTransactionStatus.FAILED;
  assert.equal((await inspectReceipt(rpcFor({ ...prep, status: failed }), receipt)).state, "prepare-failed");
  assert.equal((await inspectReceipt(rpcFor(prep, { ...paid, status: failed }), receipt)).state, "settlement-failed");
});

test("refuse wrong payer, vault, hash, memo or out-of-window success", async () => {
  const server = rpcFor(prep, paid);
  await assert.rejects(inspectReceipt(server, { ...receipt, payer: Keypair.random().publicKey() }), /payer/);
  await assert.rejects(inspectReceipt(server, { ...receipt, vault: Asset.native().contractId("unrelated") }), /vault/);
  await assert.rejects(inspectReceipt(rpcFor(prep, { ...paid, envelopeXdr: prep.envelopeXdr }), receipt), /hash/);
  const altered = invocation("settle2", "other memo", 102);
  await assert.rejects(inspectReceipt(rpcFor(prep, altered), { ...receipt, settle: altered.txHash }), /statement/);
  await assert.rejects(inspectReceipt(rpcFor(prep, { ...paid, ledger: expires + 1, latestLedger: expires + 1 }), receipt), /window/);
});

test("a failed journal write prevents broadcast and a lost reply leaves the local hash", async () => {
  const dir = await mkdtemp(join(tmpdir(), "receipt-test-"));
  try {
    const chain = new Chain();
    const op = Operation.manageData({ name: "test", value: "local" });
    chain.server.getAccount = async () => new Account(payer, "0");
    let sentHash = "";
    chain.server.sendTransaction = async tx => {
      sentHash = Buffer.from(tx.hash()).toString("hex");
      assert.equal((await loadReceipt(dir)).settle, sentHash);
      throw new Error("reply lost");
    };
    await saveReceipt(dir, { ...receipt, settle: undefined });
    await assert.rejects(chain.send("local", signer, op, { classic: true,
      beforeBroadcast: async () => { throw new Error("disk full"); } }), /disk full/);
    assert.equal(sentHash, "");
    await assert.rejects(chain.send("local", signer, op, { classic: true,
      beforeBroadcast: hash => saveReceipt(dir, { ...receipt, settle: hash }) }), /reply lost/);
    assert.equal((await loadReceipt(dir)).settle, sentHash);
    assert.match(sentHash, /^[a-f0-9]{64}$/);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
