// A cash out to another chain, as contracts/gloam-exit-factory sees it: its terms, the address
// they give, and Circle's message and hook bytes for both directions. Bytes only, nothing sent.
import { Address, hash, StrKey, xdr } from "@stellar/stellar-sdk";
import { bytes, i128, u32 } from "./vault.ts";

export type ExitTerms = { domain: number; recipient: Uint8Array; maxFee: bigint; hook: Uint8Array; salt: Uint8Array };

/** "cctp-forward", version 0, no data: Circle's forwarder makes the mint on the destination. */
export const FORWARD_HOOK = Uint8Array.from(Buffer.from("636374702d666f72776172640000000000000000000000000000000000000000", "hex"));

/** The arguments `address` and `send` take, in order. */
export function exitArgs(t: ExitTerms): xdr.ScVal[] {
  if (t.recipient.length !== 32 || t.salt.length !== 32) throw new Error("The recipient and the salt are 32 bytes.");
  return [u32(t.domain), bytes(t.recipient), i128(t.maxFee), bytes(t.hook), bytes(t.salt)];
}

/** The exit's address for these terms, without asking the network. */
export function exitAddress(factory: string, passphrase: string, t: ExitTerms): string {
  const salt = hash(xdr.ScVal.scvVec(exitArgs(t)).toXDR() as Buffer);
  const preimage = xdr.HashIdPreimage.envelopeTypeContractId(
    new xdr.HashIdPreimageContractId({
      networkId: hash(Buffer.from(passphrase)),
      contractIdPreimage: xdr.ContractIdPreimage.contractIdPreimageFromAddress(
        new xdr.ContractIdPreimageFromAddress({ address: Address.fromString(factory).toScAddress(), salt })
      ),
    })
  );
  return StrKey.encodeContract(hash(preimage.toXDR() as Buffer));
}

/** An EVM address as CCTP writes it: left-padded to 32 bytes. */
export function evmWord(address: string): Uint8Array {
  if (!/^0x[0-9a-fA-F]{40}$/.test(address)) throw new Error("Not an EVM address.");
  return Uint8Array.from(Buffer.concat([Buffer.alloc(12), Buffer.from(address.slice(2), "hex")]));
}

/** The hook Circle's CctpForwarder on Stellar reads: 24 zero bytes, version 0, length, strkey. */
export function toStellarHook(recipient: string): Uint8Array {
  if (!StrKey.isValidEd25519PublicKey(recipient) && !StrKey.isValidContract(recipient) && !StrKey.isValidMed25519PublicKey(recipient))
    throw new Error("Not a Stellar address.");
  const name = Buffer.from(recipient, "utf8");
  const head = Buffer.alloc(32);
  head.writeUInt32BE(name.length, 28);
  return Uint8Array.from(Buffer.concat([head, name]));
}

/** The fields of a CCTP V2 burn message (Circle's MessageV2 and BurnMessageV2 layouts). */
export function readBurnMessage(m: Uint8Array) {
  const b = Buffer.from(m);
  if (b.length < 376) throw new Error("Too short for a burn message.");
  const hex = (from: number) => b.subarray(from, from + 32).toString("hex");
  const n = (from: number) => BigInt(`0x${hex(from)}`);
  return {
    sourceDomain: b.readUInt32BE(4),
    destinationDomain: b.readUInt32BE(8),
    destinationCaller: hex(108),
    minFinality: b.readUInt32BE(140),
    burnToken: hex(152),
    mintRecipient: hex(184),
    amount: n(216),
    sender: hex(248),
    maxFee: n(280),
    feeExecuted: n(312),
    expiration: n(344),
    hook: Uint8Array.from(b.subarray(376)),
  };
}
