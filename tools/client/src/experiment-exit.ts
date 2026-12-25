// Testnet: private vault balance -> another chain, and back, over Circle's CCTP.
//
//   node src/experiment-exit.ts testnet deploy   a factory for the app (experiments/exit/app-testnet.json)
//   node src/experiment-exit.ts testnet run      the round trip through it, from a fresh vault     (or: make exit-testnet)
//
// Needs the vault's build (`make build`). The vault is new on every run, with the app testnet vault's
// verifiers: testnet nodes keep a week of events, so an older vault's history can't be read back.
//
// Out: a note in that vault is cashed out to an exit address, `send` burns it to Arc
// testnet, and Circle's forwarder mints it there. Arc pays gas in USDC, so that also funds a new
// Arc key. In: that key burns on Arc to Circle's CctpForwarder, which pays a new Stellar account.
//
// Every key is made here, held in memory and never printed. Results hold public values only.
import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { Asset, Keypair, Networks, Operation, scValToNative, StrKey } from "@stellar/stellar-sdk";
import { createPublicClient, createWalletClient, defineChain, http, parseAbi, toHex } from "viem";
import { generatePrivateKey, privateKeyToAccount } from "viem/accounts";
import { loadProverFiles } from "./artifacts.ts";
import { evmWord, exitAddress, exitArgs, FORWARD_HOOK, readBurnMessage, toStellarHook, type ExitTerms } from "./exit.ts";
import { makeNote } from "./note.ts";
import { Prover } from "./prover.ts";
import { Chain, TESTNET } from "./stellar.ts";
import { Vault, addr, bytes, constructorArgs, i128, sha256Hex } from "./vault.ts";

const [net, mode] = process.argv.slice(2);
if (net !== "testnet" || !["deploy", "run"].includes(mode ?? "") || process.argv.length !== 4) {
  console.error("Usage: node src/experiment-exit.ts testnet deploy|run");
  process.exit(2);
}

// Circle's testnet contracts (developers.circle.com/cctp/references, read 23 Dec 2026).
const CIRCLE = {
  messenger: "CDNG7HXAPBWICI2E3AUBP3YZWZELJLYSB6F5CC7WLDTLTHVM74SLRTHP",
  forwarder: "CA66Q2WFBND6V4UEB7RD4SAXSVIWMD6RA4X3U32ELVFGXV5PJK4T4VSZ",
  usdc: "CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA",
};
const USDC = new Asset("USDC", "GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5");
const IRIS = "https://iris-api-sandbox.circle.com";
const STELLAR = 27;
const ARC = {
  domain: 26,
  usdc: "0x3600000000000000000000000000000000000000",
  messenger: "0x8FE6B999Dc680CcFDD5Bf7EB0974218be2542DAA",
} as const;
const arc = defineChain({
  id: 5042002,
  name: "Arc testnet",
  nativeCurrency: { name: "USDC", symbol: "USDC", decimals: 18 },
  rpcUrls: { default: { http: ["https://arc-testnet.drpc.org"] } },
});
const ERC20 = parseAbi(["function balanceOf(address) view returns (uint256)", "function approve(address,uint256) returns (bool)"]);
const MESSENGER = parseAbi([
  "function depositForBurnWithHook(uint256 amount, uint32 destinationDomain, bytes32 mintRecipient, address burnToken, bytes32 destinationCaller, uint256 maxFee, uint32 minFinalityThreshold, bytes hookData)",
]);

const root = fileURLToPath(new URL("../../../", import.meta.url));
// Another factory: GLOAM_EXIT_DEPLOYMENT, a deployment.json from tools/deploy.sh.
const pin = process.env.GLOAM_EXIT_DEPLOYMENT ?? `${root}experiments/exit/app-testnet.json`;
const chain = new Chain(TESTNET);
assert.equal(USDC.contractId(Networks.TESTNET), CIRCLE.usdc);
assert.equal((await chain.server.getNetwork()).passphrase, Networks.TESTNET);
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const seconds = (since: number) => Math.round((Date.now() - since) / 1000);

type IrisMessage = { status?: string; message?: string; attestation?: string; forwardState?: string; forwardTxHash?: string; destinationMintTxHash?: string };
async function iris(domain: number, tx: string, done: (m: IrisMessage) => boolean, minutes = 25): Promise<IrisMessage> {
  const until = Date.now() + minutes * 60_000;
  let last: IrisMessage | undefined;
  while (Date.now() < until) {
    const r = await fetch(`${IRIS}/v2/messages/${domain}?transactionHash=${tx}`);
    if (r.ok) last = ((await r.json()) as { messages?: IrisMessage[] }).messages?.[0];
    if (last && done(last)) return last;
    await sleep(5000);
  }
  throw new Error(`Circle has not finished ${tx} after ${minutes} minutes: ${JSON.stringify({ status: last?.status, forwardState: last?.forwardState })}`);
}
const signed = (m: IrisMessage) => m.status === "complete" && /^0x[0-9a-f]+$/i.test(m.attestation ?? "") && /^0x[0-9a-f]+$/i.test(m.message ?? "");
const raw = (hex: string) => Uint8Array.from(Buffer.from(hex.slice(2), "hex"));

