//! The compiled vault (target/wasm32v1-none/release/gloam_vault.wasm) and the compiled circuit
//! verifiers, under Soroban's metered wasm interpreter with the live network limits, on real
//! post-quantum proofs made for this test's addresses (fixtures/vault, written by
//! tools/client/src/fixtures.ts).
//!
//! Build both contracts first (`make build`), then `cargo test --release -p gloam-vault -- --nocapture`.

use gloam_vault::Error as E;
use sha3::{Digest, Keccak256};
use soroban_sdk::testutils::{Address as _, AuthorizedFunction, AuthorizedInvocation, Events, Ledger, MockAuth, MockAuthInvoke};
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::xdr::{ContractCostType, ScErrorType};
use soroban_sdk::{Address, Bytes, BytesN, Env, Error, Event, IntoVal, InvokeError, Symbol, Val, Vec as SVec, U256};

mod verifier {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_pq_verifier.wasm");
}
mod vault {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_vault.wasm");
}

/// The last bytes of a proof travel with the spending call; the rest is staged first.
const TAIL: usize = 120_000;
const PART: usize = 64_000;
const BLOB_PART: usize = 60_000;
const FEE_BPS: u32 = 50;

// ───────────────────────────────────────────────────────────── fixtures

fn root_path(rel: &str) -> String {
    format!("{}/../../{rel}", env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> std::vec::Vec<u8> {
    std::fs::read(root_path(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn keccak(b: &[u8]) -> [u8; 32] {
    Keccak256::digest(b).into()
}

fn scenario() -> serde_json::Value {
    serde_json::from_slice(&read("fixtures/vault/scenario.json")).unwrap()
}

fn word(env: &Env, hex: &str) -> BytesN<32> {
    let b: std::vec::Vec<u8> = (0..32).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
    BytesN::from_array(env, &b.try_into().unwrap())
}

struct Step {
    v: serde_json::Value,
    proof: std::vec::Vec<u8>,
}

impl Step {
    fn load(name: &str) -> Step {
        let s = scenario();
        let v = s["steps"][name].clone();
        let proof = read(&format!("fixtures/vault/{}", v["proof"].as_str().unwrap()));
        Step { v, proof }
    }
    fn w(&self, env: &Env, k: &str) -> BytesN<32> {
        word(env, self.v[k].as_str().unwrap())
    }
    fn amount(&self) -> i128 {
        self.v["amount"].as_str().unwrap().parse().unwrap()
    }
    fn proof(&self, env: &Env) -> Bytes {
        Bytes::from_slice(env, &self.proof)
    }
    /// The payment message a private send's proof was made for (its fifth public input).
    fn memo(&self) -> std::vec::Vec<u8> {
        let h = self.v["memo"].as_str().unwrap();
        (0..h.len() / 2).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap()).collect()
    }
    fn memo_bytes(&self, env: &Env) -> Bytes {
        Bytes::from_slice(env, &self.memo())
    }
}

// ───────────────────────────────────────────────────────────── the world

struct World {
    env: Env,
    vault: vault::Client<'static>,
    id: Address,
    verifiers: vault::Verifiers,
    combine: Address,
    payroll: Address,
    asset: Address,
    other: Address,
    owner: Address,
    treasury: Address,
    alice: Address,
    relayer: Address,
    recipient: Address,
    attacker: Address,
}

fn deploy_verifier(env: &Env, circuit: u32, name: &str) -> Address {
    let id = env.register(verifier::WASM, (circuit,));
    let v = verifier::Client::new(env, &id);
    for (i, part) in read(&format!("fixtures/{name}.pqc")).chunks(BLOB_PART).enumerate() {
        v.load(&(i as u32), &Bytes::from_slice(env, part));
    }
    assert!(v.ready());
    id
}

fn limit(asset: &Address, per_deposit: i128, total: i128) -> vault::Limit {
    vault::Limit { asset: asset.clone(), per_deposit, total }
}

/// Everything is created in a fixed order, so the test environment gives the same addresses
/// every run (the fixtures' proofs are made for them).
fn world() -> World {
    world_with(1_000_000, 10_000_000)
}

fn world_with(per_deposit: i128, total: i128) -> World {
    let env = Env::default();
    let verifiers = vault::Verifiers {
        shield: deploy_verifier(&env, 1, "shield"),
        transfer: deploy_verifier(&env, 5, "transfer_memo"),
        unshield: deploy_verifier(&env, 3, "unshield"),
    };
    let issuer_admin = Address::generate(&env);
    let asset = env.register_stellar_asset_contract_v2(issuer_admin.clone()).address();
    let other = env.register_stellar_asset_contract_v2(issuer_admin).address();
    let [owner, treasury, alice, relayer, recipient, attacker] = core::array::from_fn(|_| Address::generate(&env));
    env.mock_all_auths();
    let limits = SVec::from_array(&env, [limit(&asset, per_deposit, total), limit(&other, per_deposit, total)]);
    // the two-input send's verifier (circuit 6), made after everything the fixtures' proofs name
    let combine = deploy_verifier(&env, 6, "transfer2");
    let payroll = deploy_verifier(&env, 7, "payroll");
    // Building the vault costs about 5M instructions and 1.5 MB (it asks five verifiers for
    // their circuit), but the test host's own bookkeeping of those five blobs passes its 40 MB.
    // Lift the budget for that one call; everything after it runs under the network's limits.
    env.cost_estimate().budget().reset_unlimited();
    let id = env.register(vault::WASM, (owner.clone(), verifiers.clone(), FEE_BPS, treasury.clone(), limits, combine.clone(), payroll.clone()));
    let built = env.cost_estimate().budget();
    assert!(built.cpu_instruction_cost() < 20_000_000 && built.memory_bytes_cost() < 10_000_000);
    env.cost_estimate().budget().reset_limits(400_000_000, 41_943_040);
    for a in [&asset, &other] {
        StellarAssetClient::new(&env, a).mint(&alice, &1_000_000);
    }
    let vault = vault::Client::new(&env, &id);
    // SAFETY of 'static: the client only holds a clone of env and the address
    let vault: vault::Client<'static> = unsafe { core::mem::transmute(vault) };
    let w = World { env, vault, id, verifiers, combine, payroll, asset, other, owner, treasury, alice, relayer, recipient, attacker };
    w.env.ledger().set_timestamp(1_766_000_000);
    w
}

fn strkey(a: &Address) -> String {
    a.to_string().to_string()
}

/// Writes the addresses the proofs must be made for (step one of regenerating the fixtures).
#[test]
#[ignore]
fn write_setup() {
    let w = world();
    let s = serde_json::json!({
        "asset": strkey(&w.asset),
        "recipient": strkey(&w.recipient),
    });
    std::fs::create_dir_all(root_path("fixtures/vault")).unwrap();
    std::fs::write(root_path("fixtures/vault/setup.json"), serde_json::to_string_pretty(&s).unwrap() + "\n").unwrap();
}

#[test]
fn fixtures_are_for_this_world() {
    let w = world();
    let s = scenario();
    assert_eq!(s["setup"]["asset"].as_str().unwrap(), strkey(&w.asset));
    assert_eq!(s["setup"]["recipient"].as_str().unwrap(), strkey(&w.recipient));
}

impl World {
    fn token(&self, a: &Address) -> TokenClient<'_> {
        TokenClient::new(&self.env, a)
    }

    fn bal(&self, who: &Address) -> i128 {
        self.token(&self.asset).balance(who)
    }

    fn shield(&self, step: &str) -> u32 {
        let s = Step::load(step);
        self.vault.shield(&self.alice, &self.asset, &s.amount(), &s.w(&self.env, "commitment"), &s.proof(&self.env))
    }

    /// Stage all but the last `TAIL` bytes of `proof` for `sender`; returns (hash, parts, tail).
    fn stage(&self, sender: &Address, proof: &[u8]) -> (BytesN<32>, u32, Bytes) {
        let hash = BytesN::from_array(&self.env, &keccak(proof));
        let head = &proof[..proof.len().saturating_sub(TAIL)];
        let mut parts = 0;
        for (i, chunk) in head.chunks(PART).enumerate() {
            self.vault.stage(sender, &hash, &(i as u32), &Bytes::from_slice(&self.env, chunk));
            parts += 1;
        }
        (hash, parts, Bytes::from_slice(&self.env, &proof[head.len()..]))
    }

    /// A private send with the message its proof was made for.
    fn try_transfer(&self, sender: &Address, s: &Step) -> Result<u32, u32> {
        self.try_transfer_with(sender, s, &s.memo())
    }

    fn try_transfer_with(&self, sender: &Address, s: &Step, memo: &[u8]) -> Result<u32, u32> {
        let (hash, parts, tail) = self.stage(sender, &s.proof);
        let e = &self.env;
        code(self.vault.try_transfer(
            sender,
            &hash,
            &parts,
            &tail,
            &s.w(e, "root"),
            &s.w(e, "nullifier"),
            &s.w(e, "payment"),
            &s.w(e, "change"),
            &Bytes::from_slice(e, memo),
        ))
    }

    fn try_unshield(&self, sender: &Address, s: &Step, asset: &Address, to: &Address, amount: i128) -> Result<i128, u32> {
        let (hash, parts, tail) = self.stage(sender, &s.proof);
        let e = &self.env;
        code(self.vault.try_unshield(sender, &hash, &parts, &tail, &s.w(e, "root"), &s.w(e, "nullifier"), asset, to, &amount))
    }

    fn try_shield(&self, asset: &Address, amount: i128, commitment: &BytesN<32>, proof: &Bytes) -> Result<u32, u32> {
        code(self.vault.try_shield(&self.alice, asset, &amount, commitment, proof))
    }

    /// The vault's tokens always cover every note plus the fees owed.
    fn assert_backed(&self) {
        for a in [&self.asset, &self.other] {
            let s = self.vault.asset(a);
            assert_eq!(self.token(a).balance(&self.id), s.deposited + s.fees_owed);
        }
    }
}

/// A call's contract error code, or its result.
fn code<T, C: core::fmt::Debug>(r: Result<Result<T, C>, Result<Error, InvokeError>>) -> Result<T, u32> {
    match r {
        Ok(Ok(v)) => Ok(v),
        Err(Ok(e)) if e.is_type(ScErrorType::Contract) => Err(e.get_code()),
        Err(Ok(e)) => panic!("not a contract error: {e:?}"),
        Err(Err(e)) => panic!("invoke error: {e:?}"),
        Ok(Err(e)) => panic!("conversion error: {e:?}"),
    }
}

/// The call failed for any reason (an auth failure surfaces as a host error).
fn failed<T, U>(r: Result<T, U>) -> bool {
    r.is_err()
}

fn report(env: &Env, label: &str) -> i64 {
    let r = env.cost_estimate().resources();
    let fee = env.cost_estimate().fee();
    let b = env.cost_estimate().budget();
    let poseidon = b.tracker(ContractCostType::Bn254FrMul);
    println!(
        "{label:<44} cpu {:>11} ({:>5.1}% of 400M)  mem {:>10}  entries r{:>3} w{:>3}  write-bytes {:>6}  events {:>5} B  fee est {:>9} stroops (mainnet rates)  [fr-mul {}]",
        r.instructions,
        r.instructions as f64 / 4e6,
        r.mem_bytes,
        r.memory_read_entries,
        r.write_entries,
        r.write_bytes,
        r.contract_events_size_bytes,
        fee.total,
        poseidon.iterations,
    );
    r.instructions
}

// ───────────────────────────────────────────────────────────── the flow

#[test]
fn shield_send_cash_out_with_costs() {
    let w = world();
    let e = &w.env;
    let s = scenario();
    let roots = &s["roots"];
    assert_eq!(w.vault.root(), BytesN::from_array(e, &gloam_vault::poseidon_consts::ZEROS[20]));
    assert!(w.vault.is_known_root(&w.vault.root()));

    // deposits
    let before = w.bal(&w.alice);
    assert_eq!(w.shield("shield_a"), 0);
    let events = e.events().all().filter_by_contract(&w.id);
    let cpu = report(e, &format!("shield (proof {} B, one transaction)", Step::load("shield_a").proof.len()));
    assert!(cpu < 400_000_000);
    let a = Step::load("shield_a");
    let ev = gloam_vault::Shielded {
        commitment: a.w(e, "commitment"),
        asset: w.asset.clone(),
        amount: 1000,
        index: 0,
        from: w.alice.clone(),
        root: word(e, roots["after_a"].as_str().unwrap()),
    };
    assert_eq!(events.events(), &[ev.to_xdr(e, &w.id)]);
    assert_eq!(w.vault.root(), word(e, roots["after_a"].as_str().unwrap()));
    assert_eq!(w.shield("shield_b"), 1);
    assert_eq!(w.vault.root(), word(e, roots["after_b"].as_str().unwrap()));
    assert_eq!(w.bal(&w.alice), before - 1500);
    assert_eq!(w.vault.asset(&w.asset).deposited, 1500);
    w.assert_backed();

    // a private send, proven against the root before B (still known), with a payment message
    let t = Step::load("transfer");
    assert!(w.vault.is_known_root(&t.w(e, "root")));
    let (hash, parts, tail) = w.stage(&w.relayer, &t.proof);
    report(e, &format!("stage part 0 ({} B)", t.proof.len() - TAIL));
    assert_eq!(parts, 1);
    assert!(w.vault.is_staged(&w.relayer, &hash, &0));
    let memo = t.memo_bytes(e);
    assert_eq!(t.memo(), [7u8; 512]);
    let index = w.vault.transfer(
        &w.relayer,
        &hash,
        &parts,
        &tail,
        &t.w(e, "root"),
        &t.w(e, "nullifier"),
        &t.w(e, "payment"),
        &t.w(e, "change"),
        &memo,
    );
    let events = e.events().all().filter_by_contract(&w.id);
    let auths = e.auths();
    let cpu = report(e, &format!("transfer (tail {} B, two notes in, memo 512 B)", TAIL));
    assert!(cpu < 400_000_000);
    assert_eq!(index, 2);
    assert_eq!(w.vault.root(), word(e, roots["after_transfer"].as_str().unwrap()));
    assert!(w.vault.is_spent(&t.w(e, "nullifier")));
    assert!(!w.vault.is_staged(&w.relayer, &hash, &0));
    let sent = gloam_vault::Transferred {
        nullifier: t.w(e, "nullifier"),
        payment: t.w(e, "payment"),
        change: t.w(e, "change"),
        index: 2,
        root: word(e, roots["after_transfer"].as_str().unwrap()),
    };
    let note = gloam_vault::PaymentMemo { commitment: t.w(e, "payment"), memo: memo.clone() };
    assert_eq!(events.events(), &[sent.to_xdr(e, &w.id), note.to_xdr(e, &w.id)]);
    // the relayer's authorization covers exactly the proof and its public values
    let auth_args: SVec<Val> = (
        hash.clone(),
        1u32,
        t.w(e, "root"),
        t.w(e, "nullifier"),
        t.w(e, "payment"),
        t.w(e, "change"),
        BytesN::from_array(e, &keccak(&[7u8; 512])),
    )
        .into_val(e);
    assert_eq!(
        auths,
        std::vec![(
            w.relayer.clone(),
            AuthorizedInvocation {
                function: AuthorizedFunction::Contract((w.id.clone(), Symbol::new(e, "transfer"), auth_args)),
                sub_invocations: std::vec![],
            }
        )]
    );
    assert_eq!(w.vault.asset(&w.asset).deposited, 1500);
    w.assert_backed();

    // cash out the 600 payment note: 0.5% stays as the fee
    let u = Step::load("unshield");
    let paid = w.try_unshield(&w.relayer, &u, &w.asset, &w.recipient, 600).unwrap();
    let events = e.events().all().filter_by_contract(&w.id);
    let cpu = report(e, "unshield (tail 120,000 B)");
    assert!(cpu < 400_000_000);
    assert_eq!(paid, 597);
    assert_eq!(w.bal(&w.recipient), 597);
    let st = w.vault.asset(&w.asset);
    assert_eq!((st.deposited, st.fees_owed), (900, 3));
    let out = gloam_vault::Unshielded {
        nullifier: u.w(e, "nullifier"),
        asset: w.asset.clone(),
        to: w.recipient.clone(),
        amount: 600,
        fee: 3,
    };
    assert_eq!(events.events(), &[out.to_xdr(e, &w.id)]);
    w.assert_backed();

    // anyone can send the fees on, only to the fee recipient
    assert_eq!(code(w.vault.try_collect_fees(&w.asset)), Ok(3));
    report(e, "collect_fees");
    assert_eq!(w.bal(&w.treasury), 3);
    assert_eq!(code(w.vault.try_collect_fees(&w.asset)), Err(E::NothingToCollect as u32));
    w.assert_backed();
}

/// Cost of staging and finishing with the proof cut differently: fewer, larger staged parts
/// make the finishing transaction smaller.
#[test]
fn stage_sizes() {
    let w = world();
    let e = &w.env;
    w.shield("shield_a");
    w.shield("shield_b");
    let t = Step::load("transfer");
    let hash = BytesN::from_array(e, &keccak(&t.proof));
    // two staged parts of 64,000 bytes, a 24,672-byte tail
    for (i, chunk) in t.proof[..128_000].chunks(PART).enumerate() {
        w.vault.stage(&w.relayer, &hash, &(i as u32), &Bytes::from_slice(e, chunk));
        report(e, &format!("stage part {i} (64,000 B)"));
    }
    w.vault.transfer(
        &w.relayer,
        &hash,
        &2,
        &Bytes::from_slice(e, &t.proof[128_000..]),
        &t.w(e, "root"),
        &t.w(e, "nullifier"),
        &t.w(e, "payment"),
        &t.w(e, "change"),
        &t.memo_bytes(e),
    );
    let cpu = report(e, &format!("transfer (2 parts staged, tail {} B)", t.proof.len() - 128_000));
    assert!(cpu < 400_000_000);
}

// ───────────────────────────────────────────────────────────── spending rules

#[test]
fn double_spend_is_refused() {
    let w = world();
    let e = &w.env;
    w.shield("shield_a");
    w.shield("shield_b");
    let t = Step::load("transfer");
    w.try_transfer(&w.relayer, &t).unwrap();
    // the same note into other notes, and cashed out, at older roots
    assert_eq!(w.try_transfer(&w.relayer, &Step::load("transfer_again")), Err(E::AlreadySpent as u32));
    assert_eq!(
        w.try_unshield(&w.relayer, &Step::load("unshield_a"), &w.asset, &w.recipient, 1000),
        Err(E::AlreadySpent as u32)
    );
    // the same transaction again (its outputs already exist)
    assert_eq!(w.try_transfer(&w.relayer, &t), Err(E::DuplicateCommitment as u32));
    // a cash out twice
    let u = Step::load("unshield");
    w.try_unshield(&w.relayer, &u, &w.asset, &w.recipient, 600).unwrap();
    assert_eq!(w.try_unshield(&w.attacker, &u, &w.asset, &w.recipient, 600), Err(E::AlreadySpent as u32));
    assert_eq!(w.bal(&w.recipient), 597);
    let _ = e;
    w.assert_backed();
}

#[test]
fn a_cash_out_to_the_vault_itself_is_refused() {
    let w = world();
    w.shield("shield_a");
    w.shield("shield_b");
    let vault = w.vault.address.clone();
    assert_eq!(w.try_unshield(&w.relayer, &Step::load("unshield_a"), &w.asset, &vault, 1000), Err(E::BadRecipient as u32));
    // The note is untouched: it goes where its proof says.
    assert_eq!(w.try_unshield(&w.relayer, &Step::load("unshield_a"), &w.asset, &w.recipient, 1000), Ok(995));
    w.assert_backed();
}

#[test]
fn cash_out_spends_the_note_for_good() {
    let w = world();
    w.shield("shield_a");
    w.shield("shield_b");
    // A cashed out first, then the private send of A is refused
    assert_eq!(w.try_unshield(&w.relayer, &Step::load("unshield_a"), &w.asset, &w.recipient, 1000), Ok(995));
    assert_eq!(w.try_transfer(&w.relayer, &Step::load("transfer")), Err(E::AlreadySpent as u32));
    w.assert_backed();
}

#[test]
fn unknown_roots_are_refused() {
    let w = world();
    let e = &w.env;
    w.shield("shield_a");
    w.shield("shield_b");
    // a valid proof of a real note, under a root the vault never had
    let fake = Step::load("transfer_unknown_root");
    assert!(!w.vault.is_known_root(&fake.w(e, "root")));
    assert_eq!(w.try_transfer(&w.relayer, &fake), Err(E::UnknownRoot as u32));
    // a root word at or above the field order
    let t = Step::load("transfer");
    let (hash, parts, tail) = w.stage(&w.relayer, &t.proof);
    let big = BytesN::from_array(e, &[0xff; 32]);
    let r = w.vault.try_transfer(&w.relayer, &hash, &parts, &tail, &big, &t.w(e, "nullifier"), &t.w(e, "payment"), &t.w(e, "change"), &Bytes::new(e));
    assert_eq!(code(r), Err(E::NotAFieldElement as u32));
    // a cash out under an unknown root
    let u = Step::load("unshield");
    assert_eq!(w.try_unshield(&w.relayer, &u, &w.asset, &w.recipient, 600), Err(E::UnknownRoot as u32));
}

#[test]
fn wrong_asset_is_refused() {
    let w = world();
    let e = &w.env;
    let a = Step::load("shield_a");
    // the proof says the note holds `asset`; depositing `other` under it fails
    assert_eq!(w.try_shield(&w.other, 1000, &a.w(e, "commitment"), &a.proof(e)), Err(E::InvalidProof as u32));
    w.shield("shield_a");
    w.shield("shield_b");
    w.try_transfer(&w.relayer, &Step::load("transfer")).unwrap();
    // a cash out of the note as the other asset (the proof is checked before the balance)
    let u = Step::load("unshield");
    assert_eq!(w.try_unshield(&w.relayer, &u, &w.other, &w.recipient, 600), Err(E::InvalidProof as u32));
    assert_eq!(w.token(&w.other).balance(&w.recipient), 0);
    w.assert_backed();
}

#[test]
fn a_proof_for_other_inputs_is_refused() {
    let w = world();
    let e = &w.env;
    let a = Step::load("shield_a");
    let b = Step::load("shield_b");
    // shield: another amount, another note
    assert_eq!(w.try_shield(&w.asset, 999, &a.w(e, "commitment"), &a.proof(e)), Err(E::InvalidProof as u32));
    assert_eq!(w.try_shield(&w.asset, 1001, &a.w(e, "commitment"), &a.proof(e)), Err(E::InvalidProof as u32));
    assert_eq!(w.try_shield(&w.asset, 1000, &b.w(e, "commitment"), &a.proof(e)), Err(E::InvalidProof as u32));
    assert_eq!(w.try_shield(&w.asset, 500, &b.w(e, "commitment"), &a.proof(e)), Err(E::InvalidProof as u32));
    w.shield("shield_a");
    w.shield("shield_b");

    // transfer: outputs swapped, another nullifier, another known root
    let t = Step::load("transfer");
    let call_with = |root: &BytesN<32>, n: &BytesN<32>, p: &BytesN<32>, c: &BytesN<32>, memo: &Bytes| {
        let (hash, parts, tail) = w.stage(&w.relayer, &t.proof);
        code(w.vault.try_transfer(&w.relayer, &hash, &parts, &tail, root, n, p, c, memo))
    };
    let call = |root: &BytesN<32>, n: &BytesN<32>, p: &BytesN<32>, c: &BytesN<32>| call_with(root, n, p, c, &t.memo_bytes(e));
    let (root, n, p, c) = (t.w(e, "root"), t.w(e, "nullifier"), t.w(e, "payment"), t.w(e, "change"));
    assert_eq!(call(&root, &n, &c, &p), Err(E::InvalidProof as u32));
    assert_eq!(call(&root, &Step::load("transfer_unknown_root").w(e, "nullifier"), &p, &c), Err(E::InvalidProof as u32));
    assert_eq!(call(&w.vault.root(), &n, &p, &c), Err(E::InvalidProof as u32));
    let other_note = Step::load("transfer_again").w(e, "payment");
    assert_eq!(call(&root, &n, &p, &other_note), Err(E::InvalidProof as u32));
    // another payment message: none, one byte changed, one byte more
    let mut other = t.memo();
    assert_eq!(call_with(&root, &n, &p, &c, &Bytes::new(e)), Err(E::InvalidProof as u32));
    other[100] ^= 1;
    assert_eq!(call_with(&root, &n, &p, &c, &Bytes::from_slice(e, &other)), Err(E::InvalidProof as u32));
    other[100] ^= 1;
    other.push(7);
    assert_eq!(call_with(&root, &n, &p, &c, &Bytes::from_slice(e, &other)), Err(E::InvalidProof as u32));
    // and the right inputs still pass
    assert_eq!(call(&root, &n, &p, &c), Ok(2));

    // cash out: another recipient, amount, root
    let u = Step::load("unshield");
    assert_eq!(w.try_unshield(&w.relayer, &u, &w.asset, &w.attacker, 600), Err(E::InvalidProof as u32));
    assert_eq!(w.try_unshield(&w.relayer, &u, &w.asset, &w.relayer, 600), Err(E::InvalidProof as u32));
    assert_eq!(w.try_unshield(&w.relayer, &u, &w.asset, &w.recipient, 599), Err(E::InvalidProof as u32));
    assert_eq!(w.try_unshield(&w.relayer, &u, &w.asset, &w.recipient, 601), Err(E::InvalidProof as u32));
    let (hash, parts, tail) = w.stage(&w.relayer, &u.proof);
    let r = w.vault.try_unshield(&w.relayer, &hash, &parts, &tail, &root, &u.w(e, "nullifier"), &w.asset, &w.recipient, &600);
    assert_eq!(code(r), Err(E::InvalidProof as u32));
    assert_eq!(w.bal(&w.attacker), 0);
    assert_eq!(w.try_unshield(&w.relayer, &u, &w.asset, &w.recipient, 600), Ok(597));
    w.assert_backed();
}

#[test]
fn malformed_calls_are_refused() {
    let w = world();
    let e = &w.env;
    let a = Step::load("shield_a");
    let c = a.w(e, "commitment");
    let p = a.proof(e);
    assert_eq!(w.try_shield(&w.asset, 0, &c, &p), Err(E::InvalidAmount as u32));
    assert_eq!(w.try_shield(&w.asset, -1000, &c, &p), Err(E::InvalidAmount as u32));
    assert_eq!(w.try_shield(&w.asset, 1000, &BytesN::from_array(e, &[0; 32]), &p), Err(E::ZeroCommitment as u32));
    assert_eq!(w.try_shield(&w.asset, 1000, &BytesN::from_array(e, &[0xff; 32]), &p), Err(E::NotAFieldElement as u32));
    w.shield("shield_a");
    assert_eq!(w.try_shield(&w.asset, 1000, &c, &p), Err(E::DuplicateCommitment as u32));
    w.shield("shield_b");

    // staging limits
    let h = BytesN::from_array(e, &[1; 32]);
    assert_eq!(code(w.vault.try_stage(&w.relayer, &h, &4, &Bytes::from_slice(e, &[1]))), Err(E::TooManyParts as u32));
    assert_eq!(code(w.vault.try_stage(&w.relayer, &h, &0, &Bytes::new(e))), Err(E::BadPart as u32));
    assert_eq!(code(w.vault.try_stage(&w.relayer, &h, &0, &Bytes::from_slice(e, &[0; 64_001]))), Err(E::BadPart as u32));

    // transfer: same note twice, memo too long, too many parts, a tail that does not match the hash
    let t = Step::load("transfer");
    let (root, n, pay, chg) = (t.w(e, "root"), t.w(e, "nullifier"), t.w(e, "payment"), t.w(e, "change"));
    let (hash, parts, tail) = w.stage(&w.relayer, &t.proof);
    let call = |parts: u32, tail: &Bytes, p: &BytesN<32>, c: &BytesN<32>, memo: &Bytes| {
        code(w.vault.try_transfer(&w.relayer, &hash, &parts, tail, &root, &n, p, c, memo))
    };
    let memo = t.memo_bytes(e);
    assert_eq!(call(parts, &tail, &pay, &pay, &memo), Err(E::DuplicateCommitment as u32));
    assert_eq!(call(parts, &tail, &pay, &chg, &Bytes::from_slice(e, &[0; 8_193])), Err(E::MemoTooLarge as u32));
    assert_eq!(call(5, &tail, &pay, &chg, &memo), Err(E::TooManyParts as u32));
    assert_eq!(call(2, &tail, &pay, &chg, &memo), Err(E::PartMissing as u32));
    let mut bad = tail.clone();
    bad.set(10, bad.get(10).unwrap() ^ 1);
    assert_eq!(call(parts, &bad, &pay, &chg, &memo), Err(E::ProofHashMismatch as u32));
    // a failed call keeps the staged parts; the right call goes through
    assert!(w.vault.is_staged(&w.relayer, &hash, &0));
    assert_eq!(call(parts, &tail, &pay, &chg, &memo), Ok(2));

    // cash out of 0 or less
    let u = Step::load("unshield");
    assert_eq!(w.try_unshield(&w.relayer, &u, &w.asset, &w.recipient, 0), Err(E::InvalidAmount as u32));
}

// ───────────────────────────────────────────────────────────── staged proofs

#[test]
fn staged_proofs_cannot_be_hijacked_or_replayed() {
    let w = world();
    let e = &w.env;
    w.shield("shield_a");
    w.shield("shield_b");
    let t = Step::load("transfer");
    let (root, n, pay, chg) = (t.w(e, "root"), t.w(e, "nullifier"), t.w(e, "payment"), t.w(e, "change"));
    let (hash, parts, tail) = w.stage(&w.relayer, &t.proof);
    let finish = |sender: &Address, parts: u32, tail: &Bytes| {
        code(w.vault.try_transfer(sender, &hash, &parts, tail, &root, &n, &pay, &chg, &t.memo_bytes(e)))
    };

    // another sender cannot use the relayer's staged part: parts are keyed by sender
    assert_eq!(finish(&w.attacker, parts, &tail), Err(E::PartMissing as u32));

    // nor write to the relayer's slots without the relayer's signature
    let junk = Bytes::from_slice(e, &[9u8; 100]);
    let stage_args: SVec<Val> = (hash.clone(), 0u32, BytesN::from_array(e, &keccak(&[9u8; 100]))).into_val(e);
    let invoke = MockAuthInvoke { contract: &w.id, fn_name: "stage", args: stage_args, sub_invokes: &[] };
    let a = MockAuth { address: &w.attacker, invoke: &invoke };
    assert!(failed(w.vault.mock_auths(&[a]).try_stage(&w.relayer, &hash, &0, &junk)));
    assert!(w.vault.is_staged(&w.relayer, &hash, &0));

    // its own slots under the same hash with other bytes: the joined proof no longer hashes right
    e.mock_all_auths();
    w.vault.stage(&w.attacker, &hash, &0, &junk);
    assert_eq!(finish(&w.attacker, parts, &tail), Err(E::ProofHashMismatch as u32));

    // the relayer's signature for one set of inputs does not cover another
    let other_memo = (hash.clone(), parts, root.clone(), n.clone(), pay.clone(), chg.clone(), BytesN::from_array(e, &keccak(b"hi")));
    let signed = MockAuth {
        address: &w.relayer,
        invoke: &MockAuthInvoke { contract: &w.id, fn_name: "transfer", args: other_memo.into_val(e), sub_invokes: &[] },
    };
    let r = w.vault.mock_auths(&[signed]).try_transfer(&w.relayer, &hash, &parts, &tail, &root, &n, &pay, &chg, &Bytes::from_slice(e, b"bye"));
    assert!(failed(r));
    e.mock_all_auths();

    // the relayer finishes; its staged part is gone
    assert_eq!(finish(&w.relayer, parts, &tail), Ok(2));
    assert!(!w.vault.is_staged(&w.relayer, &hash, &0));
    // replay of the same call: its notes exist (checked before the staged parts are even read)
    assert_eq!(finish(&w.relayer, parts, &tail), Err(E::DuplicateCommitment as u32));
    // replay after staging the proof again, by anyone: the note is spent
    assert_eq!(w.try_transfer(&w.attacker, &t), Err(E::DuplicateCommitment as u32));
    w.assert_backed();
}

/// A proof copied from the network and finished by someone else does only what the prover
/// asked for: the outputs and the recipient are inside the proof.
#[test]
fn a_copied_cash_out_still_pays_the_proven_recipient() {
    let w = world();
    w.shield("shield_a");
    w.shield("shield_b");
    w.try_transfer(&w.relayer, &Step::load("transfer")).unwrap();
    let u = Step::load("unshield");
    // the relayer staged it; the attacker copies the bytes and finishes first
    w.stage(&w.relayer, &u.proof);
    assert_eq!(w.try_unshield(&w.attacker, &u, &w.asset, &w.attacker, 600), Err(E::InvalidProof as u32));
    assert_eq!(w.try_unshield(&w.attacker, &u, &w.asset, &w.recipient, 600), Ok(597));
    assert_eq!(w.bal(&w.recipient), 597);
    assert_eq!(w.bal(&w.attacker), 0);
    w.assert_backed();
}

// ───────────────────────────────────────────────────────────── limits and the owner

#[test]
fn deposit_limits() {
    let w = world();
    let e = &w.env;
    let a = Step::load("shield_a");
    let b = Step::load("shield_b");
    let unlisted = e.register_stellar_asset_contract_v2(w.owner.clone()).address();
    // an asset the owner never listed takes nothing
    assert_eq!(w.try_shield(&unlisted, 1000, &a.w(e, "commitment"), &a.proof(e)), Err(E::OverDepositLimit as u32));
    // per deposit
    w.vault.lower_deposit_limit(&w.asset, &999, &10_000_000);
    assert_eq!(w.try_shield(&w.asset, 1000, &a.w(e, "commitment"), &a.proof(e)), Err(E::OverDepositLimit as u32));
    // the total
    w.vault.lower_deposit_limit(&w.asset, &999, &1_200);
    assert_eq!(w.try_shield(&w.asset, 500, &b.w(e, "commitment"), &b.proof(e)), Ok(0));
    w.vault.lower_deposit_limit(&w.asset, &999, &999);
    assert_eq!(code(w.vault.try_lower_deposit_limit(&w.asset, &1_000, &999)), Err(E::LimitNotLower as u32));
    assert_eq!(code(w.vault.try_lower_deposit_limit(&w.asset, &999, &1_000)), Err(E::LimitNotLower as u32));
    assert_eq!(code(w.vault.try_lower_deposit_limit(&w.asset, &-1, &0)), Err(E::BadLimit as u32));
    // closed: deposits stop, nothing else does
    w.vault.lower_deposit_limit(&w.asset, &0, &0);
    let st = w.vault.asset(&w.asset);
    assert_eq!((st.per_deposit, st.total, st.deposited), (0, 0, 500));
    assert_eq!(w.try_shield(&w.asset, 1000, &a.w(e, "commitment"), &a.proof(e)), Err(E::OverDepositLimit as u32));
    // raising it back takes the 3-day notice
    let change = vault::Change::DepositLimit(w.asset.clone(), 1_000, 2_000);
    w.vault.queue_change(&change);
    e.ledger().set_timestamp(e.ledger().timestamp() + gloam_vault::CHANGE_DELAY);
    w.vault.execute_change(&change);
    assert_eq!(w.try_shield(&w.asset, 1000, &a.w(e, "commitment"), &a.proof(e)), Ok(1));
    assert_eq!(w.vault.asset(&w.asset).deposited, 1_500);
    // at the total: 501 more is over it (refused before any proof is checked), 500 is not
    let fresh = Step::load("transfer_again").w(e, "payment");
    assert_eq!(w.try_shield(&w.asset, 501, &fresh, &a.proof(e)), Err(E::OverDepositLimit as u32));
    assert_eq!(w.try_shield(&w.asset, 500, &fresh, &a.proof(e)), Err(E::InvalidProof as u32));
    w.assert_backed();
}

/// The mainnet config's "none": the largest amount an i128 holds, for one deposit and in all.
#[test]
fn no_deposit_limit() {
    let w = world_with(i128::MAX, i128::MAX);
    let e = &w.env;
    let a = Step::load("shield_a");
    let b = Step::load("shield_b");
    assert_eq!(w.try_shield(&w.asset, 1000, &a.w(e, "commitment"), &a.proof(e)), Ok(0));
    assert_eq!(w.try_shield(&w.asset, 500, &b.w(e, "commitment"), &b.proof(e)), Ok(1));
    assert_eq!(w.vault.asset(&w.asset).deposited, 1_500);
    // the running total can't wrap around: past the largest i128 a deposit is refused
    let fresh = Step::load("transfer_again").w(e, "payment");
    assert_eq!(w.try_shield(&w.asset, i128::MAX, &fresh, &a.proof(e)), Err(E::OverDepositLimit as u32));
    // anything under it gets as far as its proof
    assert_eq!(w.try_shield(&w.asset, 1_000_000_000_000_000, &fresh, &a.proof(e)), Err(E::InvalidProof as u32));
    // the owner can still close deposits at once
    w.vault.lower_deposit_limit(&w.asset, &0, &0);
    assert_eq!(w.try_shield(&w.asset, 1, &fresh, &a.proof(e)), Err(E::OverDepositLimit as u32));
    w.assert_backed();
}

#[test]
fn rule_changes_wait_three_days_and_never_move_funds() {
    let w = world();
    let e = &w.env;
    w.shield("shield_a");
    w.shield("shield_b");
    let held = w.bal(&w.id);
    let t0 = e.ledger().timestamp();

    // a fee change: queue, too early, on time, once
    let fee = vault::Change::WithdrawFee(100, w.owner.clone());
    let (id, eta) = w.vault.queue_change(&fee);
    assert_eq!(eta, t0 + gloam_vault::CHANGE_DELAY);
    assert_eq!(w.vault.change_eta(&fee), (id.clone(), eta));
    assert_eq!(code(w.vault.try_queue_change(&fee)), Err(E::ChangeAlreadyQueued as u32));
    assert_eq!(code(w.vault.try_execute_change(&fee)), Err(E::ChangeNotReady as u32));
    e.ledger().set_timestamp(eta - 1);
    assert_eq!(code(w.vault.try_execute_change(&fee)), Err(E::ChangeNotReady as u32));
    assert_eq!(w.vault.fee().bps, FEE_BPS);
    e.ledger().set_timestamp(eta);
    w.vault.execute_change(&fee);
    assert_eq!(w.vault.fee(), vault::Fee { bps: 100, recipient: w.owner.clone() });
    assert_eq!(code(w.vault.try_execute_change(&fee)), Err(E::ChangeNotQueued as u32));

    // capped at 1%, even through the notice
    assert_eq!(code(w.vault.try_queue_change(&vault::Change::WithdrawFee(101, w.owner.clone()))), Err(E::FeeTooHigh as u32));

    // lowering is instant; raising through `lower` is refused
    w.vault.lower_withdraw_fee(&20);
    assert_eq!(code(w.vault.try_lower_withdraw_fee(&21)), Err(E::FeeNotLower as u32));

    // a change left too long expires, and can be queued again
    let raise = vault::Change::DepositLimit(w.asset.clone(), 2_000_000, 20_000_000);
    let (_, eta) = w.vault.queue_change(&raise);
    e.ledger().set_timestamp(eta + gloam_vault::CHANGE_GRACE + 1);
    assert_eq!(code(w.vault.try_execute_change(&raise)), Err(E::ChangeExpired as u32));
    let (_, eta) = w.vault.queue_change(&raise);
    // cancelled changes cannot run
    w.vault.cancel_change(&raise);
    e.ledger().set_timestamp(eta);
    assert_eq!(code(w.vault.try_execute_change(&raise)), Err(E::ChangeNotQueued as u32));
    assert_eq!(code(w.vault.try_cancel_change(&raise)), Err(E::ChangeNotQueued as u32));

    // only the owner can touch the rules
    e.set_auths(&[]);
    assert!(failed(w.vault.try_queue_change(&raise)));
    assert!(failed(w.vault.try_lower_deposit_limit(&w.asset, &0, &0)));
    assert!(failed(w.vault.try_lower_withdraw_fee(&0)));
    let attacker_only = MockAuth {
        address: &w.attacker,
        invoke: &MockAuthInvoke { contract: &w.id, fn_name: "queue_change", args: (raise.clone(),).into_val(e), sub_invokes: &[] },
    };
    assert!(failed(w.vault.mock_auths(&[attacker_only]).try_queue_change(&raise)));
    e.mock_all_auths();

    assert_eq!(w.vault.owner(), w.owner);

    // whatever the owner did, every note's money is still in the vault
    assert_eq!(w.bal(&w.id), held);
    let st = w.vault.asset(&w.asset);
    assert_eq!((st.deposited, st.fees_owed), (1_500, 0));
    // and the verifiers are the ones it was deployed with
    assert_eq!(w.vault.verifiers(), w.verifiers);
    w.assert_backed();
}

/// The vault's whole interface. Nothing in it moves a deposit except a proven cash out, and
/// nothing changes the verifiers, the code or the timelock.
#[test]
fn interface_has_no_admin_withdraw_upgrade_owner_or_verifier_setter() {
    use soroban_sdk::xdr::{Limited, Limits, ReadXdr, ScSpecEntry};
    let mut r = Limited::new(gloam_vault_spec(), Limits::none());
    let spec: std::vec::Vec<_> = ScSpecEntry::read_xdr_iter(&mut r).collect();
    let spec = spec.into_iter();
    let mut fns: std::vec::Vec<String> = spec
        .filter_map(|e| match e.unwrap() {
            ScSpecEntry::FunctionV0(f) => Some(f.name.to_utf8_string().unwrap()),
            _ => None,
        })
        .collect();
    fns.sort();
    let mut expected = std::vec![
        "__constructor",
        "address_input",
        "asset",
        "cancel_change",
        "change_eta",
        "collect_fees",
        "execute_change",
        "fee",
        "history",
        "is_known_root",
        "is_seen",
        "is_spent",
        "is_staged",
        "keep",
        "lower_deposit_limit",
        "lower_withdraw_fee",
        "next_index",
        "owner",
        "prepare2",
        "prepare_many",
        "prepared_verifiers",
        "queue_change",
        "root",
        "settle2",
        "settle_many",
        "shield",
        "stage",
        "transfer",
        "unshield",
        "verifiers",
    ];
    // the direct two-input send is in the testnet build only
    if cfg!(feature = "direct-transfer2") {
        expected.push("transfer2");
        expected.sort();
    }
    assert_eq!(fns, expected);
}

fn gloam_vault_spec() -> std::io::Cursor<std::vec::Vec<u8>> {
    let wasm = read("target/wasm32v1-none/release/gloam_vault.wasm");
    // the contractspecv0 custom section
    let name = b"contractspecv0";
    let mut i = 8;
    while i < wasm.len() {
        let id = wasm[i];
        i += 1;
        let (size, n) = leb(&wasm[i..]);
        i += n;
        let body = &wasm[i..i + size];
        if id == 0 {
            let (len, m) = leb(body);
            if &body[m..m + len] == name {
                return std::io::Cursor::new(body[m + len..].to_vec());
            }
        }
        i += size;
    }
    panic!("no contract spec")
}

fn leb(b: &[u8]) -> (usize, usize) {
    let (mut x, mut shift, mut i) = (0usize, 0, 0);
    loop {
        let byte = b[i];
        x |= ((byte & 0x7f) as usize) << shift;
        i += 1;
        if byte & 0x80 == 0 {
            return (x, i);
        }
        shift += 7;
    }
}

#[test]
fn constructor_checks_the_verifiers_and_fee() {
    let w = world();
    let e = &w.env;
    let v = &w.verifiers;
    let build = |verifiers: vault::Verifiers, bps: u32, combine: &Address, payroll: &Address| {
        e.cost_estimate().budget().reset_unlimited(); // as in world()
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            e.register(vault::WASM, (w.owner.clone(), verifiers, bps, w.treasury.clone(), SVec::<vault::Limit>::new(e), combine.clone(), payroll.clone()))
        }))
        .is_ok()
    };
    let deploy = |verifiers: vault::Verifiers, bps: u32| build(verifiers, bps, &w.combine, &w.payroll);
    // swapped circuits
    let swapped = vault::Verifiers { shield: v.transfer.clone(), transfer: v.shield.clone(), unshield: v.unshield.clone() };
    assert!(!deploy(swapped, FEE_BPS));
    // the plain transfer verifier (circuit 2): its proofs do not bind the payment message
    let unbound = deploy_verifier(e, 2, "transfer");
    assert!(!deploy(vault::Verifiers { shield: v.shield.clone(), transfer: unbound, unshield: v.unshield.clone() }, FEE_BPS));
    // a verifier whose circuit is not loaded
    let empty = e.register(verifier::WASM, (3u32,));
    assert!(!deploy(vault::Verifiers { shield: v.shield.clone(), transfer: v.transfer.clone(), unshield: empty }, FEE_BPS));
    // the two prepared paths' verifiers, swapped or not loaded
    assert!(!build(v.clone(), FEE_BPS, &w.payroll, &w.combine));
    assert!(!build(v.clone(), FEE_BPS, &w.combine, &e.register(verifier::WASM, (7u32,))));
    // fee over 1%
    assert!(!deploy(v.clone(), 101));
    assert!(deploy(v.clone(), 100));
}

