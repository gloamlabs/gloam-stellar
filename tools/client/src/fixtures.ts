// Real proofs for the vault's tests (contracts/gloam-vault/tests/vault.rs), for the addresses the
// test environment gives its assets and recipient. Run after the test that writes them:
//   cargo test --release -p gloam-vault --test vault write_setup -- --ignored
//   node tools/client/src/fixtures.ts
// Notes use fixed secrets so commitments and roots stay the same from run to run (the proofs'
// bytes still change: proving is randomized). Each private send binds its payment message;
// the scenario records the message (hex) with the step.
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { loadProverFiles } from "./artifacts.ts";
import { toHex, toWord } from "./field.ts";
import { makeNote, type Note } from "./note.ts";
import { Prover, type Proof } from "./prover.ts";
import { NoteTree } from "./tree.ts";

const OUT = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "fixtures", "vault");
const setup = JSON.parse(await readFile(join(OUT, "setup.json"), "utf8")) as { asset: string; recipient: string };

const w = (x: bigint): string => toHex(toWord(x));
const prover = new Prover(await loadProverFiles());
const steps: Record<string, Record<string, string>> = {};

async function save(name: string, p: Proof, fields: Record<string, string>): Promise<void> {
  await writeFile(join(OUT, `${name}.proof`), p.proof);
  steps[name] = { ...fields, proof: `${name}.proof`, bytes: String(p.proof.length) };
  console.log(`${name}: ${p.proof.length} bytes`);
}

const note = (amount: bigint, secret: bigint): Note => makeNote(amount, setup.asset, secret);
const a = note(1000n, 0x1001n);
const b = note(500n, 0x1002n);
const pay = note(600n, 0x2001n);
const change = note(400n, 0x2002n);

// the vault's tree as the scenario grows it
const t1 = new NoteTree();
t1.insert(a.commitment);
const t2 = new NoteTree();
[a, b].forEach((n) => t2.insert(n.commitment));
const t3 = new NoteTree();
[a, b, pay, change].forEach((n) => t3.insert(n.commitment));

await mkdir(OUT, { recursive: true });
for (const [name, n] of [["shield_a", a], ["shield_b", b]] as const) {
  await save(name, await prover.shield(n), { commitment: w(n.commitment), amount: n.amount.toString() });
}

// A private send of note A proven against the root after A alone, which is no longer the
// latest root once B is in: the vault keeps its recent roots. Its message is 512 bytes of 7.
const memo = new Uint8Array(512).fill(7);
await save("transfer", await prover.transfer({ root: t1.root(), input: a, path: t1.path(0), payment: pay, change, memo }), {
  root: w(t1.root()),
  nullifier: w(a.nullifier),
  payment: w(pay.commitment),
  change: w(change.commitment),
  memo: toHex(memo),
});

await save("unshield", await prover.unshield({ root: t3.root(), note: pay, path: t3.path(2), recipient: setup.recipient }), {
  root: w(t3.root()),
  nullifier: w(pay.nullifier),
  amount: pay.amount.toString(),
});

// Note A spent a second time, by a private send to other notes and by a cash out.
const pay2 = note(999n, 0x3001n);
const change2 = note(1n, 0x3002n);
await save("transfer_again", await prover.transfer({ root: t1.root(), input: a, path: t1.path(0), payment: pay2, change: change2, memo: new Uint8Array() }), {
  root: w(t1.root()),
  nullifier: w(a.nullifier),
  payment: w(pay2.commitment),
  change: w(change2.commitment),
  memo: "",
});
await save("unshield_a", await prover.unshield({ root: t2.root(), note: a, path: t2.path(0), recipient: setup.recipient }), {
  root: w(t2.root()),
  nullifier: w(a.nullifier),
  amount: a.amount.toString(),
});

// A valid proof of note B under a root the vault never had (B next to a leaf that is not a note).
const fake = new NoteTree();
[a.commitment, b.commitment, 0x4444n].forEach((c) => fake.insert(c));
const pay3 = note(250n, 0x5001n);
const change3 = note(250n, 0x5002n);
await save("transfer_unknown_root", await prover.transfer({ root: fake.root(), input: b, path: fake.path(1), payment: pay3, change: change3, memo: new Uint8Array() }), {
  root: w(fake.root()),
  nullifier: w(b.nullifier),
  payment: w(pay3.commitment),
  change: w(change3.commitment),
  memo: "",
});

const roots = { after_a: w(t1.root()), after_b: w(t2.root()), after_transfer: w(t3.root()) };
await writeFile(join(OUT, "scenario.json"), JSON.stringify({ setup, roots, steps }, null, 2) + "\n");
console.log(`wrote ${join(OUT, "scenario.json")}`);
