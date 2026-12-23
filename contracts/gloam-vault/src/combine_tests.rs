//! A synthetic pre-existing two-leaf tree, with real compiled vault/verifier WASM.
//! This measures and tests settlement, not token deposits or network transactions.
//! The fixture proof binds its payment message (8,192 bytes of 7, the largest the
//! vault takes), so every settlement here posts that message. Tests of the direct
//! `transfer2` only build with the `direct-transfer2` feature (the testnet build).
extern crate std;
use self::std::{format, println};
use super::*;
use sha3::{Digest, Keccak256};
use soroban_sdk::testutils::{Address as _, MockAuth, MockAuthInvoke};
mod verifier {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_pq_verifier.wasm");
}
mod vault {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_vault.wasm");
}
fn fixture(name: &str) -> std::vec::Vec<u8> {
    std::fs::read(format!("{}/../../fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
fn words(env: &Env, name: &str) -> std::vec::Vec<BytesN<32>> {
    fixture(name).chunks_exact(32).map(|w| BytesN::from_array(env, w.try_into().unwrap())).collect()
}
fn deploy(env: &Env, circuit: u32, name: &str) -> Address {
    let id = env.register(verifier::WASM, (circuit,));
    let c = verifier::Client::new(env, &id);
    for (i, part) in fixture(&format!("{name}.pqc")).chunks(60_000).enumerate() {
        c.load(&(i as u32), &Bytes::from_slice(env, part));
    }
    id
}
struct World {
    env: Env, id: Address, sender: Address, proof: std::vec::Vec<u8>,
    pubs: std::vec::Vec<BytesN<32>>, state: std::vec::Vec<BytesN<32>>,
}
impl World {
    fn new() -> Self {
        let env = Env::default();
        env.cost_estimate().disable_resource_limits();
        env.mock_all_auths();
        let verifiers = vault::Verifiers {
            shield: deploy(&env, 1, "shield"), transfer: deploy(&env, 5, "transfer_memo"),
            unshield: deploy(&env, 3, "unshield"),
        };
        let combine = deploy(&env, 6, "transfer2");
        let payroll = deploy(&env, 7, "payroll");
        let owner = Address::generate(&env);
        let treasury = Address::generate(&env);
        let sender = Address::generate(&env);
        let id = env.register(vault::WASM, (owner, verifiers, 50u32, treasury, Vec::<vault::Limit>::new(&env), combine, payroll));
        let pubs = words(&env, "transfer2.pub");
        let state = words(&env, "state.pub");
        // Test-host fixture injection. No minting or production backdoor is added.
        env.as_contract(&id, || {
            insert(&env, &[&state[0], &state[1]]);
            for c in &state[..2] { set_flag(&env, &Key::Seen(c.clone())); }
        });
        assert_eq!(vault::Client::new(&env, &id).root(), pubs[0]);
        Self { env, id, sender, proof: fixture("transfer2.proof"), pubs, state }
    }
    fn client(&self) -> vault::Client<'_> { vault::Client::new(&self.env, &self.id) }
    /// The message the fixture proof was made for (its word is public input 6).
    fn memo(&self) -> Bytes { Bytes::from_slice(&self.env, &[7u8; MAX_MEMO as usize]) }
    /// Make the fixture's root unknown: 256 other roots land after it.
    fn forget_root(&self) -> tree::Tree {
        self.env.as_contract(&self.id, || {
            let original = load_tree(&self.env);
            let mut t = original.clone();
            for i in 0..tree::RECENT_ROOTS {
                t.root = U256::from_u32(&self.env, 1 + i);
                t.remember_root();
            }
            t.root = original.root.clone();
            save_tree(&self.env, &t);
            original
        })
    }
    fn staged(&self) -> (BytesN<32>, u32, Bytes) {
        let hash = BytesN::from_array(&self.env, &Keccak256::digest(&self.proof).into());
        let split = self.proof.len() - 120_000;
        let mut parts = 0;
        for chunk in self.proof[..split].chunks(64_000) {
            self.client().stage(&self.sender, &hash, &parts, &Bytes::from_slice(&self.env, chunk));
            parts += 1;
        }
        (hash, parts, Bytes::from_slice(&self.env, &self.proof[split..]))
    }
    #[cfg(feature = "direct-transfer2")]
    fn send(&self, hash: &BytesN<32>, parts: u32, tail: &Bytes) -> Result<u32, u32> {
        match self.client().try_transfer2(&self.sender, hash, &parts, tail, &self.pubs[0], &self.pubs[1], &self.pubs[2], &self.pubs[3], &self.pubs[4], &self.memo()) {
            Ok(Ok(value)) => Ok(value),
            Err(Ok(error)) => Err(error.get_code()),
            other => panic!("Unexpected call result: {:?}", other),
        }
    }
    fn untouched(&self) {
        assert!(!self.client().is_spent(&self.pubs[1]));
        assert!(!self.client().is_spent(&self.pubs[2]));
        assert_eq!(self.client().root(), self.pubs[0]);
        assert_eq!(self.client().next_index(), 2);
    }
}
#[cfg(feature = "direct-transfer2")]
#[test]
fn combines_both_inputs_and_rejects_replay() {
    let w = World::new();
    let (hash, parts, tail) = w.staged();
    assert_eq!(w.send(&hash, parts, &tail), Ok(2));
    let r = w.env.cost_estimate().resources();
    println!("vault transfer2: {} instructions, {} memory bytes", r.instructions, r.mem_bytes);
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../../vault-meter.json"), format!(
        "{{\"instructions\":{},\"memory_bytes\":{},\"cpu_limit\":400000000,\"cpu_fits\":{},\"fixture\":\"synthetic two-leaf starting tree; real compiled vault and verifier\"}}\n",
        r.instructions, r.mem_bytes, r.instructions < 400_000_000
    )).unwrap();
    assert!(w.client().is_spent(&w.pubs[1]));
    assert!(w.client().is_spent(&w.pubs[2]));
    assert_eq!(w.client().next_index(), 4);
    assert_eq!(w.client().root(), w.state[2]);
    let (hash, parts, tail) = w.staged();
    assert_eq!(w.send(&hash, parts, &tail), Err(Error::DuplicateCommitment as u32));
    assert_eq!(w.client().next_index(), 4);
}
#[cfg(feature = "direct-transfer2")]
#[test]
fn either_spent_input_refuses_the_entire_payment() {
    for input in [1, 2] {
        let w = World::new();
        w.env.as_contract(&w.id, || set_flag(&w.env, &Key::Spent(w.pubs[input].clone())));
        let (hash, parts, tail) = w.staged();
        assert_eq!(w.send(&hash, parts, &tail), Err(Error::AlreadySpent as u32));
        assert!(!w.client().is_spent(&w.pubs[3 - input]));
        assert_eq!(w.client().root(), w.pubs[0]);
        assert_eq!(w.client().next_index(), 2);
    }
}
#[cfg(feature = "direct-transfer2")]
#[test]
fn invalid_proof_and_unknown_root_leave_both_notes() {
    let mut w = World::new();
    w.proof[40] ^= 1;
    let (hash, parts, tail) = w.staged();
    assert_eq!(w.send(&hash, parts, &tail), Err(Error::InvalidProof as u32));
    w.untouched();
    let mut w = World::new();
    let root = w.pubs[0].clone();
    w.pubs[0] = BytesN::from_array(&w.env, &[0; 32]);
    let (hash, parts, tail) = w.staged();
    assert_eq!(w.send(&hash, parts, &tail), Err(Error::UnknownRoot as u32));
    w.pubs[0] = root;
    w.untouched();
    // a real root that 256 later roots pushed out
    let w = World::new();
    let original = w.forget_root();
    let (hash, parts, tail) = w.staged();
    assert_eq!(w.send(&hash, parts, &tail), Err(Error::UnknownRoot as u32));
    w.env.as_contract(&w.id, || save_tree(&w.env, &original));
    assert_eq!(w.send(&hash, parts, &tail), Ok(2));
}
#[cfg(feature = "direct-transfer2")]
#[test]
fn failure_after_spent_writes_rolls_back_notes_and_staged_proof() {
    let w = World::new();
    // Force insertion to fail after proof verification and both spent flags are written.
    let original = w.env.as_contract(&w.id, || {
        let old = load_tree(&w.env);
        let mut full = old.clone(); full.next = tree::CAPACITY - 1;
        save_tree(&w.env, &full);
        old
    });
    let (hash, parts, tail) = w.staged();
    assert_eq!(w.send(&hash, parts, &tail), Err(Error::TreeFull as u32));
    assert!(!w.client().is_spent(&w.pubs[1]));
    assert!(!w.client().is_spent(&w.pubs[2]));
    assert_eq!(w.client().root(), w.pubs[0]);
    w.env.as_contract(&w.id, || save_tree(&w.env, &original));
    // No re-staging: rollback must have restored the proof parts too.
    assert_eq!(w.send(&hash, parts, &tail), Ok(2));
}
#[cfg(feature = "direct-transfer2")]
#[test]
fn duplicate_input_and_staged_proof_hijack_are_refused() {
    let mut w = World::new();
    let (hash, parts, tail) = w.staged();
    let second = w.pubs[2].clone();
    w.pubs[2] = w.pubs[1].clone();
    assert_eq!(w.send(&hash, parts, &tail), Err(Error::DuplicateInput as u32));
    w.pubs[2] = second;
    w.untouched();
    let sender = w.sender.clone();
    w.sender = Address::generate(&w.env);
    assert_eq!(w.send(&hash, parts, &tail), Err(Error::PartMissing as u32));
    w.sender = sender;
    // Authorization includes BOTH nullifiers and the memo hash.
    let wrong_second = BytesN::from_array(&w.env, &[0; 32]);
    let memo_hash = BytesN::from_array(&w.env, &Keccak256::digest(&[7u8; MAX_MEMO as usize]).into());
    let invoke = MockAuthInvoke {
        contract: &w.id, fn_name: "transfer2", sub_invokes: &[],
        args: (hash.clone(), parts, w.pubs[0].clone(), w.pubs[1].clone(), wrong_second,
            w.pubs[3].clone(), w.pubs[4].clone(), memo_hash).into_val(&w.env),
    };
    let signed = MockAuth { address: &w.sender, invoke: &invoke };
    assert!(w.client().mock_auths(&[signed]).try_transfer2(&w.sender, &hash, &parts, &tail,
        &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &w.memo()).is_err());
    w.env.mock_all_auths();
    w.untouched();
    assert!(w.client().is_staged(&w.sender, &hash, &0));
}

#[cfg(feature = "direct-transfer2")]
#[test]
fn measures_carry_boundaries_with_maximum_memo() {
    let mut records = std::vec::Vec::new();
    for next in [2u32, 3, 7, 31, 1023, 32767, 524287] {
        let w = World::new();
        // Computational stress fixture, not a reconstructed deposit history:
        // hold the frontier values fixed and vary the index to exercise up to
        // 19 extra hashes when a pair crosses a subtree boundary. The original
        // membership root remains known. No funds or live state are involved.
        w.env.as_contract(&w.id, || {
            let mut t = load_tree(&w.env);
            t.next = next;
            save_tree(&w.env, &t);
        });
        let (hash, parts, tail) = w.staged();
        let memo = w.memo();
        assert!(matches!(w.client().try_transfer2(&w.sender, &hash, &parts, &tail,
            &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo), Ok(Ok(i)) if i == next));
        let r = w.env.cost_estimate().resources();
        println!("position {next}, max memo: {} instructions, {} memory bytes", r.instructions, r.mem_bytes);
        assert!(r.mem_bytes < 41_943_040);
        records.push(serde_json::json!({"next_index":next,"memo_bytes":MAX_MEMO,
            "instructions":r.instructions,"memory_bytes":r.mem_bytes}));
    }
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../../shape-meter.json"),
        serde_json::to_string_pretty(&records).unwrap()).unwrap();
}