/// The same vectors as the client's tests (tools/client/src/offchain.test.ts): both sides map
/// an address to the same public input.
#[test]
fn address_inputs_match_the_client() {
    let w = world();
    let e = &w.env;
    for (a, hex) in [
        ("CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC", "0e4aa435104e99396374229550d3a03621b79c54a608bfad280f002411ce53f2"),
        ("GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5", "18622f1b6bed4428f007d87a0699c11bd471da6079d3bd54389565e67ca04c85"),
    ] {
        assert_eq!(w.vault.address_input(&Address::from_str(e, a)), word(e, hex));
    }
}

// ───────────────────────────────────────────────────────────── copied proofs, races, old roots

/// A private send's proof binds its payment message (its fifth public input). Anyone can copy
/// the proof bytes from the ledger (the head from the stage transactions, the tail from any
/// attempt) and stage them under their own address, but with any other message the vault
/// refuses the proof. The payer's call with its own message still lands, and the payee gets
/// that message.
#[test]
fn a_copied_send_cannot_carry_another_memo() {
    let w = world();
    let e = &w.env;
    w.shield("shield_a");
    w.shield("shield_b");
    let t = Step::load("transfer");
    let (root, n, pay, chg) = (t.w(e, "root"), t.w(e, "nullifier"), t.w(e, "payment"), t.w(e, "change"));
    let memo = t.memo_bytes(e);
    let (hash, parts, tail) = w.stage(&w.relayer, &t.proof);
    let (ah, ap, at) = w.stage(&w.attacker, &t.proof);
    let mut flipped = t.memo();
    flipped[0] ^= 1;
    for junk in [Bytes::from_slice(e, b"not a memo for the payee"), Bytes::new(e), Bytes::from_slice(e, &flipped)] {
        let r = w.vault.try_transfer(&w.attacker, &ah, &ap, &at, &root, &n, &pay, &chg, &junk);
        assert_eq!(code(r), Err(E::InvalidProof as u32));
    }
    assert!(!w.vault.is_spent(&n) && !w.vault.is_seen(&pay) && !w.vault.is_seen(&chg));
    let r = w.vault.try_transfer(&w.relayer, &hash, &parts, &tail, &root, &n, &pay, &chg, &memo);
    let events = e.events().all().filter_by_contract(&w.id);
    assert_eq!(code(r), Ok(2));
    let posted = gloam_vault::PaymentMemo { commitment: pay.clone(), memo: memo.clone() };
    assert!(events.events().contains(&posted.to_xdr(e, &w.id)), "the payer's message is the payment's message");
    assert_eq!(w.vault.asset(&w.asset).deposited, 1500);
    w.assert_backed();

    // A copy finished first with the payer's own message only delivers the payer's payment.
    let w = world();
    let e = &w.env;
    w.shield("shield_a");
    w.shield("shield_b");
    let (ah, ap, at) = w.stage(&w.attacker, &t.proof);
    let r = w.vault.try_transfer(&w.attacker, &ah, &ap, &at, &t.w(e, "root"), &t.w(e, "nullifier"), &t.w(e, "payment"), &t.w(e, "change"), &t.memo_bytes(e));
    let events = e.events().all().filter_by_contract(&w.id);
    assert_eq!(code(r), Ok(2));
    let posted = gloam_vault::PaymentMemo { commitment: t.w(e, "payment"), memo: t.memo_bytes(e) };
    assert!(events.events().contains(&posted.to_xdr(e, &w.id)));
    assert_eq!(w.try_transfer(&w.relayer, &t), Err(E::DuplicateCommitment as u32));
    w.assert_backed();
}

