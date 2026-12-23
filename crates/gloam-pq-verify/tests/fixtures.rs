//! Real proofs from packages/pq-prover (pq-cli fixtures) against the no_std verifier.
use gloam_pq_verify::{verify, Circuit, Hasher, Reject};
use sha3::{Digest, Keccak256};

struct K;
impl Hasher for K {
    fn keccak(&self, parts: &[&[u8]]) -> [u8; 32] {
        let mut h = Keccak256::new();
        for p in parts {
            h.update(p);
        }
        h.finalize().into()
    }
}

fn load(name: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<[u8; 32]>) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures");
    let blob = std::fs::read(format!("{dir}/{name}.pqc")).unwrap();
    let p1 = std::fs::read(format!("{dir}/{name}.proof")).unwrap();
    let p2 = std::fs::read(format!("{dir}/{name}.proof2")).unwrap();
    let pubs = std::fs::read(format!("{dir}/{name}.pub")).unwrap().chunks(32).map(|c| c.try_into().unwrap()).collect();
    (blob, p1, p2, pubs)
}

const ALL: [(Circuit, &str); 5] = [
    (Circuit::Shield, "shield"),
    (Circuit::Transfer, "transfer"),
    (Circuit::Unshield, "unshield"),
    (Circuit::TransferMemo, "transfer_memo"),
    (Circuit::Payroll, "payroll"),
];

/// The memo-bound transfer refuses a proof for another message, a proof without one and the
/// plain transfer's proof, and the plain transfer refuses the memo-bound proof.
#[test]
fn transfer_memo_binds_the_message_word() {
    let (blob, p1, _, pubs) = load("transfer_memo");
    let c = Circuit::TransferMemo;
    assert_eq!(pubs.len(), 5);
    assert_eq!(verify(&K, c, &blob, &p1, &pubs), Ok(()));
    let mut other = pubs.clone();
    other[4] = [0u8; 32];
    assert!(verify(&K, c, &blob, &p1, &other).is_err());
    other[4] = pubs[4];
    other[4][1] ^= 0x40;
    assert!(verify(&K, c, &blob, &p1, &other).is_err());
    assert_eq!(verify(&K, c, &blob, &p1, &pubs[..4]), Err(Reject::PublicInputCount));
    let (tblob, tp1, _, tpubs) = load("transfer");
    let mut with_memo = tpubs.clone();
    with_memo.push(pubs[4]);
    assert!(verify(&K, c, &blob, &tp1, &with_memo).is_err());
    assert!(verify(&K, Circuit::Transfer, &tblob, &p1, &pubs[..4]).is_err());
    assert_ne!(Circuit::TransferMemo.digest(), Circuit::Transfer.digest());
    assert_eq!(Circuit::from_id(5), Some(Circuit::TransferMemo));
    assert_eq!(Circuit::from_id(4), None);
}

#[test]
fn blobs_match_pinned_digests() {
    for (c, name) in ALL {
        let (blob, ..) = load(name);
        assert_eq!(K.keccak(&[&blob]), c.digest(), "{name}");
        assert_eq!(blob.len(), c.blob_len(), "{name}");
    }
}

#[test]
fn real_proofs_verify() {
    for (c, name) in ALL {
        let (blob, p1, p2, pubs) = load(name);
        assert_eq!(verify(&K, c, &blob, &p1, &pubs), Ok(()), "{name} proof");
        assert_eq!(verify(&K, c, &blob, &p2, &pubs), Ok(()), "{name} proof2");
    }
}

