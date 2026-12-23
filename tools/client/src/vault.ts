// The vault contract (contracts/gloam-vault) from TypeScript: its calls, its reads, and the note
// tree rebuilt from its events. This is the piece the Gloam app and SDK would use as their
// Stellar network entry.
import { Address, Keypair, nativeToScVal, scValToNative, xdr } from "@stellar/stellar-sdk";
import { createHash } from "node:crypto";
import { keccak256 } from "./keccak.ts";
import type { Chain, Sent } from "./stellar.ts";
import { fromWord, memoInput, toWord } from "./field.ts";
import type { NoteTree } from "./tree.ts";
import { readHistory, type TreeEvent } from "./history.ts";
import type { Proof } from "./prover.ts";

/** Largest staged part (one ledger entry holds at most 64 KiB). */
export const MAX_PART = 64_000;
/** Bytes of a proof sent with the spending call itself; the rest is staged first. */
export const DEFAULT_TAIL = 120_000;

// ───────────────────────────────────────────────────────────── ScVal helpers

const sym = (s: string) => xdr.ScVal.scvSymbol(s);
export const addr = (a: string) => Address.fromString(a).toScVal();
export const u32 = (n: number) => xdr.ScVal.scvU32(n);
export const i128 = (n: bigint) => nativeToScVal(n, { type: "i128" });
export const bytes = (b: Uint8Array) => xdr.ScVal.scvBytes(Buffer.from(b));
export const word = (x: bigint) => bytes(toWord(x));
export const vec = (xs: xdr.ScVal[]) => xdr.ScVal.scvVec(xs);
/** A #[contracttype] struct: a map keyed by field name, in sorted order. */
function struct(fields: Record<string, xdr.ScVal>): xdr.ScVal {
  return xdr.ScVal.scvMap(
    Object.keys(fields)
      .sort()
      .map((k) => new xdr.ScMapEntry({ key: sym(k), val: fields[k]! }))
  );
}

function native(v: xdr.ScVal): unknown {
  return scValToNative(v);
}

export type Verifiers = { shield: string; transfer: string; unshield: string };
export type Limit = { asset: string; perDeposit: bigint; total: bigint };
export type AssetState = { perDeposit: bigint; total: bigint; deposited: bigint; feesOwed: bigint };

export function constructorArgs(owner: string, verifiers: Verifiers, feeBps: number, feeRecipient: string, limits: Limit[]): xdr.ScVal[] {
  return [
    addr(owner),
    struct({ shield: addr(verifiers.shield), transfer: addr(verifiers.transfer), unshield: addr(verifiers.unshield) }),
    u32(feeBps),
    addr(feeRecipient),
    vec(limits.map((l) => struct({ asset: addr(l.asset), per_deposit: i128(l.perDeposit), total: i128(l.total) }))),
  ];
}

export type Change = { kind: "DepositLimit"; asset: string; perDeposit: bigint; total: bigint } | { kind: "WithdrawFee"; bps: number; recipient: string };

function changeVal(c: Change): xdr.ScVal {
  return c.kind === "DepositLimit"
    ? vec([sym("DepositLimit"), addr(c.asset), i128(c.perDeposit), i128(c.total)])
    : vec([sym("WithdrawFee"), u32(c.bps), addr(c.recipient)]);
}

// ───────────────────────────────────────────────────────────── the client

export type { TreeEvent } from "./history.ts";

export class Vault {
  readonly chain: Chain;
  readonly id: string;
  /** Ledger the vault was created in (where reading its events starts). */
  readonly fromLedger: number;

  constructor(chain: Chain, id: string, fromLedger: number) {
    this.chain = chain;
    this.id = id;
    this.fromLedger = fromLedger;
  }

  // writes

  /** Deposit `proof`'s note: `from` sends the amount, and signs the transaction. */
  shield(step: string, from: Keypair, asset: string, amount: bigint, proof: Proof): Promise<Sent> {
    const [commitment] = proof.publicInputs;
    return this.chain.invoke(step, from, this.id, "shield", [addr(from.publicKey()), addr(asset), i128(amount), word(commitment!), bytes(proof.proof)], { resendIfStale: true });
  }

  /**
   * Stage all but the last `tail` bytes of a proof for `sender`, in parts of at most 64,000
   * bytes. Returns what the spending call needs.
   */
  async stage(step: string, sender: Keypair, proof: Uint8Array, tail = DEFAULT_TAIL): Promise<{ hash: Uint8Array; parts: number; tail: Uint8Array; sent: Sent[] }> {
    const hash = keccak256(proof);
    const headLen = Math.max(0, proof.length - tail);
    const sent: Sent[] = [];
    let parts = 0;
    for (let at = 0; at < headLen; at += MAX_PART) {
      const part = proof.subarray(at, Math.min(at + MAX_PART, headLen));
      sent.push(await this.chain.invoke(`${step}-${parts}`, sender, this.id, "stage", [addr(sender.publicKey()), bytes(hash), u32(parts), bytes(part)]));
      parts++;
    }
    return { hash, parts, tail: proof.subarray(headLen), sent };
  }