mod probe {
    use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
    use soroban_sdk::{contract, contractimpl, vec, Address, Env, IntoVal, Symbol, Val, Vec};

    /// A contract account that calls the vault itself, so that the vault's require_auth is met
    /// as the direct caller and no signature nonce is written: the keys a call touches are only
    /// the vault's and the token's.
    #[contract]
    pub struct Probe;

    fn call(env: &Env, vault: &Address, f: &Symbol, args: &Vec<Val>, asset: &Address, pull: i128) {
        if pull > 0 {
            // a deposit pulls `pull` of `asset` from this contract
            let me = env.current_contract_address();
            env.authorize_as_current_contract(vec![
                env,
                InvokerContractAuthEntry::Contract(SubContractInvocation {
                    context: ContractContext {
                        contract: asset.clone(),
                        fn_name: Symbol::new(env, "transfer"),
                        args: (me, vault.clone(), pull).into_val(env),
                    },
                    sub_invocations: vec![env],
                }),
            ]);
        }
        env.invoke_contract::<Val>(vault, f, args.clone());
    }

    fn call_args(env: &Env, vault: &Address, f: &Symbol, args: &Vec<Val>, asset: &Address, pull: i128) -> Vec<Val> {
        (vault.clone(), f.clone(), args.clone(), asset.clone(), pull).into_val(env)
    }

