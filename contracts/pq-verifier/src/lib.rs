//! Gloam post-quantum proof verifier on Soroban (prototype).
//!
//! One contract instance per circuit (shield, transfer or unshield), like the EVM vaults'
//! PQShieldVerifier, PQTransferVerifier and PQUnshieldVerifier. The circuit blob is kept in
//! persistent entries of `BLOB_PART` bytes (a ledger entry holds at most 64 KiB). Anyone can
//! write a part with `load`, which refuses it unless its Keccak is the one compiled in for
//! that part (`PART_DIGESTS`, slices of the blob whose Keccak is the circuit's pinned digest;
//! a test checks both). A part can only ever hold its one right value, so there is no owner,
//! no setter and nothing to seal, and `verify` refuses until every part is in. The blob is not
//! a constructor argument because a deploy's authorization entry repeats the constructor
//! arguments, which would put it in the transaction twice (over the size limit for transfer
//! and unshield).
//!
//! A shield proof (about 60 KB) fits one transaction and goes to `verify`. A transfer or
//! unshield proof (about 150 KB) does not fit the 129 KiB transaction limit, so the sender
//! writes its first part with `stage` in one transaction and sends the rest to
//! `verify_staged` in the next. Staged parts are keyed by (sender, Keccak of the whole proof,
//! index): only the sender can write or use them, and `verify_staged` refuses unless the
//! joined proof hashes to the key, so a part cannot be swapped and nobody can finish someone
//! else's staged proof. The sender authorizes small arguments only (`require_auth_for_args`):
//! the Keccak of a staged part, and the proof hash and public inputs for `verify_staged`,
//! because an authorization entry carries its arguments and the proof bytes would otherwise be
//! in the transaction twice.
#![no_std]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec as AVec;
use gloam_pq_verify::{Circuit, Hasher};
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, panic_with_error, Address, Bytes, BytesN, Env, IntoVal, Vec};

/// Bytes per stored blob part (under the 64 KiB ledger entry limit with room for the key).
pub const BLOB_PART: u32 = 60_000;
/// Largest proof accepted (the biggest real proofs are about 153 KB).
pub const MAX_PROOF: u32 = 300000;
/// Largest staged part (one ledger entry).
pub const MAX_PART: u32 = 64_000;
/// How long staged parts live (temporary storage, in ledgers; about one day at 5 s).
pub const STAGE_TTL: u32 = 17_280;
/// TTL targets for the blob and the instance (persistent; about 180 days).
#[cfg(not(feature = "testnet"))]
const KEEP_TTL: u32 = 3_000_000;
#[cfg(not(feature = "testnet"))]
const KEEP_THRESHOLD: u32 = 2_073_600;
#[cfg(feature = "testnet")]
const KEEP_TTL: u32 = 1_000_000;
#[cfg(feature = "testnet")]
const KEEP_THRESHOLD: u32 = 500_000;

#[contracttype]
#[derive(Clone)]
pub enum Key {
    Circuit,
    Blob(u32),
    Stage(Address, BytesN<32>, u32),
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    UnknownCircuit = 1,
    WrongBlob = 2,
    PartTooLarge = 3,
    TooManyParts = 4,
}

/// Keccak of each `BLOB_PART`-byte slice of each circuit's blob, in order (`python3
/// tools/keccak.py fixtures/<circuit>.pqc 60000`). The test `part_digests_match_the_blobs`
/// checks them against the blobs, whose Keccak is the pinned circuit digest.
const SHIELD_PARTS: [&[u8; 64]; 1] = [b"92504eb73b56dade906b2bc961ecffb2bc615d2a959f386001a8aadee770e217"];
const TRANSFER_PARTS: [&[u8; 64]; 2] = [
    b"fb7853a21ffd9301024f0c5d3cb7b6d38e842039eab5244103d8b0a908da804b",
    b"32353c041fabd75c4d4948ca1a1599c5eab10088c9a8de64aedffe748b8d4eea",
];
const UNSHIELD_PARTS: [&[u8; 64]; 2] = [
    b"2af8ac1822d0d8e15028abd9c0de272c8c0f2a04865abe7c3a5a499a6c757474",
    b"2da177d2071bb4a634305d5c74d0d24de23721d492089ee1eeb196e90c922da8",
];
/// circuits/result.json, blob_part_keccak256.
const TRANSFER_MEMO_PARTS: [&[u8; 64]; 2] = [
    b"c3b8fac64bd49ccb0a1cd58c7a3828ff4a9e6576ccccec1c008f873162a5080b",
    b"d0e24631dc298c6fd115b116331893e6e8e1ced39605d83617bf1567c5ee756b",
];

