//! Gloam's private-payments vault on Soroban (prototype, testnet only).
//!
//! The same vault as Gloam's post-quantum EVM vaults (`ShieldPoolPayments` behind
//! `PQInputCheck`, owned by a `VaultOwnerGuard`), carried over to Soroban:
//!
//! - `shield`: deposit a token (any Stellar asset contract or SEP-41 token the owner listed)
//!   with a post-quantum proof that the new note commits to exactly the amount and asset sent.
//! - `stage`, then `transfer`: a private send. One note in, two notes out (payment and change),
//!   proven against a recent root of the note tree, with an optional encrypted payment message
//!   that the proof binds (circuit 5, `circuits/transfer_memo.circom`).
//! - `stage`, then `unshield`: cash out a note to any address, less the cash-out fee, which
//!   stays in the vault until anyone calls `collect_fees` to send it to the fee recipient.
//!
//! Transfer and unshield proofs are about 150 KB, more than one transaction holds (132,096
//! bytes), so the start of the proof goes in first with `stage` and the transaction that spends
//! the note carries the rest. Staged parts are keyed by (sender, Keccak of the whole proof,
//! index) in temporary storage and only the sender can write or use them. The spending call
//! joins them with the tail, checks the Keccak, computes every public input itself from its
//! own arguments and state, and asks the circuit's verifier contract about exactly those
//! inputs. Verification and the state change happen in the same invocation, so there is no
//! verified-but-unspent record that anyone could replay or take over. Proof bytes are public
//! once sent, so everything a copied proof could be finished with (the outputs, the cash-out
//! recipient, the payment message) is a public input.
//!
//! Every call writes ledger keys fixed by its own arguments, never by the state it lands on:
//! the last 256 roots live in the tree's entry, so calls simulated at the same time all apply.
//!
//! The owner (meant to be a multisig) can list assets and raise deposit limits or the fee
//! only after a 3-day public notice (`queue_change`, `execute_change`); it can close deposits
//! and lower the fee at once. It has no function that moves deposited funds, no way to change
//! the verifiers (fixed at deploy), and no way to change the vault's code (no upgrade entry
//! point). The owner is fixed at deployment. Withdrawals never depend on the owner.
#![no_std]

mod field;
mod poseidon;
pub mod poseidon_consts;
pub mod tree;

use field::{address_word, amount_word, is_canonical, memo_word_of_hash};
pub use field::memo_word;
use poseidon::Poseidon;
use soroban_sdk::{
    contract, contractclient, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token, xdr::ToXdr, Address,
    Bytes, BytesN, Env, IntoVal, Vec, U256,
};
use tree::Tree;

/// Public notice before a rule change can run.
pub const CHANGE_DELAY: u64 = 3 * 24 * 60 * 60;
/// Window after the notice in which a queued change can run; after it, queue it again.
pub const CHANGE_GRACE: u64 = 14 * 24 * 60 * 60;
/// Hard cap on the cash-out fee: 100 basis points, 1%.
pub const MAX_WITHDRAW_FEE_BPS: u32 = 100;
const BPS: i128 = 10_000;
/// Largest staged part (one ledger entry holds at most 64 KiB).
pub const MAX_PART: u32 = 64_000;
/// Most staged parts per proof.
pub const MAX_PARTS: u32 = 4;
/// Largest proof passed to a verifier (the verifier's own limit).
pub const MAX_PROOF: u32 = 200_000;
/// Largest payment message.
pub const MAX_MEMO: u32 = 8_192;

// TTLs in ledgers (about 5 seconds each).
const DAY: u32 = 17_280;
const KEEP_THRESHOLD: u32 = 30 * DAY;
const KEEP_TTL: u32 = 120 * DAY;
/// A queued change must outlive its notice and grace period.
const CHANGE_TTL: u32 = 18 * DAY;