    #[contractimpl]
    impl Probe {
        /// A simulation: make the call, then fail, so its writes roll back and only the keys
        /// it touched stay recorded.
        pub fn simulate(env: Env, vault: Address, f: Symbol, args: Vec<Val>, asset: Address, pull: i128) {
            call(&env, &vault, &f, &args, &asset, pull);
            panic!("simulation only");
        }

        pub fn apply(env: Env, vault: Address, f: Symbol, args: Vec<Val>, asset: Address, pull: i128) {
            call(&env, &vault, &f, &args, &asset, pull);
        }

        /// One top-level call (the test host keeps one recorded footprint per top-level call):
        /// `payer` simulates call B, `other` lands call A if `a_first`, and then B runs with
        /// storage limited to the keys recorded so far, as its signed transaction would.
        #[allow(clippy::too_many_arguments)]
        pub fn race(
            env: Env,
            payer: Address,
            other: Address,
            a_first: bool,
            vault: Address,
            asset: Address,
            b_fn: Symbol,
            b_args: Vec<Val>,
            b_pull: i128,
            a_fn: Symbol,
            a_args: Vec<Val>,
            a_pull: i128,
        ) -> u32 {
            let b = call_args(&env, &vault, &b_fn, &b_args, &asset, b_pull);
            let sim = env.try_invoke_contract::<(), soroban_sdk::Error>(&payer, &Symbol::new(&env, "simulate"), b.clone());
            assert!(sim.is_err());
            if a_first {
                env.invoke_contract::<()>(&other, &Symbol::new(&env, "apply"), call_args(&env, &vault, &a_fn, &a_args, &asset, a_pull));
            }
            env.host().switch_to_enforcing_storage().unwrap();
            env.invoke_contract::<()>(&payer, &Symbol::new(&env, "apply"), b);
            super::vault::Client::new(&env, &vault).next_index()
        }
    }
}