impl World {
    fn prepare(&self, memo: &Bytes) {
        let (hash, parts, tail) = self.staged();
        self.client().prepare2(&self.sender, &hash, &parts, &tail,
            &self.pubs[0], &self.pubs[1], &self.pubs[2], &self.pubs[3], &self.pubs[4], memo);
    }
    fn settle(&self, memo: &Bytes) -> Result<u32, u32> {
        match self.client().try_settle2(&self.sender,
            &self.pubs[0], &self.pubs[1], &self.pubs[2], &self.pubs[3], &self.pubs[4], memo) {
            Ok(Ok(value)) => Ok(value),
            Err(Ok(error)) => Err(error.get_code()),
            other => panic!("Unexpected settle result: {:?}", other),
        }
    }
}
#[test]
fn prepared_receipt_binds_every_input_memo_and_caller() {
    let mut w = World::new();
    let memo = w.memo();
    assert_eq!(w.settle(&memo), Err(Error::PreparedMissing as u32));
    w.prepare(&memo);
    w.untouched(); // Verification reserves no funds and spends nothing.
    for i in 0..5 {
        let original = w.pubs[i].clone();
        w.pubs[i] = BytesN::from_array(&w.env, &[1; 32]);
        assert_eq!(w.settle(&memo), Err(Error::PreparedMissing as u32));
        w.pubs[i] = original;
    }
    assert_eq!(w.settle(&Bytes::new(&w.env)), Err(Error::PreparedMissing as u32));
    let sender = w.sender.clone();
    w.sender = Address::generate(&w.env);
    assert_eq!(w.settle(&memo), Err(Error::PreparedMissing as u32));
    w.sender = sender;
    let statement = combine_statement(&w.env, &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo);
    let wrong = MockAuthInvoke { contract: &w.id, fn_name: "settle2", sub_invokes: &[],
        args: (BytesN::<32>::from_array(&w.env, &[0; 32]),).into_val(&w.env) };
    assert!(w.client().mock_auths(&[MockAuth { address: &w.sender, invoke: &wrong }]).try_settle2(
        &w.sender, &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo).is_err());
    w.env.mock_all_auths();
    assert_eq!(w.settle(&memo), Ok(2));
    assert_eq!(w.client().root(), w.state[2]);
    assert_eq!(w.settle(&memo), Err(Error::PreparedMissing as u32));
    w.env.as_contract(&w.id, || assert!(!w.env.storage().temporary().has(&Key::Prepared2(w.sender.clone(), statement))));
}
#[test]
fn prepared_receipt_rechecks_spent_root_and_expiry_and_rolls_back() {
    use soroban_sdk::testutils::Ledger;
    for input in [1, 2] {
        let w = World::new();
        let memo = w.memo();
        w.prepare(&memo);
        w.env.as_contract(&w.id, || set_flag(&w.env, &Key::Spent(w.pubs[input].clone())));
        assert_eq!(w.settle(&memo), Err(Error::AlreadySpent as u32));
        assert!(!w.client().is_spent(&w.pubs[3 - input]));
        assert_eq!(w.client().next_index(), 2);
    }
    let w = World::new();
    let memo = w.memo();
    w.prepare(&memo);
    let original = w.forget_root();
    assert_eq!(w.settle(&memo), Err(Error::UnknownRoot as u32));
    w.env.as_contract(&w.id, || {
        let mut full = original.clone(); full.next = 1 << 20;
        save_tree(&w.env, &full);
    });
    assert_eq!(w.settle(&memo), Err(Error::TreeFull as u32));
    assert!(!w.client().is_spent(&w.pubs[1]));
    assert!(!w.client().is_spent(&w.pubs[2]));
    w.env.as_contract(&w.id, || save_tree(&w.env, &original));
    assert_eq!(w.settle(&memo), Ok(2)); // Receipt removal rolled back too.
    let w = World::new();
    let memo = w.memo();
    w.prepare(&memo);
    // Keep the physical temporary entry in this host fixture while expiring its
    // explicit deadline, exercising the contract guard independently of eviction.
    let statement = combine_statement(&w.env, &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo);
    w.env.as_contract(&w.id, || w.env.storage().temporary().set(&Key::Prepared2(w.sender.clone(), statement), &1u32));
    w.env.ledger().with_mut(|l| l.sequence_number = 2);
    assert_eq!(w.settle(&memo), Err(Error::PreparedMissing as u32));
    w.untouched();
}
#[test]
fn prepared_path_has_headroom_at_carry_boundaries() {
    let mut records = std::vec::Vec::new();
    for next in [2u32, 3, 7, 31, 1023, 32767, 524287] {
        let w = World::new();
        let memo = w.memo();
        w.prepare(&memo);
        let prepare = w.env.cost_estimate().resources();
        w.env.as_contract(&w.id, || {
            let mut t = load_tree(&w.env); t.next = next; save_tree(&w.env, &t);
        });
        assert_eq!(w.settle(&memo), Ok(next));
        let settle = w.env.cost_estimate().resources();
        println!("prepared position {next}: verify {}, settle {}", prepare.instructions, settle.instructions);
        records.push(serde_json::json!({"next_index":next,"memo_bytes":MAX_MEMO,
            "prepare_instructions":prepare.instructions,"settle_instructions":settle.instructions,
            "prepare_memory_bytes":prepare.mem_bytes,"settle_memory_bytes":settle.mem_bytes}));
        assert!(prepare.instructions < 350_000_000);
        assert!(settle.instructions < 100_000_000);
    }
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../../prepared-meter.json"),
        serde_json::to_string_pretty(&records).unwrap()).unwrap();
}