if (mode === "deploy") {
  const built = `${root}target/wasm32v1-none/release`;
  const exit = await readFile(`${built}/gloam_exit.wasm`);
  const factory = await readFile(`${built}/gloam_exit_factory.wasm`);
  const deployer = Keypair.random();
  await chain.fund(deployer.publicKey());
  const exitCode = await chain.upload("upload-exit", deployer, exit);
  assert.equal(exitCode.toString("hex"), sha256Hex(exit));
  const factoryCode = await chain.upload("upload-factory", deployer, factory);
  const { id, record } = await chain.create("deploy-factory", deployer, factoryCode, [addr(CIRCLE.messenger), addr(CIRCLE.usdc), bytes(exitCode)]);
  const config = scValToNative(await chain.read(deployer.publicKey(), id, "config"));
  assert.deepEqual([config.messenger, config.usdc, Buffer.from(config.exit_code).toString("hex")], [CIRCLE.messenger, CIRCLE.usdc, sha256Hex(exit)]);
  await mkdir(`${root}experiments/exit`, { recursive: true });
  await writeFile(pin, JSON.stringify({
    network: "testnet", factory: id, ledger: record.ledger, tx: record.hash, messenger: CIRCLE.messenger, usdc: CIRCLE.usdc,
    exit_code: sha256Hex(exit), factory_code: sha256Hex(factory), transactions: chain.records,
  }, null, 2) + "\n", { flag: "wx" });
  console.log(id, record.hash);
  process.exit(0);
}

const app = JSON.parse(await readFile(`${root}experiments/two-input/app-testnet.json`, "utf8"));
const pinned = JSON.parse(await readFile(pin, "utf8"));
const factory = (pinned.exit?.factory ?? pinned.factory) as string;
const out = `${root}experiments/exit/testnet/${new Date().toISOString().replace(/[:.]/g, "-")}`;
await mkdir(out, { recursive: true });
const result: Record<string, unknown> = { network: "testnet", status: "running", factory, keys: "Made for this run, held in memory only." };
const evm: Record<string, unknown>[] = [];
const save = async () => {
  await writeFile(`${out}/summary.json`, JSON.stringify({ stellar: chain.records, arc: evm }, null, 2) + "\n");
  await writeFile(`${out}/manifest.json`, JSON.stringify(result, (_, v) => (typeof v === "bigint" ? v.toString() : v), 2) + "\n");
};
chain.onRecord = async (r) => {
  console.log(`${r.step}: ${r.hash}, ${r.instructions} instructions, ${r.fee_charged} stroops`);
  await save();
};

