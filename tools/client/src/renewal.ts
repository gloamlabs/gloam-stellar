import { Address, xdr } from "@stellar/stellar-sdk";
import { toWord } from "./field.ts";
import { NoteTree } from "./tree.ts";

export const THRESHOLD = 500_000;
export const TARGET = 1_000_000;

export function mode(args: string[]) {
  if (!args.length) return "inspect";
  if (args.length === 1 && args[0] === "--auto-testnet") return "auto";
  if (args.length === 1 && args[0] === "--renew-testnet") return "force";
  throw Error("Use --auto-testnet or --renew-testnet, without other arguments");
}

export function plan(remaining: number | null, run: ReturnType<typeof mode>) {
  if (remaining === null || !Number.isSafeInteger(remaining) || remaining <= 0) return "check restoration";
  return remaining < (run === "force" ? TARGET : THRESHOLD) ? "extend" : "ok";
}

// These persistent keys are not in the history read footprint. Derive them
// from the settled rows. Neither temporary proof parts nor receipts belong here.
export function vaultEntries(vault: string, assets: string[], rows: unknown[], legacy = false) {
  const keys: xdr.LedgerKey[] = [];
  function add(kind: string, value: xdr.ScVal) {
    keys.push(xdr.LedgerKey.contractData(new xdr.LedgerKeyContractData({
      contract: Address.fromString(vault).toScAddress(),
      durability: xdr.ContractDataDurability.persistent,
      key: xdr.ScVal.scvVec([xdr.ScVal.scvSymbol(kind), value]),
    })));
  }
  function word(kind: string, value: unknown) {
    if (!(value instanceof Uint8Array) || value.length !== 32) throw Error("Malformed " + kind);
    add(kind, xdr.ScVal.scvBytes(Buffer.from(value)));
  }
  for (const asset of assets) add("Asset", Address.fromString(asset).toScVal());
  if (legacy) word("Root", toWord(new NoteTree().root()));
  for (const row of rows) {
    if (!Array.isArray(row)) throw Error("Malformed record");
    if (row[0] === "Withdrawal") {
      word("Spent", row[2]);
      continue;
    }
    if (row[0] === "Payroll") {
      const [, , , , payments, change, nullifier] = row;
      if (!Array.isArray(payments) || !payments.length || payments.length > 25) throw Error("Invalid payroll");
      for (const p of [...payments, change]) word("Seen", p);
      word("Spent", nullifier);
      continue;
    }
    if (row[0] !== "Payment" && row[0] !== "Deposit") throw Error("Unknown record");
    if (legacy) word("Root", row[3]);
    word("Seen", row[4]);
    if (row[0] === "Payment") {
      word("Seen", row[5]);
      if (!Array.isArray(row[6]) || ![1, 2].includes(row[6].length)) throw Error("Invalid payment");
      for (const n of row[6]) word("Spent", n);
    }
  }
  return keys;
}
