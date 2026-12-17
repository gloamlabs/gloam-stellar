import { openSealedTicket, sealToReceiveTag, type ReceiveKey } from "@gloamtrade/sdk";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import type { History } from "./history.ts";
import { noteFromJson, noteToJson, type Note } from "./note.ts";
import type { PaymentPlan } from "./payment.ts";
import { TESTNET } from "./stellar.ts";
import { sha256Hex, type Vault } from "./vault.ts";

type Saved = {
  version: 1;
  network: string;
  vault: string;
  inputs: string[];
  payment: string;
  output: string;
  memoHash: string;
  change: ReturnType<typeof noteToJson> | null;
};

function scope(v: Vault) {
  if (v.chain.net.passphrase !== TESTNET.passphrase) throw new Error("Testnet vault required.");
  return { network: v.chain.net.passphrase, vault: v.id };
}

/** Use a distinct directory per payment. Seal to the sender's own backed-up
 * receive key. Never include the payee's secret or a signing key. Await before staging.
 */
export async function saveChange(dir: string, v: Vault, plan: PaymentPlan, memo: Uint8Array, sender: ReceiveKey) {
  const record: Saved = {
    version: 1, ...scope(v), inputs: plan.inputs.map(i => String(i.note.nullifier)),
    payment: String(plan.payment.commitment), output: String(plan.changeOutput.commitment),
    memoHash: sha256Hex(memo), change: plan.change ? noteToJson(plan.change) : null,
  };
  const encoded = JSON.stringify(record);
  const sealed = await sealToReceiveTag(encoded, sender.tag);
  // Catch a mismatched private key before the payment can be broadcast.
  if (await openSealedTicket(sealed, sender) !== encoded) throw new Error("Change backup verification failed.");
  await writeFile(join(dir, "change.local.sealed"), sealed, { flag: "wx", mode: 0o600, flush: true });
}

type Checked = {
  state: "matched";
  ledger: number;
  memoMatches: boolean;
  change: (Note & { index: number }) | null;
  status: "spent" | "unspent" | "exact";
};

/** Read-only. An input spent elsewhere is not a match. A changed/missing memo
 * is flagged separately because the sender can still have valid change.
 */
export async function recoverChange(
  dir: string, v: Vault, sender: ReceiveKey, source: string, snapshot?: History,
): Promise<Checked | { state: "unresolved" | "conflict" }> {
  const { network, vault } = scope(v);
  const sealed = await readFile(join(dir, "change.local.sealed"), "utf8");
  const r: Saved = JSON.parse(await openSealedTicket(sealed, sender));
  if (r.version !== 1 || r.network !== network || r.vault !== vault || ![1, 2].includes(r.inputs.length))
    throw new Error("Invalid or foreign change backup.");
  const h = snapshot ?? await v.history();
  if (h.vault !== vault || h.passphrase !== network || await v.root(source) !== h.tree.root())
    throw new Error("Refresh the vault history before recovering change.");
  const inputs = r.inputs.map(n => BigInt(n));
  const match = h.events.find(e =>
    e.kind === (inputs.length === 1 ? "transfer" : "combined") &&
    e.nullifiers.length === inputs.length && e.nullifiers.every((n, i) => n === inputs[i]) &&
    String(e.leaves[0]) === r.payment && String(e.leaves[1]) === r.output);
  if (!match) return { state: inputs.some(n => h.spent.has(n)) ? "conflict" : "unresolved" };
  if (!inputs.every(n => h.spent.has(n)) || String(h.tree.leaf(match.index)) !== r.payment ||
      String(h.tree.leaf(match.index + 1)) !== r.output)
    throw new Error("Inconsistent payment event.");
  const memoMatches = h.memos.some(m => m.index === match.index && String(m.commitment) === r.payment &&
    sha256Hex(m.memo) === r.memoHash);
  const common = { state: "matched" as const, ledger: match.ledger, memoMatches };
  if (r.change === null) return { ...common, change: null, status: "exact" };
  const note = noteFromJson(r.change);
  if (String(note.commitment) !== r.output) throw new Error("Invalid restored change commitment.");
  if (h.spent.has(note.nullifier) || await v.isSpent(source, note.nullifier))
    return { ...common, change: null, status: "spent" };
  return { ...common, change: { ...note, index: match.index + 1 }, status: "unspent" };
}