#[test]
fn flipped_bytes_are_rejected() {
    for (c, name) in ALL {
        let (blob, p1, _, pubs) = load(name);
        let p = c.params();
        let fixed = 32 * p.fixed_words();
        // one byte in each section: root, outer rounds, inner rounds, cp, Q, nonce, a column, a sibling
        let spots = [32 + 5, 32 * 3 + 7, 32 * (8 + 4 * p.mu) + 9, 32 * (12 + 4 * p.mu + 3 * (p.nu + 1)) + 31, fixed - 32 * 40 + 1, fixed - 1, fixed + 32 * 3 + 2, p1.len() - 5];
        for at in spots {
            let mut bad = p1.clone();
            bad[at] ^= 0x01;
            assert!(verify(&K, c, &blob, &bad, &pubs).is_err(), "{name} flipped byte {at} accepted");
        }
        // every 997th byte, two bit patterns
        for at in (0..p1.len()).step_by(997) {
            for x in [0x80u8, 0x04] {
                let mut bad = p1.clone();
                bad[at] ^= x;
                assert!(verify(&K, c, &blob, &bad, &pubs).is_err(), "{name} byte {at} ^ {x:#x} accepted");
            }
        }
    }
}

#[test]
fn wrong_public_inputs_are_rejected() {
    for (c, name) in ALL {
        let (blob, p1, _, pubs) = load(name);
        for i in 0..pubs.len() {
            let mut bad = pubs.clone();
            bad[i][31] ^= 1;
            assert!(verify(&K, c, &blob, &p1, &bad).is_err(), "{name} public input {i}");
        }
        assert_eq!(verify(&K, c, &blob, &p1, &pubs[..pubs.len() - 1]), Err(Reject::PublicInputCount));
        // a proof for another circuit
        let other = if c == Circuit::Shield { Circuit::Transfer } else { Circuit::Shield };
        assert!(verify(&K, other, &blob, &p1, &pubs).is_err());
    }
}

#[test]
fn non_canonical_field_elements_are_rejected() {
    // x + p for a proof word x < 2^256 - p keeps uint256(x) mod p but is not canonical
    let p_be = gloam_pq_verify::field::P_BE;
    let add_p = |w: &mut [u8]| -> bool {
        let mut carry = 0u16;
        let mut out = [0u8; 32];
        for i in (0..32).rev() {
            let s = w[i] as u16 + p_be[i] as u16 + carry;
            out[i] = s as u8;
            carry = s >> 8;
        }
        if carry != 0 {
            return false;
        }
        w.copy_from_slice(&out);
        true
    };
    for (c, name) in ALL {
        let (blob, p1, _, pubs) = load(name);
        let p = c.params();
        // G1 (word 2), a cp coefficient, a Q coefficient, an opened column value
        let fixed = p.fixed_words();
        for word in [2usize, fixed - 1 - p.lq() - 5, fixed - 10, fixed + 3] {
            let mut bad = p1.clone();
            if add_p(&mut bad[32 * word..32 * word + 32]) {
                assert_eq!(verify(&K, c, &blob, &bad, &pubs), Err(Reject::NotCanonical), "{name} word {word}");
            }
        }
        // a public input + p
        let mut bp = pubs.clone();
        if add_p(&mut bp[0]) {
            assert_eq!(verify(&K, c, &blob, &p1, &bp), Err(Reject::PublicInputNotCanonical));
        }
    }
}

#[test]
fn wrong_lengths_and_blob_are_rejected() {
    for (c, name) in ALL {
        let (blob, p1, _, pubs) = load(name);
        assert!(verify(&K, c, &blob, &p1[..p1.len() - 32], &pubs).is_err());
        let mut longer = p1.clone();
        longer.extend_from_slice(&[0u8; 32]);
        assert!(verify(&K, c, &blob, &longer, &pubs).is_err());
        assert!(verify(&K, c, &blob, &p1[..p1.len() - 1], &pubs).is_err());
        assert!(verify(&K, c, &blob, &[], &pubs).is_err());
        // a changed matrix coefficient in the blob (the contract pins the digest; the math refuses too)
        let mut b2 = blob.clone();
        let v0 = 32 * 17 + 31;
        b2[v0] ^= 1;
        assert!(verify(&K, c, &b2, &p1, &pubs).is_err(), "{name} with a changed blob value");
    }
}
