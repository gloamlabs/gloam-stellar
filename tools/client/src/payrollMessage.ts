// The one message a payroll posts: every person's line in it opens with that person's private
// address key and nobody else's. Portable (noble only): Gloam's apps carry a copy of this file.
//
//   [255, 3] [lines: 1 byte] [ephemeral P-256 key: 65] [masked change: 12]
//   then per line [ML-KEM-768 ciphertext: 1088] [sealed secret and amount: 40 + 16]
//
// Each line has its own ML-KEM encapsulation; the elliptic-curve half uses one ephemeral key for
// the whole message, so a reader does one Diffie-Hellman however many people were paid. The line
// key mixes both halves with the ephemeral key, the reader's key and the line's ciphertext, and
// is used once. The vault and the payment's commitment are authenticated with the line, so a line
// copied into another payroll does not open. As in a single payment, a payer knows the secret of
// a note it made, so a payment is final only once the payee has secured it.
import { gcm } from "@noble/ciphers/aes.js";
import { p256 } from "@noble/curves/nist.js";
import { ml_kem768 } from "@noble/post-quantum/ml-kem.js";
import { hkdf } from "@noble/hashes/hkdf.js";
import { sha256 } from "@noble/hashes/sha2.js";
import { concatBytes as join, utf8ToBytes as utf8 } from "@noble/hashes/utils.js";

/** Most payments one payroll proof makes (gloam-vault MAX_PEOPLE). */
export const MAX_LINES = 25;
/** The largest single payment in a payroll: the circuit keeps each below 2^64. */
export const MAX_LINE_AMOUNT = (1n << 64n) - 1n;
const HEAD = 80;
const KEM = 1088;
const LINE = KEM + 40 + 16;

export type LineKey = { /** Uncompressed P-256 point, 65 bytes. */ point: Uint8Array; /** ML-KEM-768 public key, 1184 bytes. */ kem: Uint8Array };
export type OwnKey = { point: Uint8Array; p256: Uint8Array; kem: Uint8Array };
/** `commitment` is the payment's note, as the vault takes it. */
export type Line = { to: LineKey; commitment: Uint8Array; secret: Uint8Array; amount: bigint };
export type OpenedLine = { line: number; secret: Uint8Array; amount: bigint };

export const messageSize = (lines: number) => HEAD + LINE * lines;

function lineKey(kem: Uint8Array, shared: Uint8Array, ephemeral: Uint8Array, point: Uint8Array, ciphertext: Uint8Array) {
  const out = hkdf(sha256, join(kem, shared.slice(1, 33)), undefined, join(utf8("gloam-payroll-v1"), ephemeral, point, sha256(ciphertext)), 44);
  return { key: out.slice(0, 32), iv: out.slice(32) };
}
const bound = (vault: string, commitment: Uint8Array) => join(utf8(vault + "/"), commitment);

/** Seal a payroll's lines, in the order of its payments. `change`: the 12 masked bytes only the payer can read. */
export function sealPayroll(vault: string, lines: readonly Line[], change: Uint8Array): Uint8Array {
  if (!lines.length || lines.length > MAX_LINES) throw new Error(`A payroll pays 1 to ${MAX_LINES} people.`);
  if (change.length !== 12) throw new Error("The masked change is 12 bytes.");
  const secretKey = p256.utils.randomSecretKey();
  const ephemeral = p256.getPublicKey(secretKey, false);
  const cells = lines.map(({ to, commitment, secret, amount }) => {
    if (secret.length !== 32 || commitment.length !== 32 || amount < 0n || amount > MAX_LINE_AMOUNT) throw new Error("Invalid payroll line.");
    const { cipherText, sharedSecret } = ml_kem768.encapsulate(to.kem);
    const { key, iv } = lineKey(sharedSecret, p256.getSharedSecret(secretKey, to.point, false), ephemeral, to.point, cipherText);
    const value = new Uint8Array(8);
    new DataView(value.buffer).setBigUint64(0, amount);
    return join(cipherText, gcm(key, iv, bound(vault, commitment)).encrypt(join(secret, value)));
  });
  return join(Uint8Array.of(255, 3, lines.length), ephemeral, change, ...cells);
}

/** The parts of a payroll message, or null when `memo` isn't one for `payments` payments. */
export function readPayroll(memo: Uint8Array, payments: number): { ephemeral: Uint8Array; change: Uint8Array; line(i: number): Uint8Array } | null {
  if (memo.length !== messageSize(payments) || memo[0] !== 255 || memo[1] !== 3 || memo[2] !== payments) return null;
  return {
    ephemeral: memo.slice(3, 68),
    change: memo.slice(68, HEAD),
    line: (i) => memo.slice(HEAD + LINE * i, HEAD + LINE * (i + 1)),
  };
}

/** The lines `own` can open. `commitments`: the payroll's payments, in order. Check each against its note. */
export function* openPayroll(vault: string, memo: Uint8Array, commitments: readonly Uint8Array[], own: OwnKey): Generator<OpenedLine | null> {
  const m = readPayroll(memo, commitments.length);
  if (!m) return;
  let shared: Uint8Array;
  try { shared = p256.getSharedSecret(own.p256, m.ephemeral, false); } catch { return; }
  for (const [line, commitment] of commitments.entries()) {
    const cell = m.line(line), ciphertext = cell.slice(0, KEM);
    let opened: OpenedLine | null = null;
    try {
      const { key, iv } = lineKey(ml_kem768.decapsulate(ciphertext, own.kem), shared, m.ephemeral, own.point, ciphertext);
      const plain = gcm(key, iv, bound(vault, commitment)).decrypt(cell.slice(KEM));
      opened = { line, secret: plain.slice(0, 32), amount: new DataView(plain.buffer, plain.byteOffset + 32, 8).getBigUint64(0) };
    } catch { /* someone else's line */ }
    yield opened;
  }
}
