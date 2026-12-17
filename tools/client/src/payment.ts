import { MAX_AMOUNT, memoInput, randomSecret } from "./field.ts";
import { makeNote, type Note } from "./note.ts";
import { poseidon3 } from "./poseidon.ts";
import { TREE_DEPTH, type NoteTree, type MerklePath } from "./tree.ts";

type Indexed = Note & { index: number };
type Spend = { note: Indexed; path: MerklePath };
type Selection = { kind: "single"; inputs: [Spend] } | { kind: "pair"; inputs: [Spend, Spend] };
type Request = {
  tree: NoteTree;
  asset: string;
  amount: bigint;
  notes: readonly Note[];
  /** Nullifiers already spent or reserved by another in-flight payment in this vault. */
  unavailable: ReadonlySet<bigint>;
  /** Only the isolated two-input vault accepts this. */
  allowTwo?: boolean;
};

export type PaymentPlan = Selection & {
  root: bigint;
  payment: Note;
  /** Only a positive change note belongs in the wallet. */
  change: Note | null;
  /** The circuit always needs a second commitment, including on exact payments. */
  changeOutput: Pick<Note, "amount" | "asset" | "secret" | "commitment">;
};

/** Work locally on one vault snapshot. Never split an atomic request into partial transfers.
 * Plans contain secrets. Before submitting, recheck the selected nullifiers and root.
 */
export function planPayment({ tree, asset, amount, notes, unavailable, allowTwo = false }: Request): PaymentPlan {
  if (typeof amount !== "bigint" || amount <= 0n || amount > MAX_AMOUNT) throw new Error("Invalid payment amount.");
  if (tree.size > 2 ** TREE_DEPTH - 2) throw new Error("The vault needs space for both output commitments.");
  const seen = new Set<bigint>();
  const candidates: Indexed[] = [];
  for (const n of notes) {
    if (n.asset !== asset || n.index === undefined) continue;
    const index = n.index;
    if (!Number.isSafeInteger(index) || index < 0 || tree.leaf(index) !== n.commitment)
      throw new Error("The indexed note does not match this vault tree.");
    if (typeof n.secret !== "bigint" || typeof n.amount !== "bigint") throw new Error("Invalid note fields.");
    const checked = makeNote(n.amount, asset, n.secret);
    if (checked.commitment !== n.commitment || checked.nullifier !== n.nullifier || checked.assetInput !== n.assetInput)
      throw new Error("The note does not match its saved fields.");
    if (unavailable.has(n.nullifier) || seen.has(n.nullifier)) continue;
    seen.add(n.nullifier);
    candidates.push({ ...checked, index });
  }
  candidates.sort((a, b) => a.amount === b.amount ? a.index - b.index : a.amount < b.amount ? -1 : 1);
  const spend = (note: Indexed): Spend => ({ note, path: tree.path(note.index) });
  const single = candidates.find(n => n.amount >= amount);
  let selected: Selection | undefined;
  if (single) {
    selected = { kind: "single", inputs: [spend(single)] };
  } else if (allowTwo) {
    // Sorted two-pointer search finds the least change without enumerating all pairs.
    let best: [Indexed, Indexed] | undefined;
    for (let lo = 0, hi = candidates.length - 1; lo < hi;) {
      const a = candidates[lo]!, b = candidates[hi]!;
      const sum = a.amount + b.amount;
      if (sum < amount) { lo++; continue; }
      if (!best || sum < best[0].amount + best[1].amount) best = [a, b];
      if (sum === amount) break;
      hi--;
    }
    if (best) {
      const [a, b] = best.sort((a, b) => a.index - b.index);
      selected = { kind: "pair", inputs: [spend(a), spend(b)] };
    }
  }
  if (!selected) throw new Error(allowTwo ? "No one or two available notes cover the payment." : "No single available note covers the payment.");
  const remainder = selected.inputs.reduce((balance, input) => balance + input.note.amount, -amount);
  const payment = makeNote(amount, asset);
  const change = remainder > 0n ? makeNote(remainder, asset) : null;
  const secret = change?.secret ?? randomSecret();
  const changeOutput = change ?? { secret, asset, amount: 0n, commitment: poseidon3(secret, 0n, payment.assetInput) };
  if (payment.commitment === changeOutput.commitment) throw new Error("Duplicate output commitments.");
  return { ...selected, root: tree.root(), payment, change, changeOutput };
}

/**
 * Witness shape for the experimental transfer2 circuit (id 6) only. `memo` is the sealed
 * payment message, exactly the bytes prepare2/settle2 will carry: the proof binds its word,
 * the last public input. The vault takes the first five as call arguments and computes the
 * sixth from the message. Never log or persist the input.
 */
export function twoInputWitness(plan: PaymentPlan, memo: Uint8Array) {
  if (plan.kind !== "pair") throw new Error("This plan needs a single-input proof.");
  if (!(memo instanceof Uint8Array)) throw new Error("Seal the payment message before proving.");
  const { root, inputs, payment, changeOutput: change } = plan;
  const nullifiers = inputs.map(i => i.note.nullifier);
  const m = memoInput(memo);
  return {
    publicInputs: [root, ...nullifiers, payment.commitment, change.commitment, m],
    input: {
      root, nullifiers, newCommitment0: payment.commitment, newCommitment1: change.commitment, memo: m,
      secretIn: inputs.map(i => i.note.secret), amountIn: inputs.map(i => i.note.amount), asset: payment.assetInput,
      pathElements: inputs.map(i => i.path.pathElements), pathIndices: inputs.map(i => i.path.pathIndices),
      secretPay: payment.secret, amountPay: payment.amount, secretChange: change.secret, amountChange: change.amount,
    },
  };
}