  /**
   * Private send: stage the proof, then spend. `memo` is the encrypted message for the payee,
   * exactly the bytes the proof was made for (its fifth public input); the vault refuses any
   * other. If another deposit or payment lands between simulating and including the spending
   * call, only that call is simulated again and resent.
   */
  async transfer(step: string, sender: Keypair, proof: Proof, memo: Uint8Array, tail = DEFAULT_TAIL): Promise<Sent> {
    const [root, nullifier, payment, change, memoWord] = proof.publicInputs as [bigint, bigint, bigint, bigint, bigint];
    if (proof.publicInputs.length !== 5 || memoWord !== memoInput(memo)) throw new Error("The proof was made for another payment message.");
    const s = await this.stage(`stage-${step}`, sender, proof.proof, tail);
    return this.chain.invoke(step, sender, this.id, "transfer", [
      addr(sender.publicKey()),
      bytes(s.hash),
      u32(s.parts),
      bytes(s.tail),
      word(root),
      word(nullifier),
      word(payment),
      word(change),
      bytes(memo),
    ], { resendIfStale: true });
  }

  /** Cash out: stage the proof, then spend the note to `to` (less the fee). */
  async unshield(step: string, sender: Keypair, proof: Proof, asset: string, to: string, tail = DEFAULT_TAIL): Promise<Sent> {
    const [root, nullifier, , amount] = proof.publicInputs as [bigint, bigint, bigint, bigint, bigint];
    const s = await this.stage(`stage-${step}`, sender, proof.proof, tail);
    return this.chain.invoke(step, sender, this.id, "unshield", [
      addr(sender.publicKey()),
      bytes(s.hash),
      u32(s.parts),
      bytes(s.tail),
      word(root),
      word(nullifier),
      addr(asset),
      addr(to),
      i128(amount),
    ], { resendIfStale: true });
  }

  collectFees(step: string, signer: Keypair, asset: string): Promise<Sent> {
    return this.chain.invoke(step, signer, this.id, "collect_fees", [addr(asset)]);
  }

  queueChange(step: string, owner: Keypair, change: Change): Promise<Sent> {
    return this.chain.invoke(step, owner, this.id, "queue_change", [changeVal(change)]);
  }

  /** Why running `change` now would fail (null if it would run). Nothing is sent. */
  executeChangeError(owner: string, change: Change): Promise<string | null> {
    return this.chain.simulateError(owner, this.id, "execute_change", [changeVal(change)]);
  }

  // reads (simulated, free)

  private async call(source: string, method: string, args: xdr.ScVal[] = []): Promise<xdr.ScVal> {
    return this.chain.read(source, this.id, method, args);
  }

  async root(source: string): Promise<bigint> {
    return fromWord(Uint8Array.from(native(await this.call(source, "root")) as Buffer));
  }

  /** Whether a proof made against `root` is still accepted: the vault keeps its last 256 roots. */
  async isKnownRoot(source: string, root: bigint): Promise<boolean> {
    return native(await this.call(source, "is_known_root", [word(root)])) as boolean;
  }

  async isSpent(source: string, nullifier: bigint): Promise<boolean> {
    return native(await this.call(source, "is_spent", [word(nullifier)])) as boolean;
  }

  async asset(source: string, asset: string): Promise<AssetState> {
    const v = native(await this.call(source, "asset", [addr(asset)])) as Record<string, bigint>;
    return { perDeposit: v.per_deposit!, total: v.total!, deposited: v.deposited!, feesOwed: v.fees_owed! };
  }

  async addressInput(source: string, a: string): Promise<bigint> {
    return fromWord(Uint8Array.from(native(await this.call(source, "address_input", [addr(a)])) as Buffer));
  }

  history() {
    return readHistory(this.chain.server, this.id, this.chain.net.passphrase, this.fromLedger);
  }

  async treeEvents(): Promise<TreeEvent[]> {
    return (await this.history()).events;
  }

  async tree(): Promise<NoteTree> {
    return (await this.history()).tree;
  }
}

/** SHA-256 of a file's bytes, hex. */
export function sha256Hex(b: Uint8Array): string {
  return createHash("sha256").update(b).digest("hex");
}