const TRANSFER2_PARTS: [&[u8; 64]; 2] = [b"e16a49cd45e412c80959e64801db001c4fb45ea8024c334fc2ecbdf74455ce58", b"5c52fa1178cb7a3467a164744b81dfbca03e6545af94d9f09e19a219263ea93c"];

/// experiments/payroll/result.json, blob_part_keccak256.
const PAYROLL_PARTS: [&[u8; 64]; 3] = [
    b"446d48824d0c442f3bd3ca6ccb2e5bcfa5ffcd1adf547c4e3dbc07ea4ab6b4b9",
    b"e36377b1c1568cf4febfcfc797eddfa70e12128a5c870d7a98610c3570fb7d6b",
    b"00ba007b182920b82e3a23cc02f6f105a99b4ca5ba669eb45c58e7a6ffa055e0",
];

pub fn part_digests(c: Circuit) -> &'static [&'static [u8; 64]] {
    match c {
        Circuit::Shield => &SHIELD_PARTS,
        Circuit::Transfer => &TRANSFER_PARTS,
        Circuit::Unshield => &UNSHIELD_PARTS,
        Circuit::Transfer2 => &TRANSFER2_PARTS,
        Circuit::TransferMemo => &TRANSFER_MEMO_PARTS,
        Circuit::Payroll => &PAYROLL_PARTS,
    }
}

fn unhex(h: &[u8; 64]) -> [u8; 32] {
    let v = |c: u8| if c <= b'9' { c - b'0' } else { c - b'a' + 10 };
    let mut o = [0u8; 32];
    for i in 0..32 {
        o[i] = (v(h[2 * i]) << 4) | v(h[2 * i + 1]);
    }
    o
}

struct HostKeccak<'a>(&'a Env);

impl Hasher for HostKeccak<'_> {
    fn keccak(&self, parts: &[&[u8]]) -> [u8; 32] {
        let total: usize = parts.iter().map(|p| p.len()).sum();
        let mut stack = [0u8; 1280];
        let mut heap;
        let buf: &mut [u8] = if total <= stack.len() {
            &mut stack[..total]
        } else {
            heap = vec![0u8; total];
            &mut heap[..]
        };
        let mut o = 0;
        for p in parts {
            buf[o..o + p.len()].copy_from_slice(p);
            o += p.len();
        }
        let b = Bytes::from_slice(self.0, buf);
        self.0.crypto().keccak256(&b).to_array()
    }
}

fn circuit(env: &Env) -> Circuit {
    let id: u32 = env.storage().instance().get(&Key::Circuit).unwrap();
    Circuit::from_id(id).unwrap()
}

fn parts_of(c: Circuit) -> u32 {
    (c.blob_len() as u32 + BLOB_PART - 1) / BLOB_PART
}

/// The verdict for a proof already in host memory.
fn check(env: &Env, proof: &Bytes, public_inputs: &Vec<BytesN<32>>) -> bool {
    let c = circuit(env);
    if proof.len() > MAX_PROOF || public_inputs.len() as usize != c.params().n_pub {
        return false;
    }
    // the blob, from its persistent parts, into linear memory
    let mut blob = vec![0u8; c.blob_len()];
    let mut off = 0usize;
    for i in 0..parts_of(c) {
        let part: Bytes = match env.storage().persistent().get(&Key::Blob(i)) {
            Some(p) => p,
            None => return false,
        };
        let n = part.len() as usize;
        part.copy_into_slice(&mut blob[off..off + n]);
        off += n;
    }
    let mut pb = vec![0u8; proof.len() as usize];
    proof.copy_into_slice(&mut pb);
    let pubs: AVec<[u8; 32]> = public_inputs.iter().map(|w| w.to_array()).collect();
    gloam_pq_verify::verify(&HostKeccak(env), c, &blob, &pb, &pubs).is_ok()
}

#[contract]
pub struct PqVerifier;

#[contractimpl]
impl PqVerifier {
    /// `circuit`: 1 shield, 2 transfer, 3 unshield. The blob comes next, part by part, with
    /// `load`.
    pub fn __constructor(env: Env, circuit: u32) {
        if Circuit::from_id(circuit).is_none() {
            panic_with_error!(&env, Error::UnknownCircuit);
        }
        env.storage().instance().set(&Key::Circuit, &circuit);
        env.storage().instance().extend_ttl(KEEP_THRESHOLD, KEEP_TTL);
    }

