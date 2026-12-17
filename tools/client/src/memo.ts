// Payment messages: the payer seals the new note to the payee's Gloam receive key with the Gloam
// SDK's sealing (post-quantum hybrid when the key has one), and the vault posts it as a
// PaymentMemo event next to the payment's commitment. The payee scans those events, opens the
// ones sealed to it, and keeps a note only if it opens to exactly the commitment named.
//
// A received payment is not final. The payer made the note, so the payer knows its secret
// and can spend it too, before or after the payee scans it. It becomes the payee's alone once
// the payee moves it into a note whose secret only the payee knows (secure.ts, securePayment).
// That note's secret comes from the payee's receive key (securedSecret), so the payee can tell
// a note it secured from one a payer sealed to it, and can find it again from the key alone.
import { openSealedTicket, sealToReceiveTag, type ReceiveKey } from "@gloamtrade/sdk";
import { hmac } from "@noble/hashes/hmac.js";
import { sha256 } from "@noble/hashes/sha2.js";
import { FIELD_ORDER, isField } from "./field.ts";
import { makeNote, type Note } from "./note.ts";
import type { History } from "./history.ts";
import type { Vault } from "./vault.ts";

/**
 * What the payee needs to spend the note. Stellar's format for now; the app may change it.
 * `secures` is set only on a note a payee made to secure a payment it received: the nullifier
 * of that payment. Anyone can write it, so a reader trusts it only after scanPayments checks it.
 */
type Plain = { v: 1; chain: "stellar"; vault: string; asset: string; amount: string; secret: string; secures?: string };

/** A note opened from a payment message, with the payment it claims to secure, if any (unchecked). */
export type Opened = Note & { secures?: bigint };

export async function sealPayment(note: Note, vault: string, receiveTag: string, opts: { secures?: bigint } = {}): Promise<Uint8Array> {
  const plain: Plain = { v: 1, chain: "stellar", vault, asset: note.asset, amount: note.amount.toString(), secret: note.secret.toString() };
  if (opts.secures !== undefined) {
    if (!isField(opts.secures)) throw new Error("A secured payment's nullifier must be a field element.");
    plain.secures = opts.secures.toString();
  }
  return new TextEncoder().encode(await sealToReceiveTag(JSON.stringify(plain), receiveTag));
}

/**
 * The secret of the note a payee secures a received payment into: HMAC-SHA-256 under the
 * receive key's private P-256 scalar, over the network, the vault and the payment's
 * nullifier, reduced to a nonzero field element. Only the holder of the receive key can
 * compute it, so a payer cannot make a note that passes for one the payee secured, and the
 * same payment always secures into the same note (a retry cannot make a second one).
 */
export function securedSecret(key: Pick<ReceiveKey, "privateJwk">, passphrase: string, vault: string, nullifier: bigint): bigint {
  const d = key.privateJwk?.d;
  if (typeof d !== "string" || d.length === 0) throw new Error("The receive key has no private part.");
  if (!isField(nullifier)) throw new Error("A nullifier must be a field element.");
  const mac = hmac(sha256, Buffer.from(d, "base64url"),
    new TextEncoder().encode(["gloam/stellar/secured/v1", passphrase, vault, nullifier.toString()].join("\n")));
  return BigInt("0x" + Buffer.from(mac).toString("hex")) % (FIELD_ORDER - 1n) + 1n;
}

export async function openPayment(memo: Uint8Array, commitment: bigint, vault: string, key: ReceiveKey): Promise<Opened | null> {
  let text: string;
  try {
    text = await openSealedTicket(new TextDecoder().decode(memo), key);
  } catch {
    return null;
  }
  let p: Plain;
  try {
    p = JSON.parse(text) as Plain;
  } catch {
    return null;
  }
  if (!p || typeof p !== "object" || p.v !== 1 || p.chain !== "stellar" || p.vault !== vault) return null;
  if (typeof p.amount !== "string" || typeof p.secret !== "string" || typeof p.asset !== "string") return null;
  if (p.secures !== undefined && (typeof p.secures !== "string" || !/^[0-9]{1,78}$/.test(p.secures))) return null;
  try {
    const note = makeNote(BigInt(p.amount), p.asset, BigInt(p.secret));
    if (note.commitment !== commitment) return null;
    if (p.secures === undefined) return note;
    const secures = BigInt(p.secures);
    return isField(secures) ? { ...note, secures } : null;
  } catch {
    return null;
  }
}

/**
 * An incoming note, as the vault's history shows it.
 * - `secured`: this key made the note to secure a payment (`secures`, that payment's
 *   nullifier), checked against the key and the vault event. Only this key can spend it.
 * - otherwise a payer made it, and the payer can spend it too until it is secured.
 * - `spent`: its nullifier is spent in this snapshot.
 * A payment is final only once a secured note for it exists (receivedPayments in secure.ts).
 */
export type Scanned = Note & { index: number; spent: boolean; secured: boolean; secures?: bigint };

/**
 * Every note sealed to this key, spent or not, each marked `spent` and `secured`. A note that
 * is not secured is not yet the payee's: its payer can still spend it (and may already have).
 * To ask whether a payment arrived, use receivedPayments; to make one final, securePayment.
 */
export async function scanPayments(v: Vault, key: ReceiveKey, snapshot?: History): Promise<Scanned[]> {
  const history = snapshot ?? await v.history();
  if (history.vault !== v.id || history.passphrase !== v.chain.net.passphrase)
    throw new Error("Payment history belongs to a different vault or network.");
  const found: Scanned[] = [];
  for (const { commitment, index, memo } of history.memos) {
    const opened = await openPayment(memo, commitment, v.id, key);
    if (!opened || history.tree.leaf(index) !== commitment) continue;
    const { secures, ...note } = opened;
    // A secured note is one this key's secret derivation made, created by the very send that
    // spent the payment it names. A marker from anyone else is ignored: the note is a payment.
    const event = history.events.find(e => e.index === index);
    const secured = secures !== undefined && event?.kind === "transfer" && event.nullifiers[0] === secures &&
      note.secret === securedSecret(key, history.passphrase, v.id, secures);
    found.push({ ...note, index, spent: history.spent.has(note.nullifier), secured, ...(secured ? { secures } : {}) });
  }
  return found;
}