#[test]
fn prepare_refuses_bad_proofs_and_staged_proof_hijacking() {
    let mut w = World::new();
    let memo = w.memo();
    let (hash, parts, tail) = w.staged();
    let sender = w.sender.clone();
    w.sender = Address::generate(&w.env);
    assert!(w.client().try_prepare2(&w.sender, &hash, &parts, &tail, &w.pubs[0],
        &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo).is_err());
    assert_eq!(w.settle(&memo), Err(Error::PreparedMissing as u32));
    w.sender = sender;
    w.proof[100] ^= 1;
    let (bad_hash, bad_parts, bad_tail) = w.staged();
    assert!(w.client().try_prepare2(&w.sender, &bad_hash, &bad_parts, &bad_tail, &w.pubs[0],
        &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo).is_err());
    assert_eq!(w.settle(&memo), Err(Error::PreparedMissing as u32));
    w.untouched();
    assert!(w.client().is_staged(&w.sender, &bad_hash, &0));
    let wrong = MockAuthInvoke { contract: &w.id, fn_name: "prepare2", sub_invokes: &[],
        args: (hash.clone(), parts, BytesN::<32>::from_array(&w.env, &[0; 32])).into_val(&w.env) };
    assert!(w.client().mock_auths(&[MockAuth { address: &w.sender, invoke: &wrong }]).try_prepare2(
        &w.sender, &hash, &parts, &tail, &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo).is_err());
    w.env.mock_all_auths();
    w.client().prepare2(&w.sender, &hash, &parts, &tail, &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo);
    assert_eq!(w.settle(&memo), Ok(2));
}

