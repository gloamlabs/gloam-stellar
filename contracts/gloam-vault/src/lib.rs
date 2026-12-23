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
//! - `stage`, `prepare_many`, then `settle_many`: a payroll. One note in, up to 25 payments and
//!   the change out, with one proof (circuit 7, `experiments/payroll/payroll.circom`). The
//!   payments' sealed messages go in together and the proof binds them.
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
//! the last 256 roots live in the tree's entry, so calls simulated at the same time write the same
//! entries whichever lands first. What putting notes in the tree costs does depend on the place
//! they get (up to 31% more for `settle2`, 30% for a small `settle_many`), so a sender declares
//! more instructions than the simulation measured. All of them write the journal, so they run one
//! after another: a ledger has room for one private send or cash out.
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
pub const MAX_PROOF: u32 = 300000;
/// Largest payment message.
pub const MAX_MEMO: u32 = 8_192;
/// Most payments one payroll proof makes (circuit 7).
pub const MAX_PEOPLE: u32 = 25;
/// Largest message of a payroll, for all its payments together.
pub const MAX_PAYROLL_MEMO: u32 = 32_768;

// TTLs in ledgers (about 5 seconds each). Mainnet: 120 days, the network's minimum for a new
// persistent entry, renewed once under 30 days. The `testnet` feature keeps the values the
// testnet vault was deployed with.
const DAY: u32 = 17_280;
#[cfg(not(feature = "testnet"))]
const KEEP_THRESHOLD: u32 = 30 * DAY;
#[cfg(not(feature = "testnet"))]
const KEEP_TTL: u32 = 120 * DAY;
#[cfg(feature = "testnet")]
const KEEP_THRESHOLD: u32 = 500_000;
#[cfg(feature = "testnet")]
const KEEP_TTL: u32 = 1_000_000;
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
    CombineVerifier,
    PayrollVerifier,
    RecordCount,
    Head,
    Record(BytesN<32>),
    Prepared2(Address, BytesN<32>),
    PreparedMany(Address, BytesN<32>),
    Fee,
    Tree,
    Asset(Address),
    Spent(BytesN<32>),
    Seen(BytesN<32>),
    Change(BytesN<32>),
    Stage(Address, BytesN<32>, u32),
    /// Every asset ever given limits, so `keep` can renew their entries.
    Assets,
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
    DuplicateInput = 30,
    PreparedMissing = 31,
    BadPeopleCount = 32,
    /// A cash out to the vault itself: the money would stay here with no note behind it.
    BadRecipient = 33,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Combined {
    #[topic]
    pub nullifier0: BytesN<32>,
    pub nullifier1: BytesN<32>,
    pub payment: BytesN<32>,
    pub change: BytesN<32>,
    pub index: u32,
    pub root: BytesN<32>,
}

/// A payroll: `nullifier` spent into the notes `payments` from `index` on, then `change`. The
/// sealed messages are in the vault's history entry only: an event cannot hold them.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaidMany {
    #[topic]
    pub nullifier: BytesN<32>,
    pub payments: Vec<BytesN<32>>,
    pub change: BytesN<32>,
    pub index: u32,
    pub root: BytesN<32>,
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

