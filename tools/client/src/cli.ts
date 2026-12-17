// Reproducible testnet run. Keys are created here, kept in memory and never printed.
import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { Asset, Keypair, Operation, scValToNative } from "@stellar/stellar-sdk";
import { generateReceiveKey } from "@gloamtrade/sdk";
import { loadProverFiles } from "./artifacts.ts";
import { Prover } from "./prover.ts";
import { saveChange, recoverChange } from "./change.ts";
import { reservePayment } from "./reservations.ts";
import { makeNote } from "./note.ts";
import { sealPayment, scanPayments } from "./memo.ts";
import { Chain, TESTNET } from "./stellar.ts";
import { Vault, addr, constructorArgs } from "./vault.ts";

const symbol = (process.argv[3] ?? "usdc").toUpperCase();
if (process.argv[2] !== "testnet" || process.argv.length > 4 || !["XLM", "USDC"].includes(symbol)) {
  console.error("Usage: node src/cli.ts testnet [usdc|xlm] (fresh Friendbot accounts)");
  process.exit(2);
}

const root = fileURLToPath(new URL("../../../", import.meta.url));
const out = `${root}testnet/vault/${new Date().toISOString().replace(/[:.]/g, "-")}`;
await mkdir(out, { recursive: true });
const chain = new Chain(TESTNET);
const payer = Keypair.random();
const recipient = Keypair.random();
const treasury = Keypair.random();
// The deployed verifiers have immutable code and pinned circuit blobs. Shield and unshield are
// the phase-one verifiers (tools/testnet.sh). The private send's is for the memo-bound circuit 5
// (fixtures/transfer_memo.pqc): deployed and loaded on 17 December by the two-input experiment's
// run (experiments/two-input/testnet/2026-12-17T14-45-41-002Z), from the experiment's verifier
// build, which keeps its entries 1,000,000 ledgers. A verifier built here keeps them 3,000,000,
// and that first rent is more than one transaction's fee field can carry from this client;
// deploy one with the Stellar CLI, as tools/testnet.sh does for the others.
const verifiers = {
  shield: "CBOGOFKXQBURSPNLBACTZF574DZAYPNARHBGO3ELTG3SRJ6AF32MBDEH",
  transfer: "CCDVQVRCZA3LNAOCKIDIRHFPLNNW5U3OW3WJQRKOWMKES7ZTGAHZ77D6",
  unshield: "CBAFEO2BFYLELHBOIM6JS4LYNDVBAPN74GTOTIDO4E6FHONVGM5VTDZL",
};
// Circle's documented Stellar testnet issuer; never a configurable mainnet asset.
const token = symbol === "USDC" ? new Asset("USDC", "GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5") : Asset.native();
const asset = token.contractId(TESTNET.passphrase);
const manifest: Record<string, unknown> = {
  network: "testnet", status: "running", asset, symbol, verifiers,
  payer: payer.publicKey(), recipient: recipient.publicKey(), treasury: treasury.publicKey(),
  keys: "Generated for this run, never persisted; do not deposit into this prototype.",
};
const save = async () => {
  await writeFile(`${out}/summary.json`, JSON.stringify(chain.records, null, 2) + "\n");
  await writeFile(`${out}/manifest.json`, JSON.stringify(manifest, null, 2) + "\n");
};
chain.onRecord = async (r) => {
  console.log(`${r.step}: ${r.hash}, ${r.tx_bytes} bytes, ${r.instructions} instructions, ${r.fee_charged} stroops`);
  await save();
};
try {
  for (const k of [payer, recipient, treasury]) await chain.fund(k.publicKey());
  if (symbol === "USDC") {
    for (const [name, k] of [["payer", payer], ["recipient", recipient], ["treasury", treasury]] as const) {
      await chain.send(`trustline-${name}`, k, Operation.changeTrust({ asset: token, limit: "10" }), { classic: true });
    }
    // Buy 1 canonical testnet USDC using at most 10 Friendbot XLM on the testnet DEX.
    // An empty market fails rather than substituting a locally issued imitation.
    await chain.send("fund-testnet-usdc", payer, Operation.pathPaymentStrictReceive({
      sendAsset: Asset.native(), sendMax: "10", destination: payer.publicKey(),
      destAsset: token, destAmount: "1", path: [],
    }), { classic: true });
  }
  const wasm = await readFile(`${root}target/wasm32v1-none/release/gloam_vault.wasm`);
  const code = await chain.upload("upload-vault", payer, wasm);
  const deployed = await chain.create("deploy-vault", payer, code, constructorArgs(
    payer.publicKey(), verifiers, 50, treasury.publicKey(),
    [{ asset, perDeposit: 100_000_000n, total: 1_000_000_000n }],
  ));
  manifest.vault = deployed.id;
  manifest.code_hash = code.toString("hex");
  manifest.deploy_ledger = deployed.record.ledger;
  await save();
  const vault = new Vault(chain, deployed.id, deployed.record.ledger);
  const prover = new Prover(await loadProverFiles());
  const tokenBalance = async (account: string) => BigInt(scValToNative(await chain.read(payer.publicKey(), asset, "balance", [addr(account)])));
  const note = makeNote(10_000_000n, asset);
  await vault.shield("shield", payer, asset, note.amount, await prover.shield(note));
  const initial = await vault.history();
  let tree = initial.tree;
  assert.equal(tree.leaf(0), note.commitment);
  assert.equal(tree.root(), await vault.root(payer.publicKey()));

  const receiveKey = await generateReceiveKey({ postQuantum: true });
  const plan = reservePayment(out + "/notes.local.sqlite", initial, {
    asset, amount: 6_000_000n, notes: [{ ...note, index: 0 }],
  });
  assert.equal(plan.kind, "single");
  const { payment, change } = plan;
  assert.ok(change && change.amount === 4_000_000n);
  const [{ note: input, path }] = plan.inputs;
  const memo = await sealPayment(payment, vault.id, receiveKey.tag);
  const senderKey = await generateReceiveKey({ postQuantum: true });
  await saveChange(out, vault, plan, memo, senderKey);
  // The proof binds the sealed message: seal first, then prove.
  const send = await prover.transfer({ root: plan.root, input, path, payment, change: plan.changeOutput, memo });
  assert.equal(plan.root, await vault.root(payer.publicKey()));
  assert.equal(await vault.isSpent(payer.publicKey(), input.nullifier), false);
  await vault.transfer("private-send", payer, send, memo);
  const after = await vault.history();
  tree = after.tree;
  for (const { note } of plan.inputs) assert.ok(after.spent.has(note.nullifier));
  assert.equal(tree.root(), await vault.root(payer.publicKey()));
  assert.equal(await vault.isSpent(payer.publicKey(), note.nullifier), true);
  const restored = await recoverChange(out, vault, senderKey, payer.publicKey(), after);
  assert.ok(restored.state === "matched" && restored.memoMatches && restored.change);
  assert.equal(restored.change.commitment, change.commitment);
  const received = await scanPayments(vault, receiveKey, after);
  const found = received.find((n) => n.commitment === payment.commitment);
  assert.ok(found && found.index !== undefined, "Recipient opens the indexed encrypted payment");
  const recipientBefore = await tokenBalance(recipient.publicKey());
  const treasuryBefore = await tokenBalance(treasury.publicKey());
  const cash = await prover.unshield({ root: tree.root(), note: found, path: tree.path(found.index), recipient: recipient.publicKey() });
  // Payer covers fees; proof binds the distinct recipient.
  await vault.unshield("cash-out", payer, cash, asset, recipient.publicKey());
  assert.equal(await tokenBalance(recipient.publicKey()) - recipientBefore, 5_970_000n);
  assert.equal(await vault.isSpent(payer.publicKey(), payment.nullifier), true);
  await vault.collectFees("collect-fees", payer, asset);
  assert.equal(await tokenBalance(treasury.publicKey()) - treasuryBefore, 30_000n);
  // Cash out change too, leaving no test notes stranded when these keys are discarded.
  const changeProof = await prover.unshield({ root: tree.root(), note: restored.change, path: tree.path(restored.change.index), recipient: recipient.publicKey() });
  await vault.unshield("cash-out-change", payer, changeProof, asset, recipient.publicKey());
  await vault.collectFees("collect-change-fees", payer, asset);
  assert.equal(await tokenBalance(vault.id), 0n);
  const state = await vault.asset(payer.publicKey(), asset);
  assert.equal(state.deposited, 0n);
  assert.equal(state.feesOwed, 0n);
  const final = await recoverChange(out, vault, senderKey, payer.publicKey());
  assert.ok(final.state === "matched" && final.status === "spent" && final.change === null);
  manifest.change_recovery = "decrypted, matched, cashed out and excluded on rescan";
  manifest.status = "complete";
  manifest.checks = ["event tree equals on-chain root", "encrypted recipient memo opens", "nullifiers spent", "0.5% cash-out fee", "recipient and treasury balances", "vault emptied"];
  await save();
  console.log(`Complete: ${out}`);
} catch (error) {
  manifest.status = "failed";
  manifest.error = error instanceof Error ? error.message : String(error);
  await save();
  console.error(manifest.error);
  process.exitCode = 1;
}