/// The circuit verifiers (contracts/pq-verifier), one instance per circuit.
#[contractclient(name = "VerifierClient")]
pub trait Verifier {
    fn verify(env: Env, proof: Bytes, public_inputs: Vec<BytesN<32>>) -> bool;
    fn circuit(env: Env) -> u32;
    fn ready(env: Env) -> bool;
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verifiers {
    pub shield: Address,
    pub transfer: Address,
    pub unshield: Address,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fee {
    /// Basis points of each cash out kept as the fee; 0 is off.
    pub bps: u32,
    /// Who `collect_fees` pays.
    pub recipient: Address,
}

/// One asset's limits and accounting, in the token's own units.
#[contracttype]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AssetState {
    /// Largest single deposit. 0 means deposits are closed (an unlisted asset is all zeros).
    pub per_deposit: i128,
    /// Cap on `deposited`.
    pub total: i128,
    /// What the notes of this asset are backed by.
    pub deposited: i128,
    /// Cash-out fees kept, waiting for `collect_fees`. Backs no note.
    pub fees_owed: i128,
}

/// A deposit limit given at deploy.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Limit {
    pub asset: Address,
    pub per_deposit: i128,
    pub total: i128,
}

/// The rule changes the owner can make, each only after `CHANGE_DELAY`. There is no change
/// for the verifiers, the owner or the code: those cannot change at all.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Change {
    /// Set an asset's (per deposit, total) limits: list an asset or raise a limit.
    DepositLimit(Address, i128, i128),
    /// Set the cash-out fee (at most `MAX_WITHDRAW_FEE_BPS`) and who collects it.
    WithdrawFee(u32, Address),
}

#[contracttype]
#[derive(Clone)]
enum Key {
    Owner,
    Verifiers,
    Fee,
    Tree,
    Asset(Address),
    Spent(BytesN<32>),
    Seen(BytesN<32>),
    Change(BytesN<32>),
    Stage(Address, BytesN<32>, u32),
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    InvalidAmount = 1,
    NotAFieldElement = 2,
    ZeroCommitment = 3,
    DuplicateCommitment = 4,
    AlreadySpent = 5,
    UnknownRoot = 6,
    InvalidProof = 7,
    OverDepositLimit = 8,
    FeeOnTransferNotSupported = 9,
    InsufficientPoolBalance = 10,
    TreeFull = 11,
    BadPart = 12,
    TooManyParts = 13,
    PartMissing = 14,
    ProofHashMismatch = 15,
    ProofTooLarge = 16,
    MemoTooLarge = 17,
    LimitNotLower = 18,
    FeeTooHigh = 19,
    FeeNotLower = 20,
    NothingToCollect = 21,
    ChangeAlreadyQueued = 22,
    ChangeNotQueued = 23,
    ChangeNotReady = 24,
    ChangeExpired = 25,
    WrongVerifier = 27,
    VerifierNotReady = 28,
    BadLimit = 29,
}

// ───────────────────────────────────────────────────────────── events

/// A deposit: a new note at `index`, and the root after it.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Shielded {
    #[topic]
    pub commitment: BytesN<32>,
    #[topic]
    pub asset: Address,
    pub amount: i128,
    pub index: u32,
    pub from: Address,
    pub root: BytesN<32>,
}

/// A private send: `nullifier` spent, the payment note at `index` and the change note at
/// `index + 1`, and the root after both.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Transferred {
    #[topic]
    pub nullifier: BytesN<32>,
    pub payment: BytesN<32>,
    pub change: BytesN<32>,
    pub index: u32,
    pub root: BytesN<32>,
}

/// An encrypted message for the receiver of the payment note `commitment` (opaque bytes; the
/// app encrypts to the receiver's key). Never names who posted it.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentMemo {
    #[topic]
    pub commitment: BytesN<32>,
    pub memo: Bytes,
}

