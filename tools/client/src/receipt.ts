import { Address, rpc, scValToNative, TransactionBuilder, xdr } from "@stellar/stellar-sdk";
import { readFile, rename, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { TESTNET } from "./stellar.ts";

// Matches DAY in the experimental build of gloam-vault. Expiry is inclusive.
const RECEIPT_LEDGERS = 17_280;
export type Receipt = {
  network: "testnet";
  payer: string;
  vault: string;
  prepare: string;
  settle?: string;
};

function validate(r: Receipt) {
  if (r.network !== "testnet" || !/^G[A-Z2-7]{55}$/.test(r.payer) || !/^C[A-Z2-7]{55}$/.test(r.vault))
    throw new Error("Expected a testnet receipt with payer and vault.");
  const hash = (v: unknown) => typeof v === "string" && /^[a-f0-9]{64}$/.test(v);
  if (!hash(r.prepare) || (r.settle !== undefined && (!hash(r.settle) || r.settle === r.prepare)))
    throw new Error("Invalid receipt transaction hashes.");
}

// In each fresh experiment directory keep only public identifiers. Never include
// the signed envelope, memo, note secrets, wallet keys or witness.
export async function saveReceipt(dir: string, r: Receipt) {
  validate(r);
  const path = join(dir, "receipt.json");
  const { network, payer, vault, prepare, settle } = r;
  await writeFile(path + ".tmp", JSON.stringify({ network, payer, vault, prepare, settle }, null, 2) + "\n",
    { mode: 0o600, flush: true, flag: "wx" });
  await rename(path + ".tmp", path);
}

export async function loadReceipt(dir: string): Promise<Receipt> {
  const r: Receipt = JSON.parse(await readFile(join(dir, "receipt.json"), "utf8"));
  validate(r);
  return r;
}

type Rpc = Pick<rpc.Server, "getTransaction">;
type Evidence = { ledger: number; latest: number; args: xdr.ScVal[]; failed: boolean };

async function lookup(server: Rpc, r: Receipt, method: "prepare2" | "settle2", hash: string): Promise<Evidence | null> {
  const result = await server.getTransaction(hash);
  if (result.status === rpc.Api.GetTransactionStatus.NOT_FOUND) return null;
  if (result.status !== rpc.Api.GetTransactionStatus.SUCCESS && result.status !== rpc.Api.GetTransactionStatus.FAILED)
    throw new Error("Unexpected transaction status.");
  const tx = TransactionBuilder.fromXDR(result.envelopeXdr, TESTNET.passphrase);
  if (result.txHash !== hash || Buffer.from(tx.hash()).toString("hex") !== hash || result.feeBump ||
      !("source" in tx) || tx.source !== r.payer || tx.operations.length !== 1)
    throw new Error("Transaction does not match the saved hash and payer.");
  const op = tx.operations[0]!;
  if (op.type !== "invokeHostFunction" || op.func.type !== "hostFunctionTypeInvokeContract" ||
      (op.source && op.source !== r.payer)) throw new Error("Unexpected receipt operation.");
  const call = op.func.invokeContract;
  if (Address.fromScAddress(call.contractAddress).toString() !== r.vault ||
      String(call.functionName) !== method || call.args.length !== (method === "prepare2" ? 10 : 7) ||
      scValToNative(call.args[0]!) !== r.payer) throw new Error("Unexpected vault, method or caller.");
  if (!Number.isSafeInteger(result.ledger) || result.ledger < 1 ||
      !Number.isSafeInteger(result.latestLedger) || result.latestLedger < result.ledger)
    throw new Error("Inconsistent ledger evidence.");
  // Strip the proof hash, part count and proof tail. Keep all five public
  // inputs in order, plus the original encrypted memo and caller.
  const args = method === "prepare2" ? [call.args[0]!, ...call.args.slice(4)] : call.args;
  return { ledger: result.ledger, latest: result.latestLedger, args, failed: result.status === rpc.Api.GetTransactionStatus.FAILED };
}

/** Read-only. Never sign, resend, release notes or assume NOT_FOUND means failed.
 * An unexpired prepare alone cannot establish whether another spend won.
 */
export async function inspectReceipt(server: Rpc, r: Receipt) {
  validate(r);
  const prep = await lookup(server, r, "prepare2", r.prepare);
  if (!prep) return { state: "prepare-unknown" } as const;
  if (prep.failed) return { state: "prepare-failed" } as const;
  const expires = prep.ledger + RECEIPT_LEDGERS;
  if (!r.settle) {
    return { state: prep.latest > expires ? "receipt-expired" : "prepared-only", expires, latest: prep.latest } as const;
  }
  const settlement = await lookup(server, r, "settle2", r.settle);
  if (!settlement) return { state: "settlement-unknown", expires } as const;
  if (settlement.ledger < prep.ledger || !prep.args.every((v, i) =>
      Buffer.from(v.toXDR()).equals(settlement.args[i]!.toXDR())))
    throw new Error("Settlement does not match the prepared statement.");
  if (settlement.failed) return { state: "settlement-failed", expires, latest: settlement.latest } as const;
  if (settlement.ledger > expires) throw new Error("Settlement is outside this receipt's validity window.");
  return { state: "settled", ledger: settlement.ledger, hash: r.settle, expires } as const;
}
