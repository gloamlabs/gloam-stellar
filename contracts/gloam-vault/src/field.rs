//! Public inputs as the circuits see them: 32-byte big-endian words below the BN254 scalar
//! field order r.

use soroban_sdk::{xdr::ToXdr, Address, Bytes, Env};

/// r, the BN254 scalar field order, big-endian.
pub const R_BE: [u8; 32] = [
    0x30, 0x64, 0x4e, 0x72, 0xe1, 0x31, 0xa0, 0x29, 0xb8, 0x50, 0x45, 0xb6, 0x81, 0x81, 0x58, 0x5d, 0x28, 0x33, 0xe8, 0x48, 0x79, 0xb9,
    0x70, 0x91, 0x43, 0xe1, 0xf5, 0x93, 0xf0, 0x00, 0x00, 0x01,
];

/// True iff `w < r`. The vault keys spent notes, seen commitments and roots by the raw word,
/// so a word at or above r (which a field hash would reduce to a smaller one) is refused.
pub fn is_canonical(w: &[u8; 32]) -> bool {
    for i in 0..32 {
        if w[i] != R_BE[i] {
            return w[i] < R_BE[i];
        }
    }
    false
}

/// A positive amount as a public input. i128 is below 2^127, so the word is canonical and
/// within the circuits' 2^128 range check.
pub fn amount_word(amount: i128) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[16..].copy_from_slice(&(amount as u128).to_be_bytes());
    w
}

/// An address as a public input (the asset of a note, the recipient of a cash out).
///
/// On the EVM a 20-byte address is the field element itself. A Stellar address is 32 bytes
/// (an ed25519 key or a contract hash) plus its kind, more than a field element holds, so the
/// vault uses SHA-256 of the address's XDR (`ScVal::Address`) with the top three bits cleared:
/// a 253-bit value, below r. Finding a second address with the same value takes about 2^253
/// work, so a proof made for one recipient or asset cannot be used for another.
pub fn address_word(env: &Env, a: &Address) -> [u8; 32] {
    let mut w = env.crypto().sha256(&a.clone().to_xdr(env)).to_array();
    w[0] &= 0x1f;
    w
}

/// A payment message as a public input of a private send: Keccak-256 of its exact bytes with
/// the top three bits cleared, the same reduction as `address_word`. The vault computes it from
/// the message it is about to post, so a proof copied from the network only lands with the
/// message its prover chose (`transfer_memo.circom`).
pub fn memo_word(env: &Env, memo: &Bytes) -> [u8; 32] {
    memo_word_of_hash(env.crypto().keccak256(memo).to_array())
}

/// `memo_word` from the message's Keccak-256, for a caller that already hashed it.
pub fn memo_word_of_hash(mut keccak: [u8; 32]) -> [u8; 32] {
    keccak[0] &= 0x1f;
    keccak
}


#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn canonical_bounds() {
        assert!(is_canonical(&[0u8; 32]));
        let mut r_minus_1 = R_BE;
        r_minus_1[31] = 0;
        assert!(is_canonical(&r_minus_1));
        assert!(!is_canonical(&R_BE));
        assert!(!is_canonical(&[0xff; 32]));
        let mut top = [0u8; 32];
        top[0] = 0x1f;
        top[1..].fill(0xff);
        assert!(is_canonical(&top));
    }

    #[test]
    fn memo_words() {
        let env = Env::default();
        let hex = |w: [u8; 32]| w.iter().map(|b| std::format!("{b:02x}")).collect::<std::string::String>();
        // the same vectors as the client's tests (tools/client/src/offchain.test.ts)
        for (memo, want) in [
            (&b""[..], "05d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"),
            (&b"gloam"[..], "0a6de382c21b95033b78be21e24db09e15a087c7e134a66f2aab32bfe94d3d50"),
            (&[7u8; 8192][..], "1363f243eafce8c455e15f67debe667f6b05bcb50d32b95b0982fa5d499937ec"),
        ] {
            let w = memo_word(&env, &Bytes::from_slice(&env, memo));
            assert!(is_canonical(&w));
            assert_eq!(hex(w), want);
        }
    }

    #[test]
    fn amounts() {
        let w = amount_word(i128::MAX);
        assert!(is_canonical(&w));
        assert_eq!(w[16], 0x7f);
        assert_eq!(amount_word(1)[31], 1);
    }
}
