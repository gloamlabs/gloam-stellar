import { scValToNative, type rpc } from "@stellar/stellar-sdk";
import { fromWord, isField } from "./field.ts";
import { NoteTree } from "./tree.ts";

export type TreeEvent = { index: number; leaves: bigint[]; nullifiers: bigint[]; root: bigint; ledger: number; kind: "shield" | "transfer" | "combined" | "payroll" };
type Memo = { commitment: bigint; index: number; memo: Uint8Array };
export type History = {
  vault: string;
  passphrase: string;
  tree: NoteTree;
  events: TreeEvent[];
  spent: ReadonlySet<bigint>;
  memos: Memo[];
};

function field(value: unknown): bigint {
  if (!(value instanceof Uint8Array)) throw new Error("Expected a vault field word.");
  const n = fromWord(value);
  if (!isField(n)) throw new Error("Vault field word out of range.");
  return n;
}

/** Replay a vault from deployment. A spend marker alone does not establish who was paid. */
export async function readHistory(
  server: Pick<rpc.Server, "getEvents">, vault: string, passphrase: string, fromLedger: number,
): Promise<History> {
  const tree = new NoteTree();
  const events: TreeEvent[] = [];
  const spent = new Set<bigint>();
  const memos: Memo[] = [];
  const outputs = new Map<string, number>();
  const mark = (n: bigint) => {
    if (spent.has(n)) throw new Error("Duplicate vault nullifier.");
    spent.add(n);
  };
  const filters = [{ type: "contract" as const, contractIds: [vault] }];
  const cursors = new Set<string>();
  let cursor: string | undefined;
  for (;;) {
    const page: rpc.Api.GetEventsResponse = await server.getEvents({
      filters, ...(cursor ? { cursor } : { startLedger: fromLedger }), limit: 200,
    });
    if (page.oldestLedger > fromLedger) throw new Error("RPC no longer covers deployment. Full vault history required.");
    for (const e of page.events) {
      if (e.inSuccessfulContractCall === false) continue;
      if (e.contractId?.contractId() !== vault || e.ledger < fromLedger || e.type !== "contract")
        throw new Error("Unexpected vault event scope.");
      const name = scValToNative(e.topic[0]!);
      if (!["shielded", "transferred", "combined", "paid_many", "unshielded", "payment_memo"].includes(name)) continue;
      const subject = field(scValToNative(e.topic[1]!));
      if (name === "unshielded") { mark(subject); continue; }
      const d = scValToNative(e.value);
      if (name === "payment_memo") {
        const key = e.txHash + ":" + subject;
        const index = outputs.get(key);
        const memo = d instanceof Uint8Array ? d : d.memo;
        if (index === undefined || !(memo instanceof Uint8Array)) throw new Error("Unmatched or invalid payment memo.");
        outputs.delete(key);
        memos.push({ index, commitment: subject, memo });
        continue;
      }
      const index = d.index;
      if (!Number.isSafeInteger(index) || index < 0) throw new Error("Invalid vault leaf index.");
      const root = field(d.root);
      const kind = name === "shielded" ? "shield" : name === "combined" ? "combined" : name === "paid_many" ? "payroll" : "transfer";
      // A payroll's messages are in the vault's journal (`history`), not in an event.
      const leaves = kind === "shield" ? [subject] : kind === "payroll" ? [...(d.payments as unknown[]).map(field), field(d.change)] : [field(d.payment), field(d.change)];
      const nullifiers = kind === "shield" ? [] : kind === "combined" ? [subject, field(d.nullifier1)] : [subject];
      nullifiers.forEach(mark);
      if (kind === "transfer" || kind === "combined") {
        outputs.set(e.txHash + ":" + leaves[0], index);
      }
      leaves.forEach((leaf, i) => tree.insertAt(index + i, leaf));
      if (tree.root() !== root) throw new Error("Vault event root mismatch at leaf " + index);
      events.push({ kind, index, leaves, nullifiers, root, ledger: e.ledger });
    }
    // A node looks through a limited run of ledgers per call, so a short page is not the end of the
    // history: only a cursor at the newest ledger is. (Its ledger is the first 32 bits.)
    const at = /^(\d+)-/.exec(page.cursor ?? "");
    if (page.events.length < 200 && !(at && BigInt(at[1]!) >> 32n < BigInt(page.latestLedger))) break;
    if (!page.cursor || cursors.has(page.cursor)) throw new Error("Vault event cursor did not advance.");
    cursor = page.cursor;
    cursors.add(cursor);
  }
  return { vault, passphrase, tree, events, spent, memos };
}
