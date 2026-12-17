// Public inputs and note values: elements of the BN254 scalar field, as 32-byte big-endian
// words on chain.
import { Address, hash } from "@stellar/stellar-sdk";
import { keccak256 } from "./keccak.ts";

/** r, the BN254 scalar field order. Every public input and note value is below it. */
export const FIELD_ORDER = 21888242871839275222246405745257275088548364400416034343698204186575808495617n;

/** Largest amount a note holds: the circuits range-check amounts below 2^128, Soroban amounts are i128. */
export const MAX_AMOUNT = (1n << 127n) - 1n;

export function isField(x: bigint): boolean {
  return x >= 0n && x < FIELD_ORDER;
}

/** A field element as a 32-byte big-endian word. */
export function toWord(x: bigint): Uint8Array {
  if (!isField(x)) throw new Error("Not a field element.");
  const out = new Uint8Array(32);
  let v = x;
  for (let i = 31; i >= 0; i--) {
    out[i] = Number(v & 0xffn);
    v >>= 8n;
  }
  return out;
}

export function fromWord(b: Uint8Array): bigint {
  if (b.length !== 32) throw new Error("A word is 32 bytes.");
  let x = 0n;
  for (const byte of b) x = (x << 8n) | BigInt(byte);
  return x;
}

export function toHex(b: Uint8Array): string {
  return Buffer.from(b).toString("hex");
}

/**
 * The public input a Stellar address stands for (a note's asset, a cash out's recipient):
 * SHA-256 of the address as an ScVal in XDR, with the top three bits cleared. The vault
 * computes the same value (`address_input`); a 32-byte address and its kind do not fit one
 * field element, so it is hashed.
 */
export function addressInput(address: string): bigint {
  const h = Uint8Array.from(hash(Address.fromString(address).toScVal().toXDR()));
  h[0] &= 0x1f;
  return fromWord(h);
}

/**
 * The public input a payment message stands for in a private send: Keccak-256 of its exact
 * bytes with the top three bits cleared. The vault computes the same value from the message it
 * posts (`memo_word` in contracts/gloam-vault/src/field.rs), so a proof only lands with the
 * message it was made for. Seal the message before proving.
 */
export function memoInput(memo: Uint8Array): bigint {
  const h = Uint8Array.from(keccak256(memo));
  h[0] &= 0x1f;
  return fromWord(h);
}

/** A uniformly random non-zero field element below 2^248 (31 random bytes), for note secrets. */
export function randomSecret(): bigint {
  for (;;) {
    const b = new Uint8Array(32);
    globalThis.crypto.getRandomValues(b.subarray(1));
    const x = fromWord(b);
    if (x !== 0n) return x;
  }
}