#[test]
fn history_only_records_successful_settlement() {
    let w = World::new();
    let memo = w.memo();
    w.prepare(&memo);
    assert_eq!(w.client().history(&BytesN::from_array(&w.env, &[0u8; 32])).0, 0);
    assert!(w.settle(&Bytes::new(&w.env)).is_err());
    assert_eq!(w.client().history(&BytesN::from_array(&w.env, &[0u8; 32])).0, 0);
    assert_eq!(w.settle(&memo), Ok(2));
    assert!(w.settle(&memo).is_err());
    let (count, root, page, next) = w.client().history(&BytesN::from_array(&w.env, &[0u8; 32]));
    assert_eq!(count, 1);
    assert_eq!(root, w.client().root());
    match page.get(0).unwrap() {
        vault::Record::Payment(_, index, saved, payment, change, spent, ciphertext) => {
            assert_eq!(index, 2);
            assert_eq!(saved, root);
            assert_eq!(payment, w.pubs[3]);
            assert_eq!(change, w.pubs[4]);
            assert_eq!(spent.len(), 2);
            assert_eq!(ciphertext, memo);
        }
        _ => panic!("wrong entry"),
    }
    assert_eq!(next, BytesN::from_array(&w.env, &[0u8; 32]));
}

#[test]
fn history_pages_keep_their_cursor_after_a_new_write() {
    let w = World::new();
    let zero = BytesN::from_array(&w.env, &[0u8; 32]);
    let append = |i: u8| w.env.as_contract(&w.id, || {
        record(&w.env, Record::Withdrawal(1, BytesN::from_array(&w.env, &[i; 32]),
            w.sender.clone(), w.sender.clone(), i as i128, 0));
    });
    for i in 1..=10 { append(i); }
    let (size, _, page, cursor) = w.client().history(&zero);
    assert_eq!((size, page.len()), (10, 8));
    append(11);
    let (size, _, older, end) = w.client().history(&cursor);
    assert_eq!((size, older.len(), end), (11, 2, zero));
    match older.get(0).unwrap() {
        vault::Record::Withdrawal(_, _, _, _, amount, _) => assert_eq!(amount, 2),
        _ => panic!("unexpected record"),
    }
}