/// Runs a race on a fresh probe pair: `payer` simulates B, `other` may land A first, then B
/// runs on its recorded footprint. Returns the vault's next index, or the failure.
fn race(w: &World, a_first: bool, b: (&str, SVec<Val>, i128), a: (&str, SVec<Val>, i128), payer: &Address, other: &Address) -> Result<u32, String> {
    let e = &w.env;
    let top = e.register(probe::Probe, ());
    let pc = probe::ProbeClient::new(e, &top);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pc.try_race(payer, other, &a_first, &w.id, &w.asset, &Symbol::new(e, b.0), &b.1, &b.2, &Symbol::new(e, a.0), &a.1, &a.2)
    }));
    match r {
        Ok(Ok(Ok(next))) => Ok(next),
        Ok(other) => Err(format!("{other:?}")),
        Err(p) => Err(p.downcast_ref::<String>().cloned().or(p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()),
    }
}

fn shield_args(e: &Env, from: &Address, w: &World, s: &Step) -> SVec<Val> {
    (from.clone(), w.asset.clone(), s.amount(), s.w(e, "commitment"), s.proof(e)).into_val(e)
}

/// Every key a deposit or payment writes is fixed before it is simulated: the recent roots live
/// inside the tree's entry, not under a key named by the new root. So a deposit or payment
/// simulated before another one lands still applies on its recorded footprint, in either
/// order. (The old vault wrote a key named by the new root, which the network refused as
/// outside the footprint whenever another insert landed in between.)
#[test]
fn an_insert_between_simulation_and_apply_keeps_the_footprint() {
    for a_first in [false, true] {
        // a deposit simulated, another deposit landing first
        let w = world();
        let e = &w.env;
        e.cost_estimate().disable_resource_limits();
        let [payer, other] = core::array::from_fn(|_| e.register(probe::Probe, ()));
        for p in [&payer, &other] {
            StellarAssetClient::new(e, &w.asset).mint(p, &1_000);
        }
        let (a, b) = (Step::load("shield_a"), Step::load("shield_b"));
        let r = race(
            &w,
            a_first,
            ("shield", shield_args(e, &payer, &w, &b), b.amount()),
            ("shield", shield_args(e, &other, &w, &a), a.amount()),
            &payer,
            &other,
        );
        println!("deposit B, deposit A lands in between: {a_first}: {r:?}");
        assert_eq!(r, Ok(if a_first { 2 } else { 1 }), "deposit B on its recorded footprint");

        // a payment simulated, a deposit landing first
        let w = world();
        let e = &w.env;
        e.cost_estimate().disable_resource_limits();
        let [payer, other] = core::array::from_fn(|_| e.register(probe::Probe, ()));
        StellarAssetClient::new(e, &w.asset).mint(&other, &1_000);
        w.shield("shield_a");
        let t = Step::load("transfer");
        let (hash, parts, tail) = w.stage(&payer, &t.proof);
        let send: SVec<Val> = soroban_sdk::vec![
            e,
            payer.into_val(e),
            hash.into_val(e),
            parts.into_val(e),
            tail.into_val(e),
            t.w(e, "root").into_val(e),
            t.w(e, "nullifier").into_val(e),
            t.w(e, "payment").into_val(e),
            t.w(e, "change").into_val(e),
            t.memo_bytes(e).into_val(e),
        ];
        let b = Step::load("shield_b");
        let r = race(&w, a_first, ("transfer", send, 0), ("shield", shield_args(e, &other, &w, &b), b.amount()), &payer, &other);
        println!("payment, deposit lands in between: {a_first}: {r:?}");
        assert_eq!(r, Ok(if a_first { 4 } else { 3 }), "the payment on its recorded footprint");
    }
}

