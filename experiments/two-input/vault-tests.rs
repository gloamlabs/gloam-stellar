//! A synthetic pre-existing two-leaf tree, with real compiled vault/verifier WASM.
//! This measures and tests settlement, not token deposits or network transactions.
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
            shield: deploy(&env, 1, "shield"), transfer: deploy(&env, 2, "transfer"),
            unshield: deploy(&env, 3, "unshield"),
        };
        let combine = deploy(&env, 4, "transfer2");
        let owner = Address::generate(&env);
        let treasury = Address::generate(&env);
        let sender = Address::generate(&env);
        let id = env.register(vault::WASM, (owner, verifiers, 50u32, treasury, Vec::<vault::Limit>::new(&env), combine));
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
    fn send(&self, hash: &BytesN<32>, parts: u32, tail: &Bytes) -> Result<u32, u32> {
        match self.client().try_transfer2(&self.sender, hash, &parts, tail, &self.pubs[0], &self.pubs[1], &self.pubs[2], &self.pubs[3], &self.pubs[4], &Bytes::from_slice(&self.env, b"encrypted memo fixture")) {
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
}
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
    let memo_hash = BytesN::from_array(&w.env, &Keccak256::digest(b"encrypted memo fixture").into());
    let invoke = MockAuthInvoke {
        contract: &w.id, fn_name: "transfer2", sub_invokes: &[],
        args: (hash.clone(), parts, w.pubs[0].clone(), w.pubs[1].clone(), wrong_second,
            w.pubs[3].clone(), w.pubs[4].clone(), memo_hash).into_val(&w.env),
    };
    let signed = MockAuth { address: &w.sender, invoke: &invoke };
    assert!(w.client().mock_auths(&[signed]).try_transfer2(&w.sender, &hash, &parts, &tail,
        &w.pubs[0], &w.pubs[1], &w.pubs[2], &w.pubs[3], &w.pubs[4],
        &Bytes::from_slice(&w.env, b"encrypted memo fixture")).is_err());
    w.env.mock_all_auths();
    w.untouched();
    assert!(w.client().is_staged(&w.sender, &hash, &0));
}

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
        let memo = Bytes::from_slice(&w.env, &std::vec![7u8; MAX_MEMO as usize]);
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
    let memo = Bytes::from_slice(&w.env, b"encrypted memo");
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
        let memo = Bytes::new(&w.env);
        w.prepare(&memo);
        w.env.as_contract(&w.id, || set_flag(&w.env, &Key::Spent(w.pubs[input].clone())));
        assert_eq!(w.settle(&memo), Err(Error::AlreadySpent as u32));
        assert!(!w.client().is_spent(&w.pubs[3 - input]));
        assert_eq!(w.client().next_index(), 2);
    }
    let w = World::new();
    let memo = Bytes::new(&w.env);
    w.prepare(&memo);
    w.env.as_contract(&w.id, || w.env.storage().persistent().remove(&Key::Root(w.pubs[0].clone())));
    assert_eq!(w.settle(&memo), Err(Error::UnknownRoot as u32));
    let original = w.env.as_contract(&w.id, || {
        set_flag(&w.env, &Key::Root(w.pubs[0].clone()));
        let t = load_tree(&w.env);
        let mut full = t.clone(); full.next = 1 << 20;
        save_tree(&w.env, &full); t
    });
    assert_eq!(w.settle(&memo), Err(Error::TreeFull as u32));
    assert!(!w.client().is_spent(&w.pubs[1]));
    assert!(!w.client().is_spent(&w.pubs[2]));
    w.env.as_contract(&w.id, || save_tree(&w.env, &original));
    assert_eq!(w.settle(&memo), Ok(2)); // Receipt removal rolled back too.
    let w = World::new();
    let memo = Bytes::new(&w.env);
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
        let memo = Bytes::from_slice(&w.env, &std::vec![7u8; MAX_MEMO as usize]);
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
    let memo = Bytes::new(&w.env);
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
    let memo = Bytes::from_slice(&w.env, b"private ciphertext");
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