// ───────────────────────────────────────────────────────────── regressions from the 17 Dec review

/// Stage the fixture proof's bytes (public once anyone sends them) under another address.
fn copy_proof(w: &World, who: &Address) -> (BytesN<32>, u32, Bytes) {
    let hash = BytesN::from_array(&w.env, &Keccak256::digest(&w.proof).into());
    let split = w.proof.len() - 120_000;
    let mut parts = 0;
    for chunk in w.proof[..split].chunks(64_000) {
        w.client().stage(who, &hash, &parts, &Bytes::from_slice(&w.env, chunk));
        parts += 1;
    }
    (hash, parts, Bytes::from_slice(&w.env, &w.proof[split..]))
}

fn try_prepare(w: &World, who: &Address, staged: &(BytesN<32>, u32, Bytes), memo: &Bytes) -> Result<(), u32> {
    let p = &w.pubs;
    match w.client().try_prepare2(who, &staged.0, &staged.1, &staged.2, &p[0], &p[1], &p[2], &p[3], &p[4], memo) {
        Ok(Ok(())) => Ok(()),
        Err(Ok(error)) => Err(error.get_code()),
        other => panic!("Unexpected prepare result: {:?}", other),
    }
}

fn recorded_memo(w: &World) -> Bytes {
    let (_, _, page, _) = w.client().history(&BytesN::from_array(&w.env, &[0u8; 32]));
    match page.get(0).unwrap() {
        vault::Record::Payment(_, _, _, payment, _, _, ciphertext) => {
            assert_eq!(payment, w.pubs[3]);
            ciphertext
        }
        _ => panic!("wrong entry"),
    }
}