try {
  const payer = Keypair.random();
  const relay = Keypair.random();
  const stranger = Keypair.random();
  const person = Keypair.random();
  for (const k of [payer, relay, stranger, person]) await chain.fund(k.publicKey());
  const balance = async (who: string) => BigInt(scValToNative(await chain.read(payer.publicKey(), CIRCLE.usdc, "balance", [addr(who)])));

  await chain.send("trustline-payer", payer, Operation.changeTrust({ asset: USDC }), { classic: true });
  await chain.send("fund-testnet-usdc", payer, Operation.pathPaymentStrictReceive({
    sendAsset: Asset.native(), sendMax: "200", destination: payer.publicKey(), destAsset: USDC, destAmount: "5", path: [],
  }), { classic: true });

  // ─────────────────────────────────────────── out: vault -> exit -> Arc
  const arcKey = privateKeyToAccount(generatePrivateKey());
  result.arc_recipient = arcKey.address;
  const quotes = (await (await fetch(`${IRIS}/v2/burn/USDC/fees/${STELLAR}/${ARC.domain}?forward=true`)).json()) as { finalityThreshold: number; minimumFee: number; forwardFee: { low: number; med: number; high: number } }[];
  const quote = quotes.find((q) => q.finalityThreshold === 2000)!;
  result.forward_fee_quote = quote;
  const terms: ExitTerms = {
    domain: ARC.domain, recipient: evmWord(arcKey.address), maxFee: BigInt(quote.forwardFee.high) * 10n, hook: FORWARD_HOOK,
    salt: Uint8Array.from(globalThis.crypto.getRandomValues(new Uint8Array(32))),
  };
  const exit = exitAddress(factory, Networks.TESTNET, terms);
  assert.equal(scValToNative(await chain.read(payer.publicKey(), factory, "address", exitArgs(terms))), exit, "The address computed here is the factory's");
  result.exit = exit;

  const code = await chain.upload("upload-vault", payer, await readFile(`${root}target/wasm32v1-none/release/gloam_vault.wasm`));
  // A rehearsal names the build it must deploy (tools/rehearse-testnet.sh).
  if (process.env.GLOAM_EXPECT_VAULT_SHA) assert.equal(code.toString("hex"), process.env.GLOAM_EXPECT_VAULT_SHA, "vault build");
  const deployed = await chain.create("deploy-vault", payer, code, [
    ...constructorArgs(payer.publicKey(), app.verifiers, 0, payer.publicKey(), [{ asset: CIRCLE.usdc, perDeposit: 100_000_000n, total: 1_000_000_000n }]),
    addr(app.combine), addr(app.payroll),
  ]);
  Object.assign(result, { vault: deployed.id, vault_code_hash: code.toString("hex") });
  const vault = new Vault(chain, deployed.id, deployed.record.ledger);
  const prover = new Prover(await loadProverFiles());
  const note = makeNote(30_000_000n, CIRCLE.usdc);
  await vault.shield("shield", payer, CIRCLE.usdc, note.amount, await prover.shield(note));
  // The RPC's event index can be a few ledgers behind the transaction it just confirmed.
  let { tree } = await vault.history();
  const at = () => Array.from({ length: tree.size }, (_, i) => i).find((i) => tree.leaf(i) === note.commitment);
  for (let i = 0; i < 20 && at() === undefined; i++) {
    await sleep(3000);
    ({ tree } = await vault.history());
  }
  const index = at();
  assert.ok(index !== undefined, "the note is in the vault's history");
  let started = Date.now();
  const proof = await prover.unshield({ root: tree.root(), note, path: tree.path(index), recipient: exit });
  result.unshield_proof_seconds = seconds(started);
  await vault.unshield("cash-out-to-exit", relay, proof, CIRCLE.usdc, exit);
  assert.equal(await balance(exit), 30_000_000n, "The money is at an address where nothing exists yet");

  // Nobody can take it anywhere else: other terms are another address, where there is nothing.
  const mallory = evmWord("0x000000000000000000000000000000000000dEaD");
  for (const [what, other] of [["recipient", { ...terms, recipient: mallory }], ["max fee", { ...terms, maxFee: 29_999_990n }], ["domain", { ...terms, domain: 6 }], ["hook", { ...terms, hook: new Uint8Array() }]] as const) {
    assert.match(String(await chain.simulateError(stranger.publicKey(), factory, "send", exitArgs(other))), /Error\(Contract, #1\)/, `another ${what}`);
  }
  // Anyone may finish it: an account that has nothing to do with the cash out.
  started = Date.now();
  const sent = await chain.invoke("send", stranger, factory, "send", exitArgs(terms));
  assert.equal(scValToNative(sent.returnValue!), 30_000_000n);
  assert.equal(await balance(exit), 0n);
  assert.match(String(await chain.simulateError(stranger.publicKey(), factory, "send", exitArgs(terms))), /Error\(Contract, #1\)/, "a second send has nothing to send");

  const first = await iris(STELLAR, sent.record.hash, signed);
  const attested = seconds(started);
  const burn = readBurnMessage(raw(first.message!));
  assert.deepEqual(
    [burn.sourceDomain, burn.destinationDomain, burn.mintRecipient, burn.destinationCaller, burn.amount, burn.maxFee, burn.sender, burn.minFinality],
    [STELLAR, ARC.domain, Buffer.from(terms.recipient).toString("hex"), "0".repeat(64), 3_000_000n, terms.maxFee / 10n, Buffer.from(StrKey.decodeContract(exit)).toString("hex"), 2000]
  );
  assert.deepEqual(burn.hook, FORWARD_HOOK);
  const arcRead = createPublicClient({ chain: arc, transport: http() });
  const arcUsdc = () => arcRead.readContract({ address: ARC.usdc, abi: ERC20, functionName: "balanceOf", args: [arcKey.address] });
  while ((await arcUsdc()) === 0n && seconds(started) < 1500) await sleep(3000);
  const arrived = await arcUsdc();
  const delivered = seconds(started);
  assert.ok(arrived > 0n, "Circle's forwarder minted on Arc");
  const after = await iris(STELLAR, sent.record.hash, (m) => !!m.forwardTxHash || !!m.destinationMintTxHash, 3).catch(() => first);
  result.out = {
    burn_tx: sent.record.hash, amount: 3_000_000n, max_fee: burn.maxFee, arrived, circle_took: 3_000_000n - arrived,
    seconds_to_attestation: attested, seconds_to_arrival: delivered, forward_state: after.forwardState, mint_tx: after.forwardTxHash ?? after.destinationMintTxHash,
    iris_fields: Object.keys(after),
  };
  console.log("out", result.out);
  await save();

  // Late money with a seventh decimal, straight at the exit's address: the same destination.
  await chain.invoke("late-payment", payer, CIRCLE.usdc, "transfer", [addr(payer.publicKey()), addr(exit), i128(15_000_007n)]);
  const late = await chain.invoke("send-late", stranger, factory, "send", exitArgs(terms));
  assert.equal(scValToNative(late.returnValue!), 15_000_000n);
  assert.equal(await balance(exit), 7n, "The seventh decimal stays");
  const lateBurn = readBurnMessage(raw((await iris(STELLAR, late.record.hash, signed)).message!));
  assert.deepEqual([lateBurn.amount, lateBurn.mintRecipient, lateBurn.maxFee], [1_500_000n, burn.mintRecipient, burn.maxFee]);
  while ((await arcUsdc()) === arrived && seconds(started) < 3000) await sleep(3000);
  result.late = { burn_tx: late.record.hash, amount: lateBurn.amount, left_at_exit: 7, arrived: (await arcUsdc()) - arrived };
  console.log("late", result.late);
  await save();

  // ─────────────────────────────────────────── in: Arc -> CctpForwarder -> a new account
  const wallet = createWalletClient({ account: arcKey, chain: arc, transport: http() });
  const arcSend = async (step: string, hash: `0x${string}`) => {
    const r = await arcRead.waitForTransactionReceipt({ hash });
    assert.equal(r.status, "success", step);
    evm.push({ step, hash, block: Number(r.blockNumber), gas: Number(r.gasUsed), usdc_fee: Number(r.gasUsed * r.effectiveGasPrice) / 1e18 });
    console.log(step, hash);
    await save();
  };
  const amount = 2_000_001n;
  const forwarder = toHex(Uint8Array.from(StrKey.decodeContract(CIRCLE.forwarder)));
  const hook = toStellarHook(person.publicKey());
  await arcSend("arc-approve", await wallet.writeContract({ address: ARC.usdc, abi: ERC20, functionName: "approve", args: [ARC.messenger, amount] }));
  started = Date.now();
  const burnIn = await wallet.writeContract({
    address: ARC.messenger, abi: MESSENGER, functionName: "depositForBurnWithHook",
    args: [amount, STELLAR, forwarder, ARC.usdc, forwarder, 0n, 2000, toHex(hook)],
  });
  await arcSend("arc-burn", burnIn);
  const inbound = await iris(ARC.domain, burnIn, signed);
  const inAttested = seconds(started);
  const m = readBurnMessage(raw(inbound.message!));
  assert.deepEqual([m.destinationDomain, m.mintRecipient, m.destinationCaller, m.amount], [STELLAR, forwarder.slice(2), forwarder.slice(2), amount]);
  assert.deepEqual(m.hook, hook);
  const mint = [bytes(raw(inbound.message!)), bytes(raw(inbound.attestation!))];
  // Without a USDC trustline the forward fails and nothing is used up; with one, it goes through.
  const refused = await chain.simulateError(relay.publicKey(), CIRCLE.forwarder, "mint_and_forward", mint);
  assert.ok(refused, "no trustline yet");
  await chain.send("trustline-person", person, Operation.changeTrust({ asset: USDC }), { classic: true });
  await chain.invoke("mint-and-forward", relay, CIRCLE.forwarder, "mint_and_forward", mint);
  assert.equal(await balance(person.publicKey()), amount * 10n - m.feeExecuted * 10n);
  const again = await chain.simulateError(relay.publicKey(), CIRCLE.forwarder, "mint_and_forward", mint);
  assert.ok(again, "a message is used once");
  result.in = {
    burn_tx: burnIn, amount, fee: m.feeExecuted, arrived_7_decimals: await balance(person.publicKey()), recipient: person.publicKey(),
    seconds_to_attestation: inAttested, seconds_to_arrival: seconds(started),
    without_trustline: refused.split("\n")[0]!.slice(0, 200), used_twice: again.split("\n")[0]!.slice(0, 200),
  };
  console.log("in", result.in);
  result.status = "complete";
  await save();
  console.log(`Complete: ${out}`);
} catch (error) {
  result.status = "failed";
  result.error = (error instanceof Error ? error.message : String(error)).slice(0, 1500);
  await save();
  console.error(error);
  process.exitCode = 1;
}