/// Insert up to `tree::MAX_LEAVES` notes, record the new root among the recent roots, and return
/// (first index, root). Writes only the tree's entry, whatever the tree holds.
fn insert(env: &Env, leaves: &[&BytesN<32>]) -> (u32, BytesN<32>) {
    let h = Poseidon::new(env);
    let mut t = load_tree(env);
    let zero = U256::from_u32(env, 0);
    let mut xs: [U256; tree::MAX_LEAVES] = core::array::from_fn(|_| zero.clone());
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

fn listed(env: &Env) -> Vec<Address> {
    env.storage().instance().get(&Key::Assets).unwrap_or_else(|| Vec::new(env))
}

fn set_limit(env: &Env, asset: &Address, per_deposit: i128, total: i128) {
    check_limit_values(env, per_deposit, total);
    let mut s = asset_state(env, asset);
    s.per_deposit = per_deposit;
    s.total = total;
    save_asset(env, asset, &s);
    let mut assets = listed(env);
    if !assets.contains(asset) {
        assets.push_back(asset.clone());
        env.storage().instance().set(&Key::Assets, &assets);
    }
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
    pub fn __constructor(env: Env, owner: Address, verifiers: Verifiers, fee_bps: u32, fee_recipient: Address, limits: Vec<Limit>, combine_verifier: Address, payroll_verifier: Address) {
        let cv = VerifierClient::new(&env, &combine_verifier);
        ensure(&env, cv.circuit() == 6, Error::WrongVerifier);
        ensure(&env, cv.ready(), Error::VerifierNotReady);
        env.storage().instance().set(&Key::CombineVerifier, &combine_verifier);
        let pv = VerifierClient::new(&env, &payroll_verifier);
        ensure(&env, pv.circuit() == 7, Error::WrongVerifier);
        ensure(&env, pv.ready(), Error::VerifierNotReady);
        env.storage().instance().set(&Key::PayrollVerifier, &payroll_verifier);
        env.storage().instance().set(&Key::Head, &BytesN::from_array(&env, &[0u8; 32]));
        env.storage().instance().set(&Key::RecordCount, &0u32);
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
        record(&env, Record::Deposit(env.ledger().sequence(), index, root.clone(), commitment.clone(), from.clone(), asset.clone(), amount));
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
        record(&env, Record::Payment(env.ledger().sequence(), index, new_root.clone(), payment.clone(), change.clone(), soroban_sdk::vec![&env, nullifier.clone()], memo.clone()));
        Transferred { nullifier, payment: payment.clone(), change, index, root: new_root }.publish(&env);
        if !memo.is_empty() {
            PaymentMemo { commitment: payment, memo }.publish(&env);
        }
        index
    }

    /// Verify without spending. The receipt is scoped to this contract, caller,
    /// all public inputs and the exact memo, and lasts one day (17,280 ledgers) on
    /// every network: the entry's lifetime is extended to the deadline it records.
    /// The proof binds the memo's word, so only the prover's own message can settle.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare2(env: Env, sender: Address, proof_hash: BytesN<32>, parts: u32,
        tail: Bytes, root: BytesN<32>, nullifier0: BytesN<32>, nullifier1: BytesN<32>,
        payment: BytesN<32>, change: BytesN<32>, memo: Bytes) {
        let statement = combine_statement(&env, &root, &nullifier0, &nullifier1, &payment, &change, &memo);
        sender.require_auth_for_args((proof_hash.clone(), parts, statement.clone()).into_val(&env));
        check_combine(&env, &root, &nullifier0, &nullifier1, &payment, &change, &memo);
        let proof = take_proof(&env, &sender, &proof_hash, parts, &tail);
        let verifier: Address = env.storage().instance().get(&Key::CombineVerifier).unwrap();
        let inputs = [root.to_array(), nullifier0.to_array(), nullifier1.to_array(), payment.to_array(),
            change.to_array(), memo_word(&env, &memo)];
        require_proof(&env, &verifier, &proof, &inputs);
        let key = Key::Prepared2(sender, statement);
        let expires = env.ledger().sequence().checked_add(DAY).unwrap();
        env.storage().temporary().set(&key, &expires);
        // Live through `expires`: a new temporary entry gets only the network's minimum
        // lifetime (720 ledgers on testnet), so extend it whenever it is shorter than a day.
        env.storage().temporary().extend_ttl(&key, DAY, DAY);
        keep_instance(&env);
    }

    /// Consume a verified receipt and spend BOTH inputs in the same transaction.
    /// Every state-dependent check is repeated; a competing spend wins or loses
    /// as a whole. Failure rolls back the receipt removal and all tree writes.
    #[allow(clippy::too_many_arguments)]
    pub fn settle2(env: Env, sender: Address, root: BytesN<32>,
        nullifier0: BytesN<32>, nullifier1: BytesN<32>, payment: BytesN<32>,
        change: BytesN<32>, memo: Bytes) -> u32 {
        let statement = combine_statement(&env, &root, &nullifier0, &nullifier1, &payment, &change, &memo);
        sender.require_auth_for_args((statement.clone(),).into_val(&env));
        let key = Key::Prepared2(sender, statement);
        let expires: u32 = env.storage().temporary().get(&key).unwrap_or(0);
        ensure(&env, expires != 0 && env.ledger().sequence() <= expires, Error::PreparedMissing);
        check_combine(&env, &root, &nullifier0, &nullifier1, &payment, &change, &memo);
        env.storage().temporary().remove(&key);
        apply_combine(env, nullifier0, nullifier1, payment, change, memo)
    }

    // ───────────────────────────────────────────────────────── payroll

    /// Verify a payroll without spending: the note behind `nullifier` into `payments` (1 to
    /// `MAX_PEOPLE`) and `change`. `memo_hash` is the Keccak-256 of the payments' sealed
    /// messages, which `settle_many` posts; the proof binds it. The receipt is scoped to this
    /// contract, caller and statement, and lasts one day, as `prepare2`'s. `sender` authorizes
    /// (proof_hash, parts, statement).
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_many(env: Env, sender: Address, proof_hash: BytesN<32>, parts: u32, tail: Bytes,
        root: BytesN<32>, nullifier: BytesN<32>, payments: Vec<BytesN<32>>, change: BytesN<32>,
        memo_hash: BytesN<32>) {
        let statement = payroll_statement(&env, &root, &nullifier, &payments, &change, &memo_hash);
        sender.require_auth_for_args((proof_hash.clone(), parts, statement.clone()).into_val(&env));
        check_payroll(&env, &root, &nullifier, &payments, &change);
        let proof = take_proof(&env, &sender, &proof_hash, parts, &tail);
        // root, nullifier, one word per slot (zero when unused), change, the messages' word
        let mut inputs = [[0u8; 32]; MAX_PEOPLE as usize + 4];
        inputs[0] = root.to_array();
        inputs[1] = nullifier.to_array();
        for (i, p) in payments.iter().enumerate() {
            inputs[2 + i] = p.to_array();
        }
        inputs[MAX_PEOPLE as usize + 2] = change.to_array();
        inputs[MAX_PEOPLE as usize + 3] = memo_word_of_hash(memo_hash.to_array());
        let verifier: Address = env.storage().instance().get(&Key::PayrollVerifier).unwrap();
        require_proof(&env, &verifier, &proof, &inputs);
        let key = Key::PreparedMany(sender, statement);
        let expires = env.ledger().sequence().checked_add(DAY).unwrap();
        env.storage().temporary().set(&key, &expires);
        env.storage().temporary().extend_ttl(&key, DAY, DAY);
        keep_instance(&env);
    }

    /// Consume a payroll's receipt, spend its note and add every payment and the change in one
    /// transaction: all of them land or none does. `memo` holds the sealed messages whose hash
    /// was prepared. `sender` authorizes (statement). Returns the first payment's index.
    pub fn settle_many(env: Env, sender: Address, root: BytesN<32>, nullifier: BytesN<32>,
        payments: Vec<BytesN<32>>, change: BytesN<32>, memo: Bytes) -> u32 {
        ensure(&env, memo.len() <= MAX_PAYROLL_MEMO, Error::MemoTooLarge);
        let memo_hash = env.crypto().keccak256(&memo).to_bytes();
        let statement = payroll_statement(&env, &root, &nullifier, &payments, &change, &memo_hash);
        sender.require_auth_for_args((statement.clone(),).into_val(&env));
        let key = Key::PreparedMany(sender, statement);
        let expires: u32 = env.storage().temporary().get(&key).unwrap_or(0);
        ensure(&env, expires != 0 && env.ledger().sequence() <= expires, Error::PreparedMissing);
        check_payroll(&env, &root, &nullifier, &payments, &change);
        env.storage().temporary().remove(&key);

        set_flag(&env, &Key::Spent(nullifier.clone()));
        let mut leaves: [&BytesN<32>; tree::MAX_LEAVES] = [&change; tree::MAX_LEAVES];
        let words: [BytesN<32>; MAX_PEOPLE as usize] =
            core::array::from_fn(|i| payments.get(i as u32).unwrap_or_else(|| change.clone()));
        let n = payments.len() as usize;
        for i in 0..n {
            leaves[i] = &words[i];
        }
        for c in &leaves[..n + 1] {
            set_flag(&env, &Key::Seen((*c).clone()));
        }
        let (index, new_root) = insert(&env, &leaves[..n + 1]);
        keep_instance(&env);
        record(&env, Record::Payroll(env.ledger().sequence(), index, new_root.clone(), payments.clone(), change.clone(), nullifier.clone(), memo));
        PaidMany { nullifier, payments, change, index, root: new_root }.publish(&env);
        index
    }

    /// The verifier contracts of the prepared paths: two notes (circuit 6), payroll (circuit 7).
    pub fn prepared_verifiers(env: Env) -> (Address, Address) {
        let inst = env.storage().instance();
        (inst.get(&Key::CombineVerifier).unwrap(), inst.get(&Key::PayrollVerifier).unwrap())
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
        ensure(&env, to != env.current_contract_address(), Error::BadRecipient);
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
        record(&env, Record::Withdrawal(env.ledger().sequence(), nullifier.clone(), asset.clone(), to.clone(), amount, fee));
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

    /// Extend the TTL of the vault's code, instance, tree and every listed asset's entry
    /// (anyone can pay for it). History rows and spent or seen flags are renewed from outside,
    /// with the network's own TTL extension.
    pub fn keep(env: Env) {
        keep_instance(&env);
        let p = env.storage().persistent();
        p.extend_ttl(&Key::Tree, KEEP_THRESHOLD, KEEP_TTL);
        for asset in listed(&env).iter() {
            let key = Key::Asset(asset);
            if p.has(&key) {
                p.extend_ttl(&key, KEEP_THRESHOLD, KEEP_TTL);
            }
        }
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

// Append exactly once per successful balance change. Contents match public events,
// including the opaque encrypted memo. No witness, receive code or note secret.
#[contracttype]
#[derive(Clone)]
pub enum Record {
    Deposit(u32, u32, BytesN<32>, BytesN<32>, Address, Address, i128),
    Payment(u32, u32, BytesN<32>, BytesN<32>, BytesN<32>, Vec<BytesN<32>>, Bytes),
    Withdrawal(u32, BytesN<32>, Address, Address, i128, i128),
    /// ledger, first payment's index, root, payments, change, nullifier, sealed messages
    Payroll(u32, u32, BytesN<32>, Vec<BytesN<32>>, BytesN<32>, BytesN<32>, Bytes),
}

fn count(env: &Env) -> u32 {
    env.storage().instance().get(&Key::RecordCount).unwrap_or(0)
}

fn head(env: &Env) -> BytesN<32> {
    env.storage().instance().get(&Key::Head).unwrap()
}

// A sequence-number key changes between simulation and submission if any other
// operation lands. Use a unique value already fixed by this operation instead.
// The pointer and count live in the instance, always part of the footprint.
fn record(env: &Env, entry: Record) {
    let first: BytesN<32>;
    let (tag, word) = match &entry {
        Record::Deposit(_, _, _, commitment, ..) => (0u32, commitment),
        Record::Payment(_, _, _, payment, ..) => (1u32, payment),
        Record::Withdrawal(_, nullifier, ..) => (2u32, nullifier),
        Record::Payroll(_, _, _, payments, ..) => {
            first = payments.get_unchecked(0);
            (3u32, &first)
        }
    };
    let id = env.crypto().sha256(&(tag, word.clone()).to_xdr(env)).to_bytes();
    let key = Key::Record(id.clone());
    let store = env.storage().persistent();
    assert!(id != BytesN::from_array(env, &[0u8; 32]) && !store.has(&key));
    store.set(&key, &(head(env), entry));
    store.extend_ttl(&key, KEEP_THRESHOLD, KEEP_TTL);
    env.storage().instance().set(&Key::Head, &id);
    env.storage().instance().set(&Key::RecordCount, &count(env).checked_add(1).unwrap());
}

#[contractimpl]
impl GloamVault {
    /// Newest first. Start at zero. The returned cursor points to the next
    /// older entry, or zero at genesis. No cursor authorizes a state change.
    pub fn history(env: Env, start: BytesN<32>) -> (u32, BytesN<32>, Vec<Record>, BytesN<32>) {
        let end = BytesN::from_array(&env, &[0u8; 32]);
        let mut cursor = if start == end { head(&env) } else { start };
        let mut page = Vec::new(&env);
        // up to 8 entries; a payroll's messages are as long as 4 other entries
        let mut weight = 0;
        while cursor != end && weight < 8 {
            let (previous, entry): (BytesN<32>, Record) =
                env.storage().persistent().get(&Key::Record(cursor)).unwrap();
            weight += if matches!(entry, Record::Payroll(..)) { 4 } else { 1 };
            page.push_back(entry);
            cursor = previous;
        }
        (count(&env), Self::root(env), page, cursor)
    }
}

/// What a payroll's receipt stands for: every public input, with the messages by their hash.
fn payroll_statement(env: &Env, root: &BytesN<32>, nullifier: &BytesN<32>, payments: &Vec<BytesN<32>>,
    change: &BytesN<32>, memo_hash: &BytesN<32>) -> BytesN<32> {
    let encoded = (root.clone(), nullifier.clone(), payments.clone(), change.clone(), memo_hash.clone()).to_xdr(env);
    env.crypto().keccak256(&encoded).to_bytes()
}
/// Checked when a payroll is prepared and again when it settles.
fn check_payroll(env: &Env, root: &BytesN<32>, nullifier: &BytesN<32>, payments: &Vec<BytesN<32>>, change: &BytesN<32>) {
    let n = payments.len();
    ensure(env, n > 0 && n <= MAX_PEOPLE, Error::BadPeopleCount);
    field_word(env, root);
    field_word(env, nullifier);
    let mut seen = [[0u8; 32]; tree::MAX_LEAVES];
    check_new_commitment(env, change);
    seen[0] = change.to_array();
    for (i, p) in payments.iter().enumerate() {
        check_new_commitment(env, &p);
        let w = p.to_array();
        ensure(env, !seen[..i + 1].contains(&w), Error::DuplicateCommitment);
        seen[i + 1] = w;
    }
    ensure(env, !flag(env, &Key::Spent(nullifier.clone())), Error::AlreadySpent);
    ensure(env, known_root(env, root), Error::UnknownRoot);
}

// Helpers are outside the generated contract impl.
fn combine_statement(env: &Env, root: &BytesN<32>, n0: &BytesN<32>, n1: &BytesN<32>,
    payment: &BytesN<32>, change: &BytesN<32>, memo: &Bytes) -> BytesN<32> {
    use soroban_sdk::xdr::ToXdr;
    let memo_hash = env.crypto().keccak256(memo).to_bytes();
    let encoded = (root.clone(), n0.clone(), n1.clone(), payment.clone(), change.clone(), memo_hash).to_xdr(env);
    env.crypto().keccak256(&encoded).to_bytes()
}
fn check_combine(env: &Env, root: &BytesN<32>, nullifier0: &BytesN<32>, nullifier1: &BytesN<32>,
    payment: &BytesN<32>, change: &BytesN<32>, memo: &Bytes) {
        ensure(&env, memo.len() <= MAX_MEMO, Error::MemoTooLarge);
        field_word(&env, &root);
        field_word(&env, &nullifier0);
        field_word(&env, &nullifier1);
        ensure(&env, nullifier0 != nullifier1, Error::DuplicateInput);
        check_new_commitment(&env, &payment);
        check_new_commitment(&env, &change);
        ensure(&env, payment != change, Error::DuplicateCommitment);
        for n in [&nullifier0, &nullifier1] {
            ensure(&env, !flag(&env, &Key::Spent((*n).clone())), Error::AlreadySpent);
        }
        ensure(&env, known_root(&env, root), Error::UnknownRoot);
}
fn apply_combine(env: Env, nullifier0: BytesN<32>, nullifier1: BytesN<32>,
    payment: BytesN<32>, change: BytesN<32>, memo: Bytes) -> u32 {
        for n in [&nullifier0, &nullifier1] {
            set_flag(&env, &Key::Spent(n.clone()));
        }
        set_flag(&env, &Key::Seen(payment.clone()));
        set_flag(&env, &Key::Seen(change.clone()));
        let (index, new_root) = insert(&env, &[&payment, &change]);
        keep_instance(&env);
        record(&env, Record::Payment(env.ledger().sequence(), index, new_root.clone(), payment.clone(),
            change.clone(), soroban_sdk::vec![&env, nullifier0.clone(), nullifier1.clone()], memo.clone()));
        Combined { nullifier0, nullifier1, payment: payment.clone(), change, index, root: new_root }.publish(&env);
        if !memo.is_empty() {
            PaymentMemo { commitment: payment, memo }.publish(&env);
        }
        index
}

// The direct two-input send, in its own contract impl so that a build without the
// `direct-transfer2` feature (the mainnet build) does not export it at all. The `testnet`
// feature turns it on.
#[cfg(feature = "direct-transfer2")]
#[contractimpl]
impl GloamVault {
    /// The direct two-input send: verify and settle in one transaction. Testnet only: at the
    /// expensive carry boundaries it uses over 95% of the 400M instruction limit, so a mainnet
    /// build leaves it out (build without the `direct-transfer2` feature) and keeps only
    /// `prepare2` and `settle2`.
    #[allow(clippy::too_many_arguments)]
    pub fn transfer2(
        env: Env,
        sender: Address,
        proof_hash: BytesN<32>,
        parts: u32,
        tail: Bytes,
        root: BytesN<32>,
        nullifier0: BytesN<32>,
        nullifier1: BytesN<32>,
        payment: BytesN<32>,
        change: BytesN<32>,
        memo: Bytes,
    ) -> u32 {
        let memo_hash = env.crypto().keccak256(&memo).to_array();
        sender.require_auth_for_args((
            proof_hash.clone(), parts, root.clone(), nullifier0.clone(),
            nullifier1.clone(), payment.clone(), change.clone(), BytesN::from_array(&env, &memo_hash),
        ).into_val(&env));
        ensure(&env, memo.len() <= MAX_MEMO, Error::MemoTooLarge);
        let r = field_word(&env, &root);
        let n0 = field_word(&env, &nullifier0);
        let n1 = field_word(&env, &nullifier1);
        ensure(&env, nullifier0 != nullifier1, Error::DuplicateInput);
        check_new_commitment(&env, &payment);
        check_new_commitment(&env, &change);
        ensure(&env, payment != change, Error::DuplicateCommitment);
        for n in [&nullifier0, &nullifier1] {
            ensure(&env, !flag(&env, &Key::Spent(n.clone())), Error::AlreadySpent);
        }
        ensure(&env, known_root(&env, &root), Error::UnknownRoot);
        let proof = take_proof(&env, &sender, &proof_hash, parts, &tail);
        let verifier: Address = env.storage().instance().get(&Key::CombineVerifier).unwrap();
        let inputs = [r, n0, n1, payment.to_array(), change.to_array(), memo_word_of_hash(memo_hash)];
        require_proof(&env, &verifier, &proof, &inputs);
        for n in [&nullifier0, &nullifier1] {
            set_flag(&env, &Key::Spent(n.clone()));
        }
        set_flag(&env, &Key::Seen(payment.clone()));
        set_flag(&env, &Key::Seen(change.clone()));
        let (index, new_root) = insert(&env, &[&payment, &change]);
        keep_instance(&env);
        record(&env, Record::Payment(env.ledger().sequence(), index, new_root.clone(), payment.clone(),
            change.clone(), soroban_sdk::vec![&env, nullifier0.clone(), nullifier1.clone()], memo.clone()));
        Combined { nullifier0, nullifier1, payment: payment.clone(), change, index, root: new_root }.publish(&env);
        if !memo.is_empty() {
            PaymentMemo { commitment: payment, memo }.publish(&env);
        }
        index
    }
}

#[cfg(test)]
mod combine_tests;
#[cfg(test)]
mod payroll_tests;
