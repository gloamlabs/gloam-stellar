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
import { sealPayment } from "./memo.ts";
import { receivedPayments, securePayment } from "./secure.ts";
import { Chain, TESTNET } from "./stellar.ts";
import { Vault, addr, constructorArgs } from "./vault.ts";

const args = process.argv.slice(2);
const flag = args.indexOf("--verifiers");
const verifierFile = flag >= 0 ? args.splice(flag, 2)[1] : undefined;
const symbol = (args[1] ?? "usdc").toUpperCase();
if (args[0] !== "testnet" || args.length > 2 || !["XLM", "USDC"].includes(symbol) || (flag >= 0 && !verifierFile)) {
  console.error("Usage: node src/cli.ts testnet [usdc|xlm] [--verifiers <file>] (fresh Friendbot accounts)");
  process.exit(2);
}

const root = fileURLToPath(new URL("../../../", import.meta.url));
const out = `${root}testnet/vault/${new Date().toISOString().replace(/[:.]/g, "-")}`;
await mkdir(out, { recursive: true });
const chain = new Chain(TESTNET);
const payer = Keypair.random();
const recipient = Keypair.random();
const treasury = Keypair.random();
// Sends the payee's securing moves and pays their fees: the proof names no sender, and a
// separate account keeps the recipient's balance checks exact on XLM runs too.
const relayer = Keypair.random();
// The deployed verifiers have immutable code and pinned circuit blobs, one per circuit: shield
// (1), the memo-bound private send (5), cash out (3) and the vault's combine verifier for the
// two-input send (6), and its payroll verifier (7). By default these are the app testnet vault's
// (experiments/two-input/app-testnet.json); `--verifiers` takes the file `tools/testnet.sh
// rehearse` writes. A verifier keeps its entries 3,000,000 ledgers, and that first rent is more
// than one transaction's fee field can carry from this client, so verifiers are deployed with
// the Stellar CLI (tools/testnet.sh) and only named here.
const pinned = JSON.parse(await readFile(verifierFile ?? `${root}experiments/two-input/app-testnet.json`, "utf8"));
const source = verifierFile ? pinned : { ...pinned.verifiers, combine: pinned.combine, payroll: pinned.payroll };
const verifiers = { shield: source.shield as string, transfer: source.transfer as string, unshield: source.unshield as string };
const combine = source.combine as string;
const payroll = source.payroll as string;
for (const id of [...Object.values(verifiers), combine, payroll]) assert.match(id, /^C[A-Z2-7]{55}$/, "verifier contract IDs");
// Circle's documented Stellar testnet issuer; never a configurable mainnet asset.
const token = symbol === "USDC" ? new Asset("USDC", "GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5") : Asset.native();
const asset = token.contractId(TESTNET.passphrase);
const manifest: Record<string, unknown> = {
  network: "testnet", status: "running", asset, symbol, verifiers, combine, payroll,
  payer: payer.publicKey(), recipient: recipient.publicKey(), treasury: treasury.publicKey(), relayer: relayer.publicKey(),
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
  for (const k of [payer, recipient, treasury, relayer]) await chain.fund(k.publicKey());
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
  // A rehearsal names the build it must deploy (tools/rehearse-testnet.sh).
  if (process.env.GLOAM_EXPECT_VAULT_SHA) assert.equal(code.toString("hex"), process.env.GLOAM_EXPECT_VAULT_SHA, "vault build");
  const deployed = await chain.create("deploy-vault", payer, code, [
    ...constructorArgs(payer.publicKey(), verifiers, 50, treasury.publicKey(), [{ asset, perDeposit: 100_000_000n, total: 1_000_000_000n }]),
    addr(combine), addr(payroll),
  ]);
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
  // A received payment is not final: the payer made the note and can still spend it. The
  // recipient secures it first, moving it into a note only its receive key can spend.
  const incoming = (await receivedPayments(vault, receiveKey, after)).find((r) => r.note.commitment === payment.commitment);
  assert.ok(incoming && incoming.state === "open", "Recipient sees the payment as open, not yet final");
  const secured = await securePayment({ vault, key: receiveKey, sender: relayer, prover, payment: incoming.note, snapshot: after });
  assert.ok(secured.status === "secured" && !secured.already, "Recipient secures the payment");
  const settled = await vault.history();
  assert.equal(settled.tree.root(), await vault.root(payer.publicKey()));
  assert.equal(await vault.isSpent(payer.publicKey(), payment.nullifier), true, "The payer's copy of the note is spent");
  const view = await receivedPayments(vault, receiveKey, settled);
  assert.ok(view.length === 1 && view[0]!.state === "secured" && view[0]!.secured?.commitment === secured.note.commitment);

  // A second payment, which the payer takes back before the recipient secures it.
  const second = `${out}/second`;
  await mkdir(second);
  const plan2 = reservePayment(out + "/notes.local.sqlite", settled, { asset, amount: 1_000_000n, notes: [restored.change] });
  assert.ok(plan2.kind === "single" && plan2.change?.amount === 3_000_000n);
  const memo2 = await sealPayment(plan2.payment, vault.id, receiveKey.tag);
  await saveChange(second, vault, plan2, memo2, senderKey);
  const [{ note: input2, path: path2 }] = plan2.inputs;
  await vault.transfer("private-send-2", payer, await prover.transfer({ root: plan2.root, input: input2, path: path2, payment: plan2.payment, change: plan2.changeOutput, memo: memo2 }), memo2);
  const sent2 = await vault.history();
  const open2 = (await receivedPayments(vault, receiveKey, sent2)).find((r) => r.note.commitment === plan2.payment.commitment);
  assert.ok(open2 && open2.state === "open");
  const payerBefore = await tokenBalance(payer.publicKey());
  const takeBack = await prover.unshield({ root: sent2.tree.root(), note: plan2.payment, path: sent2.tree.path(open2.note.index), recipient: payer.publicKey() });
  await vault.unshield("payer-takes-back", payer, takeBack, asset, payer.publicKey());
  if (symbol === "USDC") assert.equal(await tokenBalance(payer.publicKey()) - payerBefore, 995_000n, "The payer took the payment back");
  const lost = await securePayment({ vault, key: receiveKey, sender: relayer, prover, payment: open2.note });
  assert.deepEqual(lost, { status: "spent" }, "A payment taken back is reported spent, not received");
  const end = await vault.history();
  tree = end.tree;
  const states = (await receivedPayments(vault, receiveKey, end)).map((r) => r.state);
  assert.deepEqual(states, ["secured", "spent"]);

  // Cash out what the recipient holds: the secured note, never the payer-made one.
  const recipientBefore = await tokenBalance(recipient.publicKey());
  const treasuryBefore = await tokenBalance(treasury.publicKey());
  const cash = await prover.unshield({ root: tree.root(), note: secured.note, path: tree.path(secured.note.index), recipient: recipient.publicKey() });
  await vault.unshield("cash-out", payer, cash, asset, recipient.publicKey());
  assert.equal(await tokenBalance(recipient.publicKey()) - recipientBefore, 5_970_000n);
  // Cash out the payer's remaining change too, leaving no test notes stranded when these keys are discarded.
  const restored2 = await recoverChange(second, vault, senderKey, payer.publicKey(), end);
  assert.ok(restored2.state === "matched" && restored2.change && restored2.change.amount === 3_000_000n);
  const changeProof = await prover.unshield({ root: tree.root(), note: restored2.change, path: tree.path(restored2.change.index), recipient: recipient.publicKey() });
  await vault.unshield("cash-out-change", payer, changeProof, asset, recipient.publicKey());
  await vault.collectFees("collect-fees", payer, asset);
  // One collection takes the 0.5% of all three cash outs (6, 1 and 3 test units), the payer's included.
  assert.equal(await tokenBalance(treasury.publicKey()) - treasuryBefore, 50_000n);
  assert.equal(await tokenBalance(vault.id), 0n);
  const state = await vault.asset(payer.publicKey(), asset);
  assert.equal(state.deposited, 0n);
  assert.equal(state.feesOwed, 0n);
  const final = await recoverChange(second, vault, senderKey, payer.publicKey());
  assert.ok(final.state === "matched" && final.status === "spent" && final.change === null);
  manifest.change_recovery = "decrypted, matched, cashed out and excluded on rescan";
  manifest.receive_finality = "payment secured into a payee-only note before cash out; a payment the payer took back reads spent";
  manifest.status = "complete";
  manifest.checks = ["event tree equals on-chain root", "encrypted recipient memo opens", "payment open until secured", "secured note only the recipient can spend", "payment taken back by its payer reads spent", "nullifiers spent", "0.5% cash-out fee", "recipient and treasury balances", "vault emptied"];
  await save();
  console.log(`Complete: ${out}`);
} catch (error) {
  manifest.status = "failed";
  manifest.error = error instanceof Error ? error.message : String(error);
  await save();
  console.error(manifest.error);
  process.exitCode = 1;
}