/// A cash out: `to` received `amount - fee`; `fee` stayed in the vault as owed fees.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unshielded {
    #[topic]
    pub nullifier: BytesN<32>,
    #[topic]
    pub asset: Address,
    #[topic]
    pub to: Address,
    pub amount: i128,
    pub fee: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeesCollected {
    #[topic]
    pub asset: Address,
    pub recipient: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DepositLimitSet {
    #[topic]
    pub asset: Address,
    pub per_deposit: i128,
    pub total: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawFeeSet {
    pub bps: u32,
    pub recipient: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeQueued {
    #[topic]
    pub id: BytesN<32>,
    pub change: Change,
    pub eta: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeExecuted {
    #[topic]
    pub id: BytesN<32>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeCancelled {
    #[topic]
    pub id: BytesN<32>,
}



// ───────────────────────────────────────────────────────────── helpers

fn fail(env: &Env, e: Error) -> ! {
    panic_with_error!(env, e)
}

fn ensure(env: &Env, ok: bool, e: Error) {
    if !ok {
        fail(env, e)
    }
}

fn owner(env: &Env) -> Address {
    env.storage().instance().get(&Key::Owner).unwrap()
}

fn require_owner(env: &Env) -> Address {
    let o = owner(env);
    o.require_auth();
    o
}

fn verifiers(env: &Env) -> Verifiers {
    env.storage().instance().get(&Key::Verifiers).unwrap()
}

fn fee(env: &Env) -> Fee {
    env.storage().instance().get(&Key::Fee).unwrap()
}

fn keep_instance(env: &Env) {
    env.storage().instance().extend_ttl(KEEP_THRESHOLD, KEEP_TTL);
}

fn load_tree(env: &Env) -> Tree {
    env.storage().persistent().get(&Key::Tree).unwrap()
}

fn save_tree(env: &Env, t: &Tree) {
    let p = env.storage().persistent();
    p.set(&Key::Tree, t);
    p.extend_ttl(&Key::Tree, KEEP_THRESHOLD, KEEP_TTL);
}

fn asset_state(env: &Env, asset: &Address) -> AssetState {
    env.storage().persistent().get(&Key::Asset(asset.clone())).unwrap_or_default()
}

fn save_asset(env: &Env, asset: &Address, s: &AssetState) {
    let key = Key::Asset(asset.clone());
    let p = env.storage().persistent();
    p.set(&key, s);
    p.extend_ttl(&key, KEEP_THRESHOLD, KEEP_TTL);
}

fn flag(env: &Env, key: &Key) -> bool {
    env.storage().persistent().has(key)
}

fn set_flag(env: &Env, key: &Key) {
    env.storage().persistent().set(key, &true);
}

/// A canonical (below r) word, as the circuits read it.
fn field_word(env: &Env, w: &BytesN<32>) -> [u8; 32] {
    let a = w.to_array();
    ensure(env, is_canonical(&a), Error::NotAFieldElement);
    a
}

fn is_zero(w: &[u8; 32]) -> bool {
    w.iter().all(|b| *b == 0)
}

fn to_u256(env: &Env, w: &BytesN<32>) -> U256 {
    U256::from_be_bytes(env, &w.clone().into())
}

fn to_word(env: &Env, x: &U256) -> BytesN<32> {
    let mut a = [0u8; 32];
    x.to_be_bytes().copy_into_slice(&mut a);
    BytesN::from_array(env, &a)
}

/// Ask the circuit's verifier about exactly these public inputs; refuse unless it says true.
fn require_proof(env: &Env, verifier: &Address, proof: &Bytes, inputs: &[[u8; 32]]) {
    let mut pubs = Vec::new(env);
    for w in inputs {
        pubs.push_back(BytesN::from_array(env, w));
    }
    ensure(env, VerifierClient::new(env, verifier).verify(proof, &pubs), Error::InvalidProof);
}

/// The sender's staged parts `0..parts` joined with `tail`, which must hash to `proof_hash`.
/// The parts are removed; if anything later refuses the call, the removal is undone with it.
fn take_proof(env: &Env, sender: &Address, proof_hash: &BytesN<32>, parts: u32, tail: &Bytes) -> Bytes {
    ensure(env, parts <= MAX_PARTS, Error::TooManyParts);
    let tmp = env.storage().temporary();
    let mut proof = Bytes::new(env);
    for i in 0..parts {
        let key = Key::Stage(sender.clone(), proof_hash.clone(), i);
        let part: Bytes = tmp.get(&key).unwrap_or_else(|| fail(env, Error::PartMissing));
        proof.append(&part);
        tmp.remove(&key);
    }
    proof.append(tail);
    ensure(env, proof.len() <= MAX_PROOF, Error::ProofTooLarge);
    ensure(env, env.crypto().keccak256(&proof).to_bytes() == *proof_hash, Error::ProofHashMismatch);
    proof
}

/// Insert one or two notes, record the new root among the recent roots, and return (first
/// index, root). Writes only the tree's entry, whatever the tree holds.
fn insert(env: &Env, leaves: &[&BytesN<32>]) -> (u32, BytesN<32>) {
    let h = Poseidon::new(env);
    let mut t = load_tree(env);
    let mut xs = [U256::from_u32(env, 0), U256::from_u32(env, 0)];
    for (i, l) in leaves.iter().enumerate() {
        xs[i] = to_u256(env, l);
    }
    let index = t.insert(env, &h, &xs[..leaves.len()]).unwrap_or_else(|| fail(env, Error::TreeFull));
    t.remember_root();
    let root = to_word(env, &t.root);
    save_tree(env, &t);
    (index, root)
}

/// Whether `root` is one of the last `RECENT_ROOTS` roots of the note tree.
fn known_root(env: &Env, root: &BytesN<32>) -> bool {
    load_tree(env).knows_root(&root.to_array())
}

fn check_new_commitment(env: &Env, c: &BytesN<32>) {
    let w = field_word(env, c);
    ensure(env, !is_zero(&w), Error::ZeroCommitment);
    ensure(env, !flag(env, &Key::Seen(c.clone())), Error::DuplicateCommitment);
}

/// floor(amount * bps / 10,000), in the user's favour, without overflow for any amount.
fn fee_of(amount: i128, bps: u32) -> i128 {
    let bps = bps as i128;
    (amount / BPS) * bps + ((amount % BPS) * bps) / BPS
}

fn check_limit_values(env: &Env, per_deposit: i128, total: i128) {
    ensure(env, per_deposit >= 0 && total >= 0, Error::BadLimit);
}

fn set_limit(env: &Env, asset: &Address, per_deposit: i128, total: i128) {
    check_limit_values(env, per_deposit, total);
    let mut s = asset_state(env, asset);
    s.per_deposit = per_deposit;
    s.total = total;
    save_asset(env, asset, &s);
    DepositLimitSet { asset: asset.clone(), per_deposit, total }.publish(env);
}

fn set_fee(env: &Env, bps: u32, recipient: Address) {
    ensure(env, bps <= MAX_WITHDRAW_FEE_BPS, Error::FeeTooHigh);
    env.storage().instance().set(&Key::Fee, &Fee { bps, recipient: recipient.clone() });
    WithdrawFeeSet { bps, recipient }.publish(env);
}

fn check_change(env: &Env, c: &Change) {
    match c {
        Change::DepositLimit(_, per, total) => check_limit_values(env, *per, *total),
        Change::WithdrawFee(bps, _) => ensure(env, *bps <= MAX_WITHDRAW_FEE_BPS, Error::FeeTooHigh),
    }
}

fn change_id(env: &Env, c: &Change) -> BytesN<32> {
    env.crypto().sha256(&c.clone().to_xdr(env)).to_bytes()
}

#[contract]
pub struct GloamVault;

#[contractimpl]
impl GloamVault {
    /// `verifiers`: the shield (circuit 1), memo-bound transfer (circuit 5) and unshield
    /// (circuit 3) verifier contracts, each checked to be for its circuit and fully loaded.
    /// They can never change. `limits`: the assets listed at deploy; anything else is listed
    /// later through the 3-day notice.
    pub fn __constructor(env: Env, owner: Address, verifiers: Verifiers, fee_bps: u32, fee_recipient: Address, limits: Vec<Limit>) {
        for (addr, id) in [(&verifiers.shield, 1u32), (&verifiers.transfer, 5), (&verifiers.unshield, 3)] {
            let v = VerifierClient::new(&env, addr);
            ensure(&env, v.circuit() == id, Error::WrongVerifier);
            ensure(&env, v.ready(), Error::VerifierNotReady);
        }
        let inst = env.storage().instance();
        inst.set(&Key::Owner, &owner);
        inst.set(&Key::Verifiers, &verifiers);
        set_fee(&env, fee_bps, fee_recipient);
        save_tree(&env, &Tree::empty(&env));
        for l in limits.iter() {
            set_limit(&env, &l.asset, l.per_deposit, l.total);
        }
        keep_instance(&env);
    }

    // ───────────────────────────────────────────────────────── deposits

    /// Deposit `amount` of `asset` from `from` as the note `commitment`. `proof` (shield
    /// circuit) shows the note commits to exactly (amount, asset). `from` authorizes
    /// (asset, amount, commitment) and the token transfer. Returns the note's leaf index.
    pub fn shield(env: Env, from: Address, asset: Address, amount: i128, commitment: BytesN<32>, proof: Bytes) -> u32 {
        from.require_auth_for_args((asset.clone(), amount, commitment.clone()).into_val(&env));
        ensure(&env, amount > 0, Error::InvalidAmount);
        check_new_commitment(&env, &commitment);
        let mut s = asset_state(&env, &asset);
        let room = s.deposited.checked_add(amount).map(|t| t <= s.total).unwrap_or(false);
        ensure(&env, amount <= s.per_deposit && room, Error::OverDepositLimit);

        let inputs = [commitment.to_array(), amount_word(amount), address_word(&env, &asset)];
        require_proof(&env, &verifiers(&env).shield, &proof, &inputs);

        let me = env.current_contract_address();
        let token = token::TokenClient::new(&env, &asset);
        let before = token.balance(&me);
        token.transfer(&from, &me, &amount);
        ensure(&env, token.balance(&me) - before == amount, Error::FeeOnTransferNotSupported);

        s.deposited += amount;
        save_asset(&env, &asset, &s);
        set_flag(&env, &Key::Seen(commitment.clone()));
        let (index, root) = insert(&env, &[&commitment]);
        keep_instance(&env);
        Shielded { commitment, asset, amount, index, from, root }.publish(&env);
        index
    }

    // ───────────────────────────────────────────────────────── proofs in parts

    /// Write part `index` of the proof whose Keccak is `proof_hash`, for `sender` only.
    /// `sender` authorizes (proof_hash, index, Keccak of part), not the bytes themselves (an
    /// authorization carries its arguments, which would put the part in the transaction
    /// twice). Parts live in temporary storage for the network's minimum (an hour on testnet,
    /// a day on mainnet).
    pub fn stage(env: Env, sender: Address, proof_hash: BytesN<32>, index: u32, part: Bytes) {
        ensure(&env, index < MAX_PARTS, Error::TooManyParts);
        ensure(&env, part.len() > 0 && part.len() <= MAX_PART, Error::BadPart);
        let part_hash = env.crypto().keccak256(&part).to_bytes();
        sender.require_auth_for_args((proof_hash.clone(), index, part_hash).into_val(&env));
        env.storage().temporary().set(&Key::Stage(sender, proof_hash, index), &part);
    }

    /// Whether `sender` has part `index` of `proof_hash` staged.
    pub fn is_staged(env: Env, sender: Address, proof_hash: BytesN<32>, index: u32) -> bool {
        env.storage().temporary().has(&Key::Stage(sender, proof_hash, index))
    }

    // ───────────────────────────────────────────────────────── private send

    /// Spend the note behind `nullifier` into the notes `payment` and `change`. The proof is
    /// `sender`'s staged parts `0..parts` followed by `tail`, and must hash to `proof_hash`; it
    /// is checked against (root, nullifier, payment, change, memo word). `memo` (may be empty)
    /// is an encrypted message for the payment's receiver; its word (`memo_word`) is a public
    /// input, so nobody who copies the proof can post another message with it. `root` must be
    /// one of the last 256 roots. `sender` authorizes (proof_hash, parts, root, nullifier,
    /// payment, change, Keccak of memo). Returns the payment note's index.
    #[allow(clippy::too_many_arguments)]
    pub fn transfer(
        env: Env,
        sender: Address,
        proof_hash: BytesN<32>,
        parts: u32,
        tail: Bytes,
        root: BytesN<32>,
        nullifier: BytesN<32>,
        payment: BytesN<32>,
        change: BytesN<32>,
        memo: Bytes,
    ) -> u32 {
        let memo_hash = env.crypto().keccak256(&memo).to_array();
        sender.require_auth_for_args(
            (proof_hash.clone(), parts, root.clone(), nullifier.clone(), payment.clone(), change.clone(), BytesN::from_array(&env, &memo_hash))
                .into_val(&env),
        );
        ensure(&env, memo.len() <= MAX_MEMO, Error::MemoTooLarge);
        let r = field_word(&env, &root);
        let n = field_word(&env, &nullifier);
        check_new_commitment(&env, &payment);
        check_new_commitment(&env, &change);
        ensure(&env, payment != change, Error::DuplicateCommitment);
        ensure(&env, !flag(&env, &Key::Spent(nullifier.clone())), Error::AlreadySpent);
        ensure(&env, known_root(&env, &root), Error::UnknownRoot);

        let proof = take_proof(&env, &sender, &proof_hash, parts, &tail);
        let inputs = [r, n, payment.to_array(), change.to_array(), memo_word_of_hash(memo_hash)];
        require_proof(&env, &verifiers(&env).transfer, &proof, &inputs);

        set_flag(&env, &Key::Spent(nullifier.clone()));
        set_flag(&env, &Key::Seen(payment.clone()));
        set_flag(&env, &Key::Seen(change.clone()));
        let (index, new_root) = insert(&env, &[&payment, &change]);
        keep_instance(&env);
        Transferred { nullifier, payment: payment.clone(), change, index, root: new_root }.publish(&env);
        if !memo.is_empty() {
            PaymentMemo { commitment: payment, memo }.publish(&env);
        }
        index
    }

    // ───────────────────────────────────────────────────────── cash out

    /// Spend the note behind `nullifier`, worth `amount` of `asset`, to `to`: `to` gets
    /// `amount` less the cash-out fee. The proof (staged parts and `tail`, hashing to
    /// `proof_hash`) is checked against (root, nullifier, asset, amount, to), so nobody can
    /// redirect it. `sender` authorizes (proof_hash, parts, root, nullifier, asset, to, amount).
    /// Returns the amount `to` received.
    #[allow(clippy::too_many_arguments)]
    pub fn unshield(
        env: Env,
        sender: Address,
        proof_hash: BytesN<32>,
        parts: u32,
        tail: Bytes,
        root: BytesN<32>,
        nullifier: BytesN<32>,
        asset: Address,
        to: Address,
        amount: i128,
    ) -> i128 {
        sender.require_auth_for_args(
            (proof_hash.clone(), parts, root.clone(), nullifier.clone(), asset.clone(), to.clone(), amount).into_val(&env),
        );
        ensure(&env, amount > 0, Error::InvalidAmount);
        let r = field_word(&env, &root);
        let n = field_word(&env, &nullifier);
        ensure(&env, !flag(&env, &Key::Spent(nullifier.clone())), Error::AlreadySpent);
        ensure(&env, known_root(&env, &root), Error::UnknownRoot);

        let proof = take_proof(&env, &sender, &proof_hash, parts, &tail);
        let inputs = [r, n, address_word(&env, &asset), amount_word(amount), address_word(&env, &to)];
        require_proof(&env, &verifiers(&env).unshield, &proof, &inputs);

        set_flag(&env, &Key::Spent(nullifier.clone()));
        let mut s = asset_state(&env, &asset);
        ensure(&env, s.deposited >= amount, Error::InsufficientPoolBalance);
        let fee = fee_of(amount, fee(&env).bps);
        s.deposited -= amount;
        s.fees_owed += fee;
        save_asset(&env, &asset, &s);
        let paid = amount - fee;
        token::TokenClient::new(&env, &asset).transfer(&env.current_contract_address(), &to, &paid);
        keep_instance(&env);
        Unshielded { nullifier, asset, to, amount, fee }.publish(&env);
        paid
    }

    /// Send an asset's owed cash-out fees to the fee recipient. Anyone can call it; the
    /// destination is fixed, and it moves only owed fees, never what backs a note.
    pub fn collect_fees(env: Env, asset: Address) -> i128 {
        let recipient = fee(&env).recipient;
        let mut s = asset_state(&env, &asset);
        let amount = s.fees_owed;
        ensure(&env, amount > 0, Error::NothingToCollect);
        s.fees_owed = 0;
        save_asset(&env, &asset, &s);
        token::TokenClient::new(&env, &asset).transfer(&env.current_contract_address(), &recipient, &amount);
        FeesCollected { asset, recipient, amount }.publish(&env);
        amount
    }

    // ───────────────────────────────────────────────────────── owner, no notice

    /// Lower an asset's deposit limits at once, e.g. to (0, 0) to close deposits. Cannot raise
    /// either. Transfers and cash outs are never affected.
    pub fn lower_deposit_limit(env: Env, asset: Address, per_deposit: i128, total: i128) {
        require_owner(&env);
        let s = asset_state(&env, &asset);
        ensure(&env, per_deposit <= s.per_deposit && total <= s.total, Error::LimitNotLower);
        set_limit(&env, &asset, per_deposit, total);
    }

    /// Lower the cash-out fee at once, down to 0. Cannot raise it or change the recipient.
    pub fn lower_withdraw_fee(env: Env, bps: u32) {
        require_owner(&env);
        let f = fee(&env);
        ensure(&env, bps <= f.bps, Error::FeeNotLower);
        set_fee(&env, bps, f.recipient);
    }

    // ───────────────────────────────────────────────────────── owner, 3-day notice

    /// Announce a rule change. It can run from `CHANGE_DELAY` after now, for `CHANGE_GRACE`.
    /// Returns (id, eta).
    pub fn queue_change(env: Env, change: Change) -> (BytesN<32>, u64) {
        require_owner(&env);
        check_change(&env, &change);
        let id = change_id(&env, &change);
        let key = Key::Change(id.clone());
        let now = env.ledger().timestamp();
        if let Some(eta) = env.storage().persistent().get::<Key, u64>(&key) {
            ensure(&env, now > eta + CHANGE_GRACE, Error::ChangeAlreadyQueued);
        }
        let eta = now + CHANGE_DELAY;
        let p = env.storage().persistent();
        p.set(&key, &eta);
        p.extend_ttl(&key, CHANGE_TTL, CHANGE_TTL);
        ChangeQueued { id: id.clone(), change, eta }.publish(&env);
        (id, eta)
    }

    /// Run a queued change once its notice has passed. Runs at most once.
    pub fn execute_change(env: Env, change: Change) {
        require_owner(&env);
        let id = change_id(&env, &change);
        let key = Key::Change(id.clone());
        let eta: u64 = env.storage().persistent().get(&key).unwrap_or_else(|| fail(&env, Error::ChangeNotQueued));
        let now = env.ledger().timestamp();
        ensure(&env, now >= eta, Error::ChangeNotReady);
        ensure(&env, now <= eta + CHANGE_GRACE, Error::ChangeExpired);
        env.storage().persistent().remove(&key);
        match change {
            Change::DepositLimit(asset, per, total) => set_limit(&env, &asset, per, total),
            Change::WithdrawFee(bps, recipient) => set_fee(&env, bps, recipient),
        }
        ChangeExecuted { id }.publish(&env);
    }

    /// Drop a queued (or expired) change.
    pub fn cancel_change(env: Env, change: Change) {
        require_owner(&env);
        let id = change_id(&env, &change);
        let key = Key::Change(id.clone());
        ensure(&env, env.storage().persistent().has(&key), Error::ChangeNotQueued);
        env.storage().persistent().remove(&key);
        ChangeCancelled { id }.publish(&env);
    }

    // ───────────────────────────────────────────────────────── reads

    pub fn root(env: Env) -> BytesN<32> {
        to_word(&env, &load_tree(&env).root)
    }

    pub fn next_index(env: Env) -> u32 {
        load_tree(&env).next
    }

    /// Whether a proof made against `root` is accepted: the current root and the 255 before
    /// it (one per deposit or private send). An older root needs a fresh proof.
    pub fn is_known_root(env: Env, root: BytesN<32>) -> bool {
        known_root(&env, &root)
    }

    pub fn is_spent(env: Env, nullifier: BytesN<32>) -> bool {
        flag(&env, &Key::Spent(nullifier))
    }

    pub fn is_seen(env: Env, commitment: BytesN<32>) -> bool {
        flag(&env, &Key::Seen(commitment))
    }

    pub fn asset(env: Env, asset: Address) -> AssetState {
        asset_state(&env, &asset)
    }

    pub fn fee(env: Env) -> Fee {
        fee(&env)
    }

    pub fn owner(env: Env) -> Address {
        owner(&env)
    }

    pub fn verifiers(env: Env) -> Verifiers {
        verifiers(&env)
    }

    /// The id a change is queued under, and when it can run (0 if it is not queued).
    pub fn change_eta(env: Env, change: Change) -> (BytesN<32>, u64) {
        let id = change_id(&env, &change);
        let eta = env.storage().persistent().get(&Key::Change(id.clone())).unwrap_or(0);
        (id, eta)
    }

    /// The public input an address stands for in a proof (a note's asset, a cash out's
    /// recipient): SHA-256 of its XDR with the top three bits cleared. (A payment message's
    /// input is Keccak-256 of its bytes with the top three bits cleared.)
    pub fn address_input(env: Env, address: Address) -> BytesN<32> {
        BytesN::from_array(&env, &address_word(&env, &address))
    }

    /// Extend the TTL of the vault's code, instance and tree (anyone can pay for it).
    pub fn keep(env: Env) {
        keep_instance(&env);
        let p = env.storage().persistent();
        p.extend_ttl(&Key::Tree, KEEP_THRESHOLD, KEEP_TTL);
    }
}

#[cfg(test)]
mod tests {
    use super::fee_of;

    #[test]
    fn fee_rounds_down_and_never_overflows() {
        assert_eq!(fee_of(600, 50), 3);
        assert_eq!(fee_of(1, 50), 0);
        assert_eq!(fee_of(199, 50), 0);
        assert_eq!(fee_of(200, 50), 1);
        assert_eq!(fee_of(19_999, 50), 99);
        assert_eq!(fee_of(1_000_000_000, 0), 0);
        assert_eq!(fee_of(1_000_000_000, 100), 10_000_000);
        // the largest amount at the largest fee: floor(amount / 100), with no overflow
        assert_eq!(fee_of(i128::MAX, 100), i128::MAX / 100);
        assert_eq!(fee_of(i128::MAX, 50), i128::MAX / 200);
        for (a, b) in [(12_345_678_901i128, 37u32), (9_999, 99), (10_001, 1)] {
            assert_eq!(fee_of(a, b), a * b as i128 / 10_000);
        }
    }
}
