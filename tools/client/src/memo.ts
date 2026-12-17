// Payment messages: the payer seals the new note to the payee's Gloam receive key with the Gloam
// SDK's sealing (post-quantum hybrid when the key has one), and the vault posts it as a
// PaymentMemo event next to the payment's commitment. The payee scans those events, opens the
// ones sealed to it, and keeps a note only if it opens to exactly the commitment named.
import { openSealedTicket, sealToReceiveTag, type ReceiveKey } from "@gloamtrade/sdk";
import { makeNote, type Note } from "./note.ts";
import type { History } from "./history.ts";
import type { Vault } from "./vault.ts";

/** What the payee needs to spend the note. Stellar's format for now; the app may change it. */
type Plain = { v: 1; chain: "stellar"; vault: string; asset: string; amount: string; secret: string };

export async function sealPayment(note: Note, vault: string, receiveTag: string): Promise<Uint8Array> {
  const plain: Plain = { v: 1, chain: "stellar", vault, asset: note.asset, amount: note.amount.toString(), secret: note.secret.toString() };
  return new TextEncoder().encode(await sealToReceiveTag(JSON.stringify(plain), receiveTag));
}

export async function openPayment(memo: Uint8Array, commitment: bigint, vault: string, key: ReceiveKey): Promise<Note | null> {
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
  try {
    const note = makeNote(BigInt(p.amount), p.asset, BigInt(p.secret));
    return note.commitment === commitment ? note : null;
  } catch {
    return null;
  }
}

/** Return incoming notes, including spent ones. The planner filters spends from this same snapshot. */
export async function scanPayments(v: Vault, key: ReceiveKey, snapshot?: History): Promise<Note[]> {
  const history = snapshot ?? await v.history();
  if (history.vault !== v.id || history.passphrase !== v.chain.net.passphrase)
    throw new Error("Payment history belongs to a different vault or network.");
  const found: Note[] = [];
  for (const { commitment, index, memo } of history.memos) {
    const note = await openPayment(memo, commitment, v.id, key);
    if (note && history.tree.leaf(index) === commitment) found.push({ ...note, index });
  }
  return found;
}