/// F1 (High) on the prepared path. Before the fix, anyone could stage the bytes of a proof
/// already sent, prepare and settle it under their own address with a message of their choice,
/// and the payer's own receipt then failed with DuplicateCommitment. The proof now binds the
/// message's word: another message is refused as an invalid proof, and a copy with the right
/// message only lands the payment the payer asked for.
#[test]
fn a_copied_proof_cannot_settle_with_another_memo() {
    let w = World::new();
    let memo = w.memo();
    w.prepare(&memo); // the honest receipt exists and is unexpired
    let attacker = Address::generate(&w.env);
    let staged = copy_proof(&w, &attacker);
    for junk in [&b"not for the payee"[..], &b""[..], &[7u8; MAX_MEMO as usize - 1][..]] {
        assert_eq!(try_prepare(&w, &attacker, &staged, &Bytes::from_slice(&w.env, junk)), Err(Error::InvalidProof as u32));
    }
    let p = &w.pubs;
    assert!(w.client().try_settle2(&attacker, &p[0], &p[1], &p[2], &p[3], &p[4], &Bytes::from_slice(&w.env, b"not for the payee")).is_err());
    w.untouched();
    assert!(w.client().is_staged(&attacker, &staged.0, &0), "a refused prepare keeps the staged parts");
    // the payer's receipt still settles, with the payer's message
    assert_eq!(w.settle(&memo), Ok(2));
    assert_eq!(recorded_memo(&w), memo);

    // A copy finished with the right message is the payer's own payment.
    let w = World::new();
    let attacker = Address::generate(&w.env);
    let staged = copy_proof(&w, &attacker);
    assert_eq!(try_prepare(&w, &attacker, &staged, &w.memo()), Ok(()));
    let p = &w.pubs;
    assert_eq!(w.client().settle2(&attacker, &p[0], &p[1], &p[2], &p[3], &p[4], &w.memo()), 2);
    assert_eq!(recorded_memo(&w), w.memo());
}

