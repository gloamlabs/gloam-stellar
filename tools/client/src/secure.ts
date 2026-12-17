// Making a received payment final: the payee side of a private send.
//
// A Gloam note is spent by revealing nullifier = Poseidon(secret, commitment), and the payer
// picks the secret of every note it sends. Until the payee moves a received note, the payer can
// spend it too and take the money back, before or after the payee has seen it arrive.
//
// Securing moves it: a private send of the whole amount from the received note into a fresh
// note whose secret only the payee's receive key can derive (memo.ts, securedSecret), with a
// zero-value change note. Once that send lands, the received note's nullifier is spent by the
// payee and the money is the payee's alone. If the payer spends it first, the move cannot land
// and the payment is reported as spent, never as received. The fresh note is sealed to the
// payee's own receive key in the send's message, so it is found again from the key alone.
//
// This is the Stellar form of the SDK's sweep (packages/sdk/src/sweep.ts in the monorepo), the
// move the EVM app and x402 payees make before they treat a payment as theirs.
import type { Keypair } from "@stellar/stellar-sdk";
import type { ReceiveKey } from "@gloamtrade/sdk";
import { randomSecret } from "./field.ts";
import type { History } from "./history.ts";
import { scanPayments, sealPayment, securedSecret, type Scanned } from "./memo.ts";
import { makeNote, type Note } from "./note.ts";
import { poseidon3 } from "./poseidon.ts";
import type { Prover } from "./prover.ts";
import type { Vault } from "./vault.ts";

type Indexed = Note & { index: number };

/**
 * One payment sealed to a receive key.
 * - `open`: not spent and not secured. Its payer can still take it back: secure it first.
 * - `secured`: moved into `secured`, a note only this key can spend. Final.
 * - `spent`: spent before it was secured, by its payer taking it back or by this wallet
 *   spending it directly. Never count it as received.
 */
export type ReceivedPayment = {
  /** The note as it was received. For a payment its payer knows the secret too. */
  note: Indexed;
  state: "open" | "secured" | "spent";
  /** The note the payment was secured into, and whether that note has since been spent. */
  secured: (Indexed & { spent: boolean }) | null;
};

/** The payments sealed to `key`, each with whether it is final. */
export async function receivedPayments(v: Vault, key: ReceiveKey, snapshot?: History): Promise<ReceivedPayment[]> {
  const scanned = await scanPayments(v, key, snapshot);
  const securedBy = new Map<bigint, Scanned>();
  for (const n of scanned) if (n.secured && n.secures !== undefined) securedBy.set(n.secures, n);
  const out: ReceivedPayment[] = [];
  const listed = new Set<bigint>();
  for (const n of scanned) {
    if (n.secured) continue;
    const into = securedBy.get(n.nullifier);
    if (into) listed.add(into.commitment);
    out.push({
      note: strip(n),
      state: into ? "secured" : n.spent ? "spent" : "open",
      secured: into ? { ...strip(into), spent: into.spent } : null,
    });
  }
  // A note secured from a payment this key cannot open (sealed to another key) still counts.
  for (const n of scanned) {
    if (n.secured && !listed.has(n.commitment)) out.push({ note: strip(n), state: "secured", secured: { ...strip(n), spent: n.spent } });
  }
  return out.sort((a, b) => a.note.index - b.note.index);
}

function strip(n: Scanned): Indexed {
  const { spent: _s, secured: _d, secures: _p, ...note } = n;
  return note;
}

export type SecureResult =
  /** The payment is the payee's alone: `note` is the secured note. `already`: an earlier move did it. */
  | { status: "secured"; note: Indexed; already: boolean; hash?: string }
  /** Spent by something other than this move before it could land (the payer took it back,
   * or this wallet spent it directly). Nothing was received. */
  | { status: "spent" };

type SecureArgs = {
  vault: Vault;
  /** The receive key the payment was sealed to. The secured note is sealed back to it. */
  key: ReceiveKey;
  /** Signs and pays the network fee. Any account: the proof does not name one. */
  sender: Keypair;
  prover: Pick<Prover, "transfer">;
  /** A payment from scanPayments (or receivedPayments' `note`). */
  payment: Indexed & { secured?: boolean };
  snapshot?: History;
};