fn tree_key(e: &Env) -> SVec<Val> {
    soroban_sdk::vec![e, Symbol::new(e, "Tree").into_val(e)]
}

/// Records `n` made-up roots as if `n` other deposits and payments had landed.
fn land_other_roots(w: &World, n: u32) {
    let e = &w.env;
    e.as_contract(&w.id, || {
        let p = e.storage().persistent();
        let mut t: gloam_vault::tree::Tree = p.get(&tree_key(e)).unwrap();
        let current = t.root.clone();
        for i in 0..n {
            t.root = U256::from_u32(e, 1 + i);
            t.remember_root();
        }
        t.root = current;
        p.set(&tree_key(e), &t);
    });
}

/// The vault keeps its last 256 roots: a proof made against a root stays good while 255 newer
/// roots land, and is refused as made against an unknown root after that.
#[test]
fn a_proof_stays_good_for_the_last_256_roots() {
    assert_eq!(gloam_vault::tree::RECENT_ROOTS, 256);
    let t = Step::load("transfer");
    for (others, known) in [(254, true), (255, false)] {
        let w = world();
        let e = &w.env;
        w.shield("shield_a");
        // the proof's root is the one after A; B's is the first newer root
        w.shield("shield_b");
        land_other_roots(&w, others);
        assert_eq!(w.vault.is_known_root(&t.w(e, "root")), known, "{} newer roots", others + 1);
        assert!(w.vault.is_known_root(&w.vault.root()));
        let sent = w.try_transfer(&w.relayer, &t);
        assert_eq!(sent, if known { Ok(2) } else { Err(E::UnknownRoot as u32) });
    }
}

