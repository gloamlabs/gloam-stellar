// A new testnet app vault: the mainnet build, on verifiers `tools/testnet.sh rehearse` deployed
// from the mainnet verifier build. Fresh in-memory keys only; the owner key is never kept, so the
// vault's limits and fee stay as deployed. Earlier app vaults stay deployed for withdrawals.
//
//   node src/deploy-app-testnet.ts testnet <build.json> <verifiers.json> <new output file>
import { readFile, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { Keypair, Networks, scValToNative } from "@stellar/stellar-sdk";
import { Chain, TESTNET } from "./stellar.ts";
import { addr, bytes, constructorArgs } from "./vault.ts";

if (process.argv[2] !== "testnet" || process.argv.length !== 6)
  throw Error("Usage: node src/deploy-app-testnet.ts testnet <build.json> <verifiers.json> <new output file>");
const root = fileURLToPath(new URL("../../../", import.meta.url));
const build = JSON.parse(await readFile(process.argv[3]!, "utf8"));
const pinned = JSON.parse(await readFile(process.argv[4]!, "utf8"));
const previous = JSON.parse(await readFile(`${root}experiments/two-input/previous-testnet.json`, "utf8"));
const wasm = await readFile(`${root}${build.vault.file}`);
assert.equal(createHash("sha256").update(wasm).digest("hex"), build.vault.sha256, "the vault file is the recorded build");
assert.equal(build.dirty, false, "deploy a build of a commit");
assert.equal(pinned.network, "testnet");
assert.equal(pinned.verifier_code_hash, build.verifier.sha256, "the verifiers are the recorded build's");
assert.ok(!build.vault.functions.includes("transfer2"), "the mainnet build has no direct two-input send");
const chain = new Chain(TESTNET);
assert.equal((await chain.server.getNetwork()).passphrase, Networks.TESTNET);
const payer = Keypair.random();
const owner = payer.publicKey();
const verifiers = { shield: pinned.shield, transfer: pinned.transfer, unshield: pinned.unshield };
// The same assets and caps as the previous app vault: 10 per deposit, 100 in all, per asset.
const assets: Record<string, string> = previous.assets;
const limits = Object.values(assets).map(asset => ({ asset, perDeposit: 100_000_000n, total: 1_000_000_000n }));
await chain.fund(owner);
const code = await chain.upload("upload-app-vault", payer, wasm);
// Construction checks every verifier's circuit.
const deployed = await chain.create("deploy-app-vault", payer, code, [
  ...constructorArgs(owner, verifiers, 0, owner, limits), addr(pinned.combine), addr(pinned.payroll),
]);
const app = {
  network: "testnet", contract: deployed.id, ledger: deployed.record.ledger, tx: deployed.record.hash,
  assets, verifiers, combine: pinned.combine, payroll: pinned.payroll, code_hash: build.vault.sha256, verifier_code_hash: build.verifier.sha256,
  owner, build: { commit: build.commit, features: "default (mainnet)" },
};
await writeFile(process.argv[5]!, JSON.stringify(app, null, 2) + "\n", { flag: "wx" });
console.log(deployed.id, deployed.record.ledger, deployed.record.hash);
const history = scValToNative(await chain.read(owner, deployed.id, "history", [bytes(Buffer.alloc(32))]));
assert.equal(history[0], 0);
assert.equal(scValToNative(await chain.read(owner, deployed.id, "fee")).bps, 0);
console.log("Confirmed an empty journal and zero fees");