/**
 * Secure one received payment: move it into a note only `key` can spend, and report it final
 * only once the vault's history shows that move. Safe to call again: the secured note is the
 * same every time, so an earlier move that landed is found instead of repeated. A send whose
 * outcome is unclear is settled from the chain, never by sending again.
 */
export async function securePayment({ vault, key, sender, prover, payment, snapshot }: SecureArgs): Promise<SecureResult> {
  if (payment.secured) return { status: "secured", note: { ...payment }, already: true };
  const source = sender.publicKey();
  let history = snapshot ?? await vault.history();
  if (history.vault !== vault.id || history.passphrase !== vault.chain.net.passphrase)
    throw new Error("Payment history belongs to a different vault or network.");
  if (history.tree.leaf(payment.index) !== payment.commitment) throw new Error("The payment is not at its index in this vault.");
  const checked = makeNote(payment.amount, payment.asset, payment.secret);
  if (checked.commitment !== payment.commitment || checked.nullifier !== payment.nullifier)
    throw new Error("The payment does not match its saved fields.");
  const fresh = makeNote(payment.amount, payment.asset, securedSecret(key, history.passphrase, vault.id, payment.nullifier));

  let known = outcome(history, payment, fresh);
  // The RPC can be ahead of the history just read: a spend it shows is settled from a fresh read.
  if (!known && await vault.isSpent(source, payment.nullifier)) {
    history = await vault.history();
    known = outcome(history, payment, fresh);
    if (!known) throw new Error("The payment reads spent, but its spend is not in the vault history yet. Read again.");
  }
  if (known) return known.status === "secured" ? { ...known, already: true } : known;

  const root = history.tree.root();
  if (!(await vault.isKnownRoot(source, root))) throw new Error("The vault no longer accepts this history's root. Read it again.");
  const changeSecret = randomSecret();
  const change = { secret: changeSecret, asset: payment.asset, amount: 0n, commitment: poseidon3(changeSecret, 0n, fresh.assetInput) };
  // Seal first: the proof binds the exact message bytes.
  const memo = await sealPayment(fresh, vault.id, key.tag, { secures: payment.nullifier });
  const proof = await prover.transfer({ root, input: checked, path: history.tree.path(payment.index), payment: fresh, change, memo });

  // The payer may have spent it while the proof was made: nothing is sent then.
  if (await vault.isSpent(source, payment.nullifier)) {
    const after = outcome(await vault.history(), payment, fresh);
    if (after) return after.status === "secured" ? { ...after, already: true } : after;
    throw new Error("The payment reads spent, but its spend is not in the vault history yet. Read again.");
  }

  let hash: string | undefined;
  let failure: unknown;
  try {
    hash = (await vault.transfer("secure-payment", sender, proof, memo)).record.hash;
  } catch (error) {
    failure = error;
  }
  // Decide from the chain, not from the call: a failed call may have landed, a lost race may not.
  const landed = outcome(await vault.history(), payment, fresh);
  if (landed) return landed.status === "secured" ? { ...landed, already: false, ...(hash ? { hash } : {}) } : landed;
  if (failure) throw failure;
  throw new Error("The move was sent, but the vault history does not show it yet. Read again before retrying.");
}

/** What the history says about the payment: secured into `fresh`, spent otherwise, or nothing yet. */
function outcome(h: History, payment: Note, fresh: Note): { status: "secured"; note: Indexed } | { status: "spent" } | null {
  const event = h.events.find(e => e.nullifiers.includes(payment.nullifier));
  if (event) {
    return event.kind === "transfer" && event.leaves[0] === fresh.commitment && h.tree.leaf(event.index) === fresh.commitment
      ? { status: "secured", note: { ...fresh, index: event.index } }
      : { status: "spent" };
  }
  return h.spent.has(payment.nullifier) ? { status: "spent" } : null;
}