fn flag_key(e: &Env, kind: &str, w: &BytesN<32>) -> SVec<Val> {
    (Symbol::new(e, kind), w.clone()).into_val(e)
}

/// A spent flag is written once with the network's minimum lifetime and never extended, so it
/// is archived after about 120 days on mainnet. Archival is not deletion: touching the key
/// restores the old value (the test host models protocol 23's automatic restore), so the note
/// stays spent.
#[test]
fn a_spent_note_stays_spent_after_its_flag_is_archived() {
    let w = world();
    let e = &w.env;
    w.shield("shield_a");
    w.shield("shield_b");
    let t = Step::load("transfer");
    w.try_transfer(&w.relayer, &t).unwrap();
    let n = t.w(e, "nullifier");
    let key = flag_key(e, "Spent", &n);
    use soroban_sdk::testutils::storage::Persistent as _;
    let ttl = e.as_contract(&w.id, || e.storage().persistent().get_ttl(&key));
    println!("spent flag lifetime after the spend: {ttl} ledgers (network minimum {})", e.ledger().get().min_persistent_entry_ttl);
    assert!(ttl < e.ledger().get().min_persistent_entry_ttl, "never extended beyond the minimum");
    e.ledger().with_mut(|l| l.sequence_number += ttl + 100);
    // the same note again, through two other proofs, after the flag's lifetime ran out
    assert_eq!(w.try_unshield(&w.attacker, &Step::load("unshield_a"), &w.asset, &w.recipient, 1000), Err(E::AlreadySpent as u32));
    assert_eq!(w.try_transfer(&w.attacker, &Step::load("transfer_again")), Err(E::AlreadySpent as u32));
    assert_eq!(w.token(&w.asset).balance(&w.recipient), 0);
    w.assert_backed();
}

