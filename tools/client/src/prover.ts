// Post-quantum proofs for the vault's three calls, from Gloam's prover (vendor/pq-prover.mjs and
// pq_prover.wasm). Each proof is checked locally against the public inputs the vault will
// compute before anything is sent.
import * as pq from "../vendor/pq-prover.mjs";
import type { Circuit, ProverFiles } from "./artifacts.ts";
import type { Note } from "./note.ts";
import type { MerklePath } from "./tree.ts";
import { addressInput } from "./field.ts";

export type Proof = { circuit: Circuit; proof: Uint8Array; publicInputs: bigint[] };

type Input = Record<string, string | string[]>;

const s = (x: bigint | number): string => x.toString();

export class Prover {
  private readonly files: ProverFiles;
  private ready: Promise<void> | null = null;

  constructor(files: ProverFiles) {
    this.files = files;
  }

  private init(): Promise<void> {
    if (!this.ready) this.ready = pq.init(this.files.prover);
    return this.ready;
  }

  private async prove(circuit: Circuit, input: Input, expected: bigint[]): Promise<Proof> {
    await this.init();
    const out = await pq.prove(circuit, this.files.blob[circuit], this.files.witness[circuit], input);
    if (out.publicInputs.length !== expected.length || out.publicInputs.some((x, i) => x !== expected[i])) {
      throw new Error(`The ${circuit} proof came out for other public inputs.`);
    }
    if (!(await pq.verify(circuit, out.proof, out.publicInputs))) throw new Error(`The ${circuit} proof does not verify.`);
    return { circuit, proof: out.proof, publicInputs: out.publicInputs };
  }

  /** Deposit: the note commits to exactly (amount, asset). Public inputs [commitment, amount, asset]. */
  shield(note: Note): Promise<Proof> {
    return this.prove(
      "shield",
      { commitment: s(note.commitment), amount: s(note.amount), asset: s(note.assetInput), secret: s(note.secret) },
      [note.commitment, note.amount, note.assetInput]
    );
  }

  /**
   * Private send: spend `input` (at `path` under `root`) into `payment` and `change`, same asset,
   * amounts adding up. Public inputs [root, nullifier, payment, change].
   */
  transfer(args: { root: bigint; input: Note; path: MerklePath; payment: Note; change: Pick<Note, "asset" | "amount" | "secret" | "commitment"> }): Promise<Proof> {
    const { root, input, path, payment, change } = args;
    if (payment.asset !== input.asset || change.asset !== input.asset) throw new Error("A private send keeps the asset.");
    if (payment.amount + change.amount !== input.amount) throw new Error("Payment and change must add up to the note spent.");
    return this.prove(
      "transfer",
      {
        root: s(root),
        nullifier: s(input.nullifier),
        newCommitment0: s(payment.commitment),
        newCommitment1: s(change.commitment),
        secretIn: s(input.secret),
        amountIn: s(input.amount),
        asset: s(input.assetInput),
        pathElements: path.pathElements.map(s),
        pathIndices: path.pathIndices.map(s),
        secretPay: s(payment.secret),
        amountPay: s(payment.amount),
        secretChange: s(change.secret),
        amountChange: s(change.amount),
      },
      [root, input.nullifier, payment.commitment, change.commitment]
    );
  }

  /** Cash out the whole note to `recipient`. Public inputs [root, nullifier, asset, amount, recipient]. */
  unshield(args: { root: bigint; note: Note; path: MerklePath; recipient: string }): Promise<Proof> {
    const { root, note, path, recipient } = args;
    const to = addressInput(recipient);
    return this.prove(
      "unshield",
      {
        root: s(root),
        nullifier: s(note.nullifier),
        asset: s(note.assetInput),
        amount: s(note.amount),
        recipient: s(to),
        secret: s(note.secret),
        pathElements: path.pathElements.map(s),
        pathIndices: path.pathIndices.map(s),
      },
      [root, note.nullifier, note.assetInput, note.amount, to]
    );
  }
}
