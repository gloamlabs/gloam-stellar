// Fresh testnet app instance only. No disk keys, no mutation of the prior vault.
import { readFile, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import { Keypair, Networks, scValToNative } from "@stellar/stellar-sdk";
import { Chain, TESTNET } from "./stellar.ts";
import { addr, bytes, constructorArgs } from "./vault.ts";

if (process.argv[2] !== "testnet" || process.argv.length !== 5)
  throw Error("Usage: node src/deploy-app-testnet.ts testnet <vault.wasm> <new output file>");
const dir = new URL("../../../experiments/two-input/", import.meta.url);
const legacy = JSON.parse(await readFile(new URL("legacy-testnet.json", dir), "utf8"));
const build = JSON.parse(await readFile(new URL("testnet/2026-12-17T14-45-41-002Z/manifest.json", dir), "utf8"));
const wasm = await readFile(process.argv[3]!);
const code = createHash("sha256").update(wasm).digest();
assert.equal(code.toString("hex"), build.vault_code_hash);
const chain = new Chain(TESTNET);
assert.equal((await chain.server.getNetwork()).passphrase, Networks.TESTNET);
assert.equal(legacy.network, "testnet");
assert.equal(build.network, "testnet");
const payer = Keypair.random();
const owner = payer.publicKey();
const verifiers = { ...legacy.verifiers, transfer: build.transfer_memo_verifier };
const combine = build.verifier;
const limits = (Object.values(legacy.assets) as string[]).map(asset => ({ asset, perDeposit: 100_000_000n, total: 1_000_000_000n }));
await chain.fund(owner);
// The previously confirmed hardened two-input deployment already uploaded this exact code.
// Construction checks all verifier IDs and readiness.
const deployed = await chain.create("deploy-testnet-app", payer, code, [
  ...constructorArgs(owner, verifiers, 0, owner, limits), addr(combine),
]);
const app = {network:"testnet", contract:deployed.id, ledger:deployed.record.ledger, tx:deployed.record.hash,
  assets:legacy.assets, verifiers, combine, code_hash:build.vault_code_hash, verifier_code_hash:build.verifier_code_hash, owner};
await writeFile(process.argv[4]!, JSON.stringify(app,null,2)+"\n",{ flag:"wx" });
console.log(deployed.id, deployed.record.ledger, deployed.record.hash);
const history = scValToNative(await chain.read(owner, deployed.id, "history", [bytes(Buffer.alloc(32))]));
assert.equal(history[0], 0);
assert.equal(scValToNative(await chain.read(owner, deployed.id, "fee")).bps, 0);
console.log("Confirmed empty testnet journal and zero fees");