    /// Write part `index` of the circuit blob. Anyone can call it; the part must be the exact
    /// slice whose Keccak is compiled in, so a part only ever holds its one right value.
    pub fn load(env: Env, index: u32, part: Bytes) {
        let c = circuit(&env);
        if index >= parts_of(c) {
            panic_with_error!(&env, Error::TooManyParts);
        }
        let len = (c.blob_len() as u32 - index * BLOB_PART).min(BLOB_PART);
        if part.len() != len || env.crypto().keccak256(&part).to_array() != unhex(part_digests(c)[index as usize]) {
            panic_with_error!(&env, Error::WrongBlob);
        }
        let key = Key::Blob(index);
        env.storage().persistent().set(&key, &part);
        env.storage().persistent().extend_ttl(&key, KEEP_THRESHOLD, KEEP_TTL);
    }

    /// True once every part of the blob is in (`verify` refuses before).
    pub fn ready(env: Env) -> bool {
        let c = circuit(&env);
        (0..parts_of(c)).all(|i| env.storage().persistent().has(&Key::Blob(i)))
    }

    /// Which circuit this instance checks (1 shield, 2 transfer, 3 unshield).
    pub fn circuit(env: Env) -> u32 {
        circuit(&env).id() as u32
    }

    /// True iff `proof` is a valid gloam-pq v1 proof of this circuit for `public_inputs`
    /// (each a 32-byte big-endian word below the BN254 scalar field order).
    pub fn verify(env: Env, proof: Bytes, public_inputs: Vec<BytesN<32>>) -> bool {
        check(&env, &proof, &public_inputs)
    }

    /// Write part `index` of the proof whose Keccak is `proof_hash`, for `sender` only.
    /// `sender` authorizes (proof_hash, index, Keccak of part).
    pub fn stage(env: Env, sender: Address, proof_hash: BytesN<32>, index: u32, part: Bytes) {
        if part.len() > MAX_PART {
            panic_with_error!(&env, Error::PartTooLarge);
        }
        let part_hash = env.crypto().keccak256(&part).to_bytes();
        sender.require_auth_for_args((proof_hash.clone(), index, part_hash).into_val(&env));
        if index >= 4 {
            panic_with_error!(&env, Error::TooManyParts);
        }
        let key = Key::Stage(sender, proof_hash, index);
        let tmp = env.storage().temporary();
        tmp.set(&key, &part);
        tmp.extend_ttl(&key, STAGE_TTL, STAGE_TTL);
    }

    /// Join `sender`'s staged parts `0..parts` for `proof_hash` with `tail`, and verify the
    /// result if (and only if) it hashes to `proof_hash`. The staged parts are removed either
    /// way once they were all present. `sender` authorizes (proof_hash, parts, public_inputs);
    /// the tail is bound by `proof_hash`.
    pub fn verify_staged(env: Env, sender: Address, proof_hash: BytesN<32>, parts: u32, tail: Bytes, public_inputs: Vec<BytesN<32>>) -> bool {
        sender.require_auth_for_args((proof_hash.clone(), parts, public_inputs.clone()).into_val(&env));
        if parts > 4 {
            return false;
        }
        let tmp = env.storage().temporary();
        let mut proof = Bytes::new(&env);
        for i in 0..parts {
            let key = Key::Stage(sender.clone(), proof_hash.clone(), i);
            match tmp.get::<Key, Bytes>(&key) {
                Some(b) => proof.append(&b),
                None => return false,
            }
        }
        proof.append(&tail);
        for i in 0..parts {
            tmp.remove(&Key::Stage(sender.clone(), proof_hash.clone(), i));
        }
        if env.crypto().keccak256(&proof).to_array() != proof_hash.to_array() {
            return false;
        }
        check(&env, &proof, &public_inputs)
    }

    /// Extend the TTL of the instance and the blob (anyone can pay for it).
    pub fn keep(env: Env) {
        env.storage().instance().extend_ttl(KEEP_THRESHOLD, KEEP_TTL);
        let c = circuit(&env);
        for i in 0..parts_of(c) {
            let key = Key::Blob(i);
            if env.storage().persistent().has(&key) {
                env.storage().persistent().extend_ttl(&key, KEEP_THRESHOLD, KEEP_TTL);
            }
        }
    }
}