/// `keep` renews the tree, the instance and every listed asset's entry, including an asset
/// listed after deploy through the notice, so an idle asset's limits never lapse.
#[test]
fn keep_renews_every_listed_asset() {
    use soroban_sdk::testutils::storage::Persistent as _;
    let w = world();
    let e = &w.env;
    let ttl = |a: &Address| {
        e.as_contract(&w.id, || {
            let key: SVec<Val> = SVec::from_array(e, [Symbol::new(e, "Asset").into_val(e), a.into_val(e)]);
            e.storage().persistent().get_ttl(&key)
        })
    };
    let third = e.register_stellar_asset_contract_v2(Address::generate(e)).address();
    let change = vault::Change::DepositLimit(third.clone(), 1_000, 10_000);
    w.vault.queue_change(&change);
    e.ledger().set_timestamp(e.ledger().timestamp() + 3 * 24 * 60 * 60);
    w.vault.execute_change(&change);
    let assets = [w.asset.clone(), w.other.clone(), third];
    // close to expiry: every entry is under the renewal threshold
    let least = assets.iter().map(|a| ttl(a)).min().unwrap();
    e.ledger().set_sequence_number(e.ledger().sequence() + least - 100);
    let low: std::vec::Vec<u32> = assets.iter().map(|a| ttl(a)).collect();
    w.vault.keep();
    for (a, before) in assets.iter().zip(low) {
        let after = ttl(a);
        assert!(after > before + 1_000, "an asset entry was not renewed: {after} after {before}");
    }
}
