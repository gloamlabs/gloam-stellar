// Explicit testnet experiment. Fresh Friendbot keys only; no keys or note secrets are logged.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { createRequire } from 'node:module';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Asset, Keypair, Operation, scValToNative } from '@stellar/stellar-sdk';
import { generateReceiveKey } from '@gloamtrade/sdk';
import { loadProverFiles } from './artifacts.ts';
import { saveChange, recoverChange } from "./change.ts";
import { reservePayment } from './reservations.ts';
import { twoInputWitness } from './payment.ts';
import { makeNote } from './note.ts';
import { saveReceipt } from './receipt.ts';
import { Prover } from './prover.ts';
import { scanPayments, sealPayment } from './memo.ts';
import { Chain, TESTNET } from './stellar.ts';
import { Vault, addr, bytes, constructorArgs, u32, word } from './vault.ts';

const symbol = (process.argv[3] ?? 'xlm').toUpperCase();
const direct = process.argv.includes('--direct');
if (process.argv[2] !== 'testnet' || !['XLM', 'USDC'].includes(symbol)) {
  throw new Error('Usage: node src/experiment-two-input.ts testnet [xlm|usdc] [--direct] (requires experiments/two-input builds)');
}
const root = fileURLToPath(new URL('../../../', import.meta.url));
const experiment = join(root, 'experiments/two-input');
const require = createRequire(import.meta.url);
const witnessBuilder = require(join(experiment, 'build/circuit/transfer2_js/witness_calculator.js'));
const exec = promisify(execFile);
const chain = new Chain(TESTNET);
const payer = Keypair.random();
const recipient = Keypair.random();
const treasury = Keypair.random();
const token = symbol === 'USDC' ? new Asset('USDC', 'GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5') : Asset.native();
const asset = token.contractId(TESTNET.passphrase);
const unit = symbol === 'USDC' ? 1_000_000n : 10_000_000n;
const output = join(experiment, 'testnet', new Date().toISOString().replace(/[:.]/g, '-'));
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(join(tmpdir(), 'gloam-transfer2-'));
const manifest: Record<string, unknown> = {
  network: 'testnet', status: 'running', asset, symbol, mode: direct ? 'direct' : 'prepared',
  payer: payer.publicKey(), recipient: recipient.publicKey(), treasury: treasury.publicKey(),
  keys: 'Generated for this run, held in memory only. Do not deposit into this prototype.',
};
const save = async () => {
  await writeFile(join(output, 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n');
  await writeFile(join(output, 'summary.json'), JSON.stringify(chain.records, null, 2) + '\n');
};
chain.onRecord = async r => {
  console.log(`${r.step}: ${r.hash}, ${r.tx_bytes} bytes, ${r.instructions} instructions`);
  await save();
};

try {
  const built = join(experiment, 'build/soroban/target/wasm32v1-none/release');
  // Check artifacts before funding any accounts.
  const verifierWasm = await readFile(join(built, 'gloam_pq_verifier.wasm'));
  const vaultWasm = await readFile(join(built, 'gloam_vault.wasm'));
  const blob = await readFile(join(experiment, 'build/fixtures/transfer2.pqc'));
  const memoBlob = await readFile(join(root, 'fixtures/transfer_memo.pqc'));
  const params = JSON.parse(await readFile(join(experiment, 'build/result.json'), 'utf8')) as { circuit_id: number };
  assert.equal(params.circuit_id, 6, 'Rebuild the two-input experiment (run.py) for the memo-bound circuit');
  for (const k of [payer, recipient, treasury]) await chain.fund(k.publicKey());
  if (symbol === 'USDC') {
    for (const [name, k] of [['payer', payer], ['recipient', recipient], ['treasury', treasury]] as const) {
      await chain.send(`trustline-${name}`, k, Operation.changeTrust({ asset: token, limit: '10' }), { classic: true });
    }
    await chain.send('fund-testnet-usdc', payer, Operation.pathPaymentStrictReceive({
      sendAsset: Asset.native(), sendMax: '10', destination: payer.publicKey(),
      destAsset: token, destAmount: '1', path: [],
    }), { classic: true });
  }
  // Both private sends bind their message (circuit 5 for one input, 6 for two): deploy their
  // verifiers from the experiment's verifier build and load the pinned blobs. Shield and
  // unshield reuse the deployed phase-one verifiers.
  const verifierCode = await chain.upload('upload-two-input-verifier', payer, verifierWasm);
  const verifier = await chain.create('deploy-two-input-verifier', payer, verifierCode, [u32(6)]);
  for (let offset = 0, i = 0; offset < blob.length; offset += 60_000, i++) {
    await chain.invoke(`load-two-input-${i}`, payer, verifier.id, 'load', [u32(i), bytes(blob.subarray(offset, offset + 60_000))]);
  }
  const memoVerifier = await chain.create('deploy-transfer-memo-verifier', payer, verifierCode, [u32(5)]);
  for (let offset = 0, i = 0; offset < memoBlob.length; offset += 60_000, i++) {
    await chain.invoke(`load-transfer-memo-${i}`, payer, memoVerifier.id, 'load', [u32(i), bytes(memoBlob.subarray(offset, offset + 60_000))]);
  }
  const verifiers = {
    shield: 'CBOGOFKXQBURSPNLBACTZF574DZAYPNARHBGO3ELTG3SRJ6AF32MBDEH',
    transfer: memoVerifier.id,
    unshield: 'CBAFEO2BFYLELHBOIM6JS4LYNDVBAPN74GTOTIDO4E6FHONVGM5VTDZL',
  };
  const vaultCode = await chain.upload('upload-combine-vault', payer, vaultWasm);
  const deployed = await chain.create('deploy-combine-vault', payer, vaultCode, [
    ...constructorArgs(payer.publicKey(), verifiers, 50, treasury.publicKey(), [{ asset, perDeposit: 100_000_000n, total: 1_000_000_000n }]),
    addr(verifier.id),
  ]);
  Object.assign(manifest, { vault: deployed.id, verifier: verifier.id, transfer_memo_verifier: memoVerifier.id, verifier_code_hash: verifierCode.toString('hex'), vault_code_hash: vaultCode.toString('hex') });
  await save();
  const vault = new Vault(chain, deployed.id, deployed.record.ledger);
  const prover = new Prover(await loadProverFiles());
  const inputs = [makeNote(4n * unit, asset), makeNote(3n * unit, asset)];
  for (const [i, n] of inputs.entries()) await vault.shield(`shield-input-${i}`, payer, asset, n.amount, await prover.shield(n));
  const initial = await vault.history();
  let tree = initial.tree;
  assert.equal(tree.root(), await vault.root(payer.publicKey()));
  const plan = reservePayment(output + "/notes.local.sqlite", initial, {
    asset, amount: 6n * unit, notes: inputs.map((n, index) => ({ ...n, index })),
    allowTwo: true,
  });
  assert.equal(plan.kind, 'pair');
  const { payment, change } = plan;
  assert.ok(change && change.amount === unit);
  // The proof binds the sealed message, so seal it before proving.
  const receiveKey = await generateReceiveKey({ postQuantum: true });
  const memo = await sealPayment(payment, vault.id, receiveKey.tag);
  const { input, publicInputs } = twoInputWitness(plan, memo);
  const calculator = await witnessBuilder(await readFile(join(experiment, 'build/circuit/transfer2_js/transfer2.wasm')));
  const witness = join(temporary, 'input.wtns');
  const proofFile = join(temporary, 'transfer2.proof');
  await writeFile(witness, Buffer.from(await calculator.calculateWTNSBin(input, true)), { mode: 0o600 });
  const cli = join(experiment, 'build/prover/target/release/pq-cli');
  const circuit = join(experiment, 'build/fixtures/transfer2.pqc');
  await exec(cli, ['prove', 'transfer2', circuit, witness, proofFile]);
  await exec(cli, ['verify', 'transfer2', circuit, proofFile, ...publicInputs.map(String)]);
  const proof = await readFile(proofFile);
  manifest.proof_bytes = proof.length;
  const senderKey = await generateReceiveKey({ postQuantum: true });
  await saveChange(output, vault, plan, memo, senderKey);
  assert.equal(plan.root, await vault.root(payer.publicKey()));
  for (const { note } of plan.inputs) assert.equal(await vault.isSpent(payer.publicKey(), note.nullifier), false);
  const staged = await vault.stage('stage-combined-payment', payer, proof);
  // The call takes the first five public inputs; the vault computes the sixth from `memo`.
  const callInputs = publicInputs.slice(0, 5).map(word);
  const args = [addr(payer.publicKey()), bytes(staged.hash), u32(staged.parts), bytes(staged.tail), ...callInputs, bytes(memo)];
  const settlement = [addr(payer.publicKey()), ...callInputs, bytes(memo)];
  if (direct) {
    await chain.invoke('combined-payment', payer, vault.id, 'transfer2', args, { resendIfStale: true });
  } else {
    // The staged proof with another message is refused as an invalid proof: the proof binds
    // the message, so nobody who copies it can settle it with theirs.
    const copied = [...args.slice(0, -1), bytes(Buffer.from('wrong memo'))];
    assert.match(String(await chain.simulateError(payer.publicKey(), vault.id, 'prepare2', copied)), /Error\(Contract, #7\)/, 'A copied proof with another memo must fail');
    const ids = { network: 'testnet' as const, payer: payer.publicKey(), vault: vault.id };
    const prepared = await chain.invoke('prepare-combined-payment', payer, vault.id, 'prepare2', args, {
      beforeBroadcast: prepare => saveReceipt(output, { ...ids, prepare }),
    });
    for (const n of inputs) assert.equal(await vault.isSpent(payer.publicKey(), n.nullifier), false);
    assert.equal((await vault.tree()).size, 2);
    const altered = [...settlement.slice(0, -1), bytes(Buffer.from('wrong memo'))];
    assert.ok(await chain.simulateError(payer.publicKey(), vault.id, 'settle2', altered), 'Different memo must fail');
    await chain.invoke('settle-combined-payment', payer, vault.id, 'settle2', settlement, {
      beforeBroadcast: settle => saveReceipt(output, { ...ids, prepare: prepared.record.hash, settle }),
      resendIfStale: true,
    });
    assert.ok(await chain.simulateError(payer.publicKey(), vault.id, 'settle2', settlement), 'Consumed receipt must fail');
  }
  const after = await vault.history();
  tree = after.tree;
  for (const { note } of plan.inputs) assert.ok(after.spent.has(note.nullifier));
  assert.equal(tree.size, 4);
  assert.equal(tree.root(), await vault.root(payer.publicKey()));
  for (const n of inputs) assert.equal(await vault.isSpent(payer.publicKey(), n.nullifier), true);
  assert.ok(await chain.simulateError(payer.publicKey(), vault.id, 'transfer2', args), 'Replay must fail');
  const restored = await recoverChange(output, vault, senderKey, payer.publicKey(), after);
  assert.ok(restored.state === "matched" && restored.memoMatches && restored.change);
  assert.equal(restored.change.commitment, change.commitment);
  const received = await scanPayments(vault, receiveKey, after);
  const found = received.find(n => n.commitment === payment.commitment);
  assert.ok(found && found.index === 2);
  const balance = async (who: string) => BigInt(scValToNative(await chain.read(payer.publicKey(), asset, 'balance', [addr(who)])));
  const before = await balance(recipient.publicKey());
  const feesBefore = await balance(treasury.publicKey());
  for (const [i, n] of [found, restored.change].entries()) {
    await vault.unshield(`cash-out-${i}`, payer, await prover.unshield({ root: tree.root(), note: n, path: tree.path(n.index!), recipient: recipient.publicKey() }), asset, recipient.publicKey());
  }
  await vault.collectFees('collect-fees', payer, asset);
  assert.equal(await balance(recipient.publicKey()) - before, 7n * unit * 995n / 1000n);
  assert.equal(await balance(treasury.publicKey()) - feesBefore, 7n * unit * 5n / 1000n);
  assert.equal(await balance(vault.id), 0n);
  const state = await vault.asset(payer.publicKey(), asset);
  assert.equal(state.deposited, 0n);
  assert.equal(state.feesOwed, 0n);
  const final = await recoverChange(output, vault, senderKey, payer.publicKey());
  assert.ok(final.state === "matched" && final.status === "spent" && final.change === null);
  manifest.change_recovery = "decrypted, matched, cashed out and excluded on rescan";
  manifest.status = 'complete';
  manifest.prepared_checks = direct ? [] : ['proof with another memo refused', 'prepare spends neither input', 'prepare appends no output', 'altered memo refused', 'consumed receipt replay refused'];
  manifest.checks = ['two real deposits', 'both inputs spent atomically', 'event tree equals contract root', 'recipient decrypted memo', 'replay refused', 'both outputs cashed out', '0.5% fees collected', 'vault empty'];
  await save();
  console.log(`Complete: ${output}`);
} catch (error) {
  manifest.status = 'failed';
  manifest.error = (error instanceof Error ? error.message : String(error)).slice(0, 1200);
  await save();
  console.error(manifest.error);
  process.exitCode = 1;
} finally {
  // This directory was created by this process and contains only its throwaway witness/proof.
  await rm(temporary, { recursive: true, force: true });
}
