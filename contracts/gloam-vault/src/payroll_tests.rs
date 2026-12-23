//! Payrolls (`prepare_many`, `settle_many`) with the real compiled vault and verifiers. The
//! fixtures (experiments/payroll/run.py) pay 25 people and 3 people from the same note, in a
//! synthetic tree that already holds two leaves.
extern crate std;
use self::std::println;
use super::*;
use sha3::{Digest, Keccak256};
use soroban_sdk::testutils::{Address as _, Ledger, MockAuth, MockAuthInvoke};
mod verifier {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_pq_verifier.wasm");
}
mod vault {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_vault.wasm");
}
fn fixture(name: &str) -> std::vec::Vec<u8> {
    std::fs::read(std::format!("{}/../../fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
fn words(env: &Env, name: &str) -> std::vec::Vec<BytesN<32>> {
    fixture(name).chunks_exact(32).map(|w| BytesN::from_array(env, w.try_into().unwrap())).collect()
}
fn deploy(env: &Env, circuit: u32, name: &str) -> Address {
    let id = env.register(verifier::WASM, (circuit,));
    let c = verifier::Client::new(env, &id);
    for (i, part) in fixture(&std::format!("{name}.pqc")).chunks(60_000).enumerate() {
        c.load(&(i as u32), &Bytes::from_slice(env, part));
    }
    id
}
const FULL: usize = MAX_PEOPLE as usize;

/// One payroll as its payer would send it.
#[derive(Clone)]
struct Pay {
    proof: std::vec::Vec<u8>,
    root: BytesN<32>,
    nullifier: BytesN<32>,
    payments: Vec<BytesN<32>>,
    change: BytesN<32>,
    memo: Bytes,
    root_after: BytesN<32>,
}
struct World {
    env: Env,
    id: Address,
    sender: Address,
}
impl World {
    fn new() -> Self {
        let env = Env::default();
        env.cost_estimate().disable_resource_limits();
        env.mock_all_auths();
        let verifiers = vault::Verifiers {
            shield: deploy(&env, 1, "shield"),
            transfer: deploy(&env, 5, "transfer_memo"),
            unshield: deploy(&env, 3, "unshield"),
        };
        let (combine, payroll) = (deploy(&env, 6, "transfer2"), deploy(&env, 7, "payroll"));
        let [owner, treasury, sender] = core::array::from_fn(|_| Address::generate(&env));
        let id = env.register(vault::WASM, (owner, verifiers, 50u32, treasury, Vec::<vault::Limit>::new(&env), combine.clone(), payroll.clone()));
        let state = words(&env, "payroll-state.pub");
        // Test-host fixture injection. No minting or production backdoor is added.
        env.as_contract(&id, || {
            insert(&env, &[&state[0], &state[1]]);
            for c in &state[..2] {
                set_flag(&env, &Key::Seen(c.clone()));
            }
        });
        assert_eq!(vault::Client::new(&env, &id).prepared_verifiers(), (combine, payroll));
        Self { env, id, sender }
    }
    fn client(&self) -> vault::Client<'_> {
        vault::Client::new(&self.env, &self.id)
    }
    fn pay(&self, name: &str, people: usize, root_after: usize) -> Pay {
        let p = words(&self.env, &std::format!("{name}.pub"));
        assert_eq!(p.len(), FULL + 4);
        assert!(p[2 + people..2 + FULL].iter().all(|w| is_zero(&w.to_array())));
        Pay {
            proof: fixture(&std::format!("{name}.proof")),
            root: p[0].clone(),
            nullifier: p[1].clone(),
            payments: Vec::from_iter(&self.env, p[2..2 + people].iter().cloned()),
            change: p[2 + FULL].clone(),
            memo: Bytes::from_slice(&self.env, &std::vec![7u8; 1152 * people + 78]),
            root_after: words(&self.env, "payroll-state.pub")[root_after].clone(),
        }
    }
    fn full(&self) -> Pay {
        self.pay("payroll", FULL, 2)
    }
    fn few(&self) -> Pay {
        self.pay("payroll-few", 3, 3)
    }
    fn hash(&self, b: &Bytes) -> BytesN<32> {
        self.env.crypto().keccak256(b).to_bytes()
    }
    fn stage(&self, who: &Address, p: &Pay) -> (BytesN<32>, u32, Bytes) {
        let hash = BytesN::from_array(&self.env, &Keccak256::digest(&p.proof).into());
        let split = p.proof.len() - 120_000;
        let mut parts = 0;
        for chunk in p.proof[..split].chunks(MAX_PART as usize) {
            self.client().stage(who, &hash, &parts, &Bytes::from_slice(&self.env, chunk));
            parts += 1;
        }
        (hash, parts, Bytes::from_slice(&self.env, &p.proof[split..]))
    }
    fn prepare_staged(&self, who: &Address, s: &(BytesN<32>, u32, Bytes), p: &Pay) -> Result<(), u32> {
        let r = self.client().try_prepare_many(who, &s.0, &s.1, &s.2, &p.root, &p.nullifier, &p.payments, &p.change, &self.hash(&p.memo));
        match r {
            Ok(Ok(())) => Ok(()),
            Err(Ok(e)) => Err(e.get_code()),
            other => panic!("Unexpected prepare result: {other:?}"),
        }
    }
    fn prepare(&self, p: &Pay) -> Result<(), u32> {
        let staged = self.stage(&self.sender, p);
        self.prepare_staged(&self.sender, &staged, p)
    }
    fn settle_as(&self, who: &Address, p: &Pay) -> Result<u32, u32> {
        match self.client().try_settle_many(who, &p.root, &p.nullifier, &p.payments, &p.change, &p.memo) {
            Ok(Ok(v)) => Ok(v),
            Err(Ok(e)) => Err(e.get_code()),
            other => panic!("Unexpected settle result: {other:?}"),
        }
    }
    fn settle(&self, p: &Pay) -> Result<u32, u32> {
        self.settle_as(&self.sender, p)
    }
    fn untouched(&self, p: &Pay) {
        assert!(!self.client().is_spent(&p.nullifier));
        assert!(p.payments.iter().all(|c| !self.client().is_seen(&c)));
        assert!(!self.client().is_seen(&p.change));
        assert_eq!(self.client().next_index(), 2);
        assert_eq!(self.client().root(), p.root);
    }
    fn history(&self) -> (u32, Vec<vault::Record>, BytesN<32>) {
        let (n, _, page, next) = self.client().history(&BytesN::from_array(&self.env, &[0u8; 32]));
        (n, page, next)
    }
}
fn code(e: Error) -> Result<(), u32> {
    Err(e as u32)
}
fn refused(e: Error) -> Result<u32, u32> {
    Err(e as u32)
}

#[test]
fn pays_everyone_once_and_records_it() {
    for full in [true, false] {
        let w = World::new();
        let p = if full { w.full() } else { w.few() };
        assert_eq!(w.settle(&p), refused(Error::PreparedMissing));
        assert_eq!(w.prepare(&p), Ok(()));
        w.untouched(&p); // checking the proof reserves nothing and spends nothing
        assert_eq!(w.history().0, 0);
        assert_eq!(w.settle(&p), Ok(2));
        assert!(w.client().is_spent(&p.nullifier));
        assert!(p.payments.iter().all(|c| w.client().is_seen(&c)) && w.client().is_seen(&p.change));
        assert_eq!(w.client().next_index(), 2 + p.payments.len() + 1);
        assert_eq!(w.client().root(), p.root_after);
        let (n, page, next) = w.history();
        assert_eq!((n, page.len(), next), (1, 1, BytesN::from_array(&w.env, &[0u8; 32])));
        match page.get(0).unwrap() {
            vault::Record::Payroll(_, index, root, payments, change, nullifier, memo) => {
                assert_eq!((index, root, payments, change, nullifier, memo),
                    (2, p.root_after.clone(), p.payments.clone(), p.change.clone(), p.nullifier.clone(), p.memo.clone()));
            }
            _ => panic!("wrong entry"),
        }
        // neither the receipt nor the proof works again
        assert_eq!(w.settle(&p), refused(Error::PreparedMissing));
        assert_eq!(w.prepare(&p), code(Error::DuplicateCommitment));
        assert_eq!(w.client().next_index(), 2 + p.payments.len() + 1);
    }
}

/// The receipt stands for exactly one payroll, its messages and its sender.
#[test]
fn a_receipt_settles_only_its_own_payroll() {
    let w = World::new();
    let p = w.few();
    assert_eq!(w.prepare(&p), Ok(()));
    let other = BytesN::from_array(&w.env, &[1; 32]);
    let mut wrong = std::vec::Vec::new();
    wrong.push(Pay { root: other.clone(), ..p.clone() });
    wrong.push(Pay { nullifier: other.clone(), ..p.clone() });
    wrong.push(Pay { change: other.clone(), ..p.clone() });
    wrong.push(Pay { memo: Bytes::from_slice(&w.env, b"not for the team"), ..p.clone() });
    wrong.push(Pay { memo: Bytes::new(&w.env), ..p.clone() });
    for i in 0..3 {
        let mut payments = p.payments.clone();
        payments.set(i, other.clone());
        wrong.push(Pay { payments, ..p.clone() });
    }
    wrong.push(Pay { payments: p.payments.slice(0..2), ..p.clone() });
    let mut more = p.payments.clone();
    more.push_back(other.clone());
    wrong.push(Pay { payments: more, ..p.clone() });
    let (a, b, c) = (p.payments.get(0).unwrap(), p.payments.get(1).unwrap(), p.payments.get(2).unwrap());
    wrong.push(Pay { payments: soroban_sdk::vec![&w.env, b, a, c], ..p.clone() });
    for q in &wrong {
        assert_eq!(w.settle(q), refused(Error::PreparedMissing));
    }
    assert_eq!(w.settle_as(&Address::generate(&w.env), &p), refused(Error::PreparedMissing));
    // the sender's signature covers the statement
    let bad = MockAuthInvoke { contract: &w.id, fn_name: "settle_many", sub_invokes: &[], args: (other,).into_val(&w.env) };
    assert!(w.client().mock_auths(&[MockAuth { address: &w.sender, invoke: &bad }])
        .try_settle_many(&w.sender, &p.root, &p.nullifier, &p.payments, &p.change, &p.memo).is_err());
    w.env.mock_all_auths();
    w.untouched(&p);
    assert_eq!(w.settle(&p), Ok(2));
}

/// Every public input is bound by the proof: with any of them changed it is refused.
#[test]
fn the_proof_binds_people_change_and_messages() {
    let w = World::new();
    let p = w.few();
    let staged = w.stage(&w.sender, &p);
    let other = BytesN::from_array(&w.env, &[1; 32]);
    let mut wrong = std::vec::Vec::new();
    wrong.push(Pay { nullifier: other.clone(), ..p.clone() });
    wrong.push(Pay { change: other.clone(), ..p.clone() });
    wrong.push(Pay { memo: Bytes::from_slice(&w.env, b"not for the team"), ..p.clone() });
    // a person left out, a person added, a person swapped, two people out of order
    wrong.push(Pay { payments: p.payments.slice(0..2), ..p.clone() });
    let mut more = p.payments.clone();
    more.push_back(other.clone());
    wrong.push(Pay { payments: more, ..p.clone() });
    let mut swapped = p.payments.clone();
    swapped.set(2, other);
    wrong.push(Pay { payments: swapped, ..p.clone() });
    let (a, b, c) = (p.payments.get(0).unwrap(), p.payments.get(1).unwrap(), p.payments.get(2).unwrap());
    wrong.push(Pay { payments: soroban_sdk::vec![&w.env, b, a, c], ..p.clone() });
    for q in &wrong {
        assert_eq!(w.prepare_staged(&w.sender, &staged, q), code(Error::InvalidProof));
    }
    let mut broken = p.clone();
    broken.proof[100] ^= 1;
    assert_eq!(w.prepare(&broken), code(Error::InvalidProof));
    w.untouched(&p);
    // a refused call leaves the staged parts, so the honest one needs no new staging
    assert_eq!(w.prepare_staged(&w.sender, &staged, &p), Ok(()));
    assert_eq!(w.settle(&p), Ok(2));
}

/// Someone who copies the public proof can only land the payer's own payroll.
#[test]
fn a_copied_proof_lands_only_the_same_payroll() {
    let w = World::new();
    let p = w.few();
    let thief = Address::generate(&w.env);
    let mine = w.stage(&w.sender, &p);
    assert_eq!(w.prepare_staged(&thief, &mine, &p), code(Error::PartMissing), "staged parts are their sender's");
    let staged = w.stage(&thief, &p);
    let junk = Pay { memo: Bytes::from_slice(&w.env, b"junk"), ..p.clone() };
    assert_eq!(w.prepare_staged(&thief, &staged, &junk), code(Error::InvalidProof));
    assert_eq!(w.prepare_staged(&thief, &staged, &p), Ok(()));
    assert_eq!(w.settle_as(&thief, &p), Ok(2));
    assert_eq!(w.client().root(), p.root_after);
}

#[test]
fn refuses_bad_people_and_notes_already_used() {
    let w = World::new();
    let p = w.few();
    let staged = w.stage(&w.sender, &p);
    let try_with = |payments: Vec<BytesN<32>>, change: BytesN<32>| {
        w.prepare_staged(&w.sender, &staged, &Pay { payments, change, ..p.clone() })
    };
    let zero = BytesN::from_array(&w.env, &[0; 32]);
    let too_big = BytesN::from_array(&w.env, &[0xff; 32]);
    let a = p.payments.get(0).unwrap();
    assert_eq!(try_with(Vec::new(&w.env), p.change.clone()), code(Error::BadPeopleCount));
    let many = Vec::from_iter(&w.env, (0..MAX_PEOPLE + 1).map(|i| {
        let mut x = [0u8; 32];
        x[31] = 1 + i as u8;
        BytesN::from_array(&w.env, &x)
    }));
    assert_eq!(try_with(many, p.change.clone()), code(Error::BadPeopleCount));
    assert_eq!(try_with(soroban_sdk::vec![&w.env, a.clone(), zero.clone()], p.change.clone()), code(Error::ZeroCommitment));
    assert_eq!(try_with(p.payments.clone(), zero), code(Error::ZeroCommitment));
    assert_eq!(try_with(soroban_sdk::vec![&w.env, too_big], p.change.clone()), code(Error::NotAFieldElement));
    assert_eq!(try_with(soroban_sdk::vec![&w.env, a.clone(), a.clone()], p.change.clone()), code(Error::DuplicateCommitment));
    assert_eq!(try_with(p.payments.clone(), a.clone()), code(Error::DuplicateCommitment));
    // a payment note or the change already in the vault
    for used in [a, p.change.clone()] {
        let w = World::new();
        let p = w.few();
        let used = BytesN::from_array(&w.env, &used.to_array());
        w.env.as_contract(&w.id, || set_flag(&w.env, &Key::Seen(used.clone())));
        assert_eq!(w.prepare(&p), code(Error::DuplicateCommitment));
    }
}

/// What the vault holds is checked again when it settles, and a refused settlement changes
/// nothing: the receipt is still there for a later try.
#[test]
fn settling_rechecks_everything_and_rolls_back() {
    let w = World::new();
    let p = w.full();
    assert_eq!(w.prepare(&p), Ok(()));
    let set = |key: Key, on: bool| w.env.as_contract(&w.id, || {
        if on { set_flag(&w.env, &key) } else { w.env.storage().persistent().remove(&key) }
    });
    set(Key::Spent(p.nullifier.clone()), true);
    assert_eq!(w.settle(&p), refused(Error::AlreadySpent));
    set(Key::Spent(p.nullifier.clone()), false);
    let last = Key::Seen(p.payments.get(FULL as u32 - 1).unwrap());
    set(last.clone(), true);
    assert_eq!(w.settle(&p), refused(Error::DuplicateCommitment));
    set(last, false);

    let original = w.env.as_contract(&w.id, || load_tree(&w.env));
    let put = |t: &tree::Tree| w.env.as_contract(&w.id, || save_tree(&w.env, t));
    let mut t = original.clone();
    for i in 0..tree::RECENT_ROOTS {
        t.root = U256::from_u32(&w.env, 1 + i);
        w.env.as_contract(&w.id, || t.remember_root());
    }
    put(&t);
    assert_eq!(w.settle(&p), refused(Error::UnknownRoot));
    let mut t = original.clone();
    t.next = tree::CAPACITY - FULL as u32; // room for the people but not the change
    put(&t);
    assert_eq!(w.settle(&p), refused(Error::TreeFull));
    put(&original);
    w.untouched(&p);
    assert_eq!(w.history().0, 0);
    assert_eq!(w.settle(&p), Ok(2));
    assert_eq!(w.client().root(), p.root_after);
}

#[test]
fn a_receipt_lasts_a_day() {
    for (wait, want) in [(DAY, Ok(2)), (DAY + 1, refused(Error::PreparedMissing))] {
        let w = World::new();
        w.env.ledger().with_mut(|l| {
            l.min_temp_entry_ttl = 720; // testnet's setting
            l.sequence_number = 1_000;
        });
        let p = w.few();
        assert_eq!(w.prepare(&p), Ok(()));
        w.env.ledger().with_mut(|l| l.sequence_number = 1_000 + wait);
        assert_eq!(w.settle(&p), want);
    }
}

#[test]
fn messages_have_a_size_limit() {
    let w = World::new();
    let p = Pay { memo: Bytes::from_slice(&w.env, &std::vec![7u8; MAX_PAYROLL_MEMO as usize + 1]), ..w.few() };
    assert_eq!(w.settle(&p), refused(Error::MemoTooLarge));
    assert!(w.full().memo.len() <= MAX_PAYROLL_MEMO);
}

/// A page of history holds at most two payrolls, and no entry is skipped or repeated.
#[test]
fn history_pages_leave_room_for_payrolls() {
    let w = World::new();
    let p = w.full();
    let put = |i: u8, payroll: bool| w.env.as_contract(&w.id, || {
        let id = BytesN::from_array(&w.env, &[i; 32]);
        record(&w.env, if payroll {
            Record::Payroll(i as u32, 0, id.clone(), soroban_sdk::vec![&w.env, id.clone()], id.clone(), id, p.memo.clone())
        } else {
            Record::Withdrawal(i as u32, id, w.sender.clone(), w.sender.clone(), 1, 0)
        });
    });
    for (i, payroll) in [true, false, false, true, true, false, true, false, false].into_iter().enumerate() {
        put(i as u8 + 1, payroll);
    }
    let zero = BytesN::from_array(&w.env, &[0u8; 32]);
    let (mut cursor, mut seen, mut pages) = (zero.clone(), std::vec::Vec::new(), 0);
    loop {
        let (n, _, page, next) = w.client().history(&cursor);
        assert_eq!(n, 9);
        let r = w.env.cost_estimate().resources();
        assert!(r.instructions < 100_000_000, "{}", r.instructions);
        assert!(page.iter().filter(|e| matches!(e, vault::Record::Payroll(..))).count() <= 2);
        seen.extend(page.iter().map(|e| match e {
            vault::Record::Payroll(l, ..) | vault::Record::Withdrawal(l, ..) => l,
            _ => panic!("unexpected entry"),
        }));
        pages += 1;
        cursor = next;
        if cursor == zero { break; }
    }
    assert_eq!(seen, (1..=9).rev().collect::<std::vec::Vec<u32>>());
    assert!(pages <= 4, "{pages}");
}

/// The network's limits for one transaction (limits/mainnet-settings.json).
#[test]
fn a_full_payroll_fits_the_network() {
    let at = |next: u32| {
        let w = World::new();
        let p = w.full();
        assert_eq!(w.prepare(&p), Ok(()));
        let prepare = w.env.cost_estimate().resources();
        // as in combine_tests: hold the stored subtrees and vary the position, to reach the
        // insert's longest carries
        w.env.as_contract(&w.id, || {
            let mut t = load_tree(&w.env);
            t.next = next;
            save_tree(&w.env, &t);
        });
        assert_eq!(w.settle(&p), Ok(next));
        let settle = w.env.cost_estimate().resources();
        println!("payroll at {next}: prepare {} ({} memory), settle {} ({} memory), {} entries and {} bytes written",
            prepare.instructions, prepare.mem_bytes, settle.instructions, settle.mem_bytes, settle.write_entries, settle.write_bytes);
        assert!(prepare.mem_bytes < 41_943_040 && settle.mem_bytes < 41_943_040);
        assert!(settle.write_entries < 200 && settle.write_bytes < 132_096);
        (prepare.instructions, settle.instructions)
    };
    let mut most = (0, 0);
    for places in [[2u32, 3, 7], [31, 999, 1023], [32_767, 524_287, 6]] {
        let costs: std::vec::Vec<(i64, i64)> = std::thread::scope(|s| {
            let runs: std::vec::Vec<_> = places.map(|n| s.spawn(move || at(n))).into_iter().collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        most = costs.into_iter().fold(most, |m, c| (m.0.max(c.0), m.1.max(c.1)));
    }
    println!("most: prepare {}, settle {}", most.0, most.1);
    assert!(most.0 < 385_000_000 && most.1 < 150_000_000);
}