/// F1 on the direct path (testnet build only).
#[cfg(feature = "direct-transfer2")]
#[test]
fn a_copied_direct_send_cannot_carry_another_memo() {
    let w = World::new();
    let attacker = Address::generate(&w.env);
    let (hash, parts, tail) = copy_proof(&w, &attacker);
    let p = &w.pubs;
    let r = w.client().try_transfer2(&attacker, &hash, &parts, &tail, &p[0], &p[1], &p[2], &p[3], &p[4],
        &Bytes::from_slice(&w.env, b"not for the payee"));
    assert!(matches!(r, Err(Ok(e)) if e.get_code() == Error::InvalidProof as u32), "{r:?}");
    w.untouched();
    let (hash, parts, tail) = w.staged();
    assert_eq!(w.send(&hash, parts, &tail), Ok(2));
    assert_eq!(recorded_memo(&w), w.memo());
}

/// F3 (Low). The receipt's lifetime matches the deadline it records. Before the fix,
/// `extend_ttl(&key, 0, DAY)` never extended, so on testnet (minimum temporary lifetime 720
/// ledgers) a receipt was gone after about an hour while the contract and the client's
/// receipt checker counted on 17,280 ledgers.
#[test]
fn a_prepared_receipt_lasts_the_day_it_records() {
    use soroban_sdk::testutils::storage::Temporary as _;
    use soroban_sdk::testutils::Ledger;
    for (min_ttl, wait) in [(720u32, 721u32), (720, DAY), (DAY, DAY)] {
        let w = World::new();
        w.env.ledger().with_mut(|l| {
            l.min_temp_entry_ttl = min_ttl; // testnet's current setting, then mainnet's
            l.sequence_number = 1_000;
        });
        let memo = w.memo();
        w.prepare(&memo);
        let statement = combine_statement(&w.env, &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4], &memo);
        let key = Key::Prepared2(w.sender.clone(), statement);
        let (ttl, expires) = w.env.as_contract(&w.id, || {
            (w.env.storage().temporary().get_ttl(&key), w.env.storage().temporary().get::<Key, u32>(&key).unwrap())
        });
        assert_eq!(expires, 1_000 + DAY);
        assert!(1_000 + ttl >= expires, "the receipt must live through its deadline: ttl {ttl}");
        w.env.ledger().with_mut(|l| l.sequence_number = 1_000 + wait);
        assert_eq!(w.settle(&memo), Ok(2), "minimum {min_ttl}, settled {wait} ledgers later");
    }
    // past the deadline it is gone, whatever the entry's lifetime
    let w = World::new();
    w.env.ledger().with_mut(|l| { l.min_temp_entry_ttl = 720; l.sequence_number = 1_000; });
    w.prepare(&w.memo());
    w.env.ledger().with_mut(|l| l.sequence_number = 1_000 + DAY + 1);
    assert_eq!(w.settle(&w.memo()), Err(Error::PreparedMissing as u32));
    w.untouched();
}

/// The mainnet build (`vault.py --mainnet`) exports no direct transfer2.
#[cfg(not(feature = "direct-transfer2"))]
#[test]
fn the_mainnet_build_has_no_direct_transfer2() {
    let w = World::new();
    let (hash, parts, tail) = w.staged();
    let p = &w.pubs;
    let args: soroban_sdk::Vec<soroban_sdk::Val> = (w.sender.clone(), hash, parts, tail, p[0].clone(), p[1].clone(),
        p[2].clone(), p[3].clone(), p[4].clone(), w.memo()).into_val(&w.env);
    let r = w.env.try_invoke_contract::<u32, soroban_sdk::Error>(&w.id, &soroban_sdk::Symbol::new(&w.env, "transfer2"), args);
    assert!(r.is_err());
    w.untouched();
    w.prepare(&w.memo());
    assert_eq!(w.settle(&w.memo()), Ok(2));
}
