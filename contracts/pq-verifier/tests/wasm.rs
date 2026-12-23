//! The compiled contract (target/wasm32v1-none/release/gloam_pq_verifier.wasm, built with
//! `stellar contract build`) run under Soroban's metered wasm interpreter with the live
//! network limits (400M instructions, 40 MiB, 129 KiB writes), on real proofs.
//! Run `make test` (or build the wasm first): `cargo test -p gloam-pq-verifier --release -- --nocapture`.

use sha3::{Digest, Keccak256};
use soroban_sdk::testutils::{Address as _, AuthorizedFunction};
use soroban_sdk::xdr::ContractCostType;
use soroban_sdk::{Address, Bytes, BytesN, Env, IntoVal, Symbol, Val, Vec};

mod pq {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_pq_verifier.wasm");
}

fn fixture(name: &str, ext: &str) -> std::vec::Vec<u8> {
    std::fs::read(format!("{}/../../fixtures/{name}.{ext}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn keccak(b: &[u8]) -> [u8; 32] {
    Keccak256::digest(b).into()
}

struct Case {
    id: u32,
    name: &'static str,
}

const CASES: [Case; 5] = [
    Case { id: 1, name: "shield" },
    Case { id: 2, name: "transfer" },
    Case { id: 3, name: "unshield" },
    Case { id: 5, name: "transfer_memo" },
    Case { id: 7, name: "payroll" },
];

const BLOB_PART: usize = 60_000;

/// Deploy, then load the blob part by part (one transaction each on the network).
fn deploy(env: &Env, c: &Case) -> pq::Client<'static> {
    let id = env.register(pq::WASM, (c.id,));
    let client = pq::Client::new(env, &id);
    for (i, part) in fixture(c.name, "pqc").chunks(BLOB_PART).enumerate() {
        client.load(&(i as u32), &Bytes::from_slice(env, part));
    }
    assert!(client.ready());
    client
}

fn pubs(env: &Env, c: &Case) -> Vec<BytesN<32>> {
    let raw = fixture(c.name, "pub");
    let mut v = Vec::new(env);
    for w in raw.chunks(32) {
        v.push_back(BytesN::from_array(env, &w.try_into().unwrap()));
    }
    v
}

fn report(env: &Env, label: &str) -> i64 {
    let r = env.cost_estimate().resources();
    let b = env.cost_estimate().budget();
    let wasm = b.tracker(ContractCostType::WasmInsnExec).cpu;
    let keccak = b.tracker(ContractCostType::ComputeKeccak256Hash);
    let vm = b.tracker(ContractCostType::VmInstantiation).cpu + b.tracker(ContractCostType::VmCachedInstantiation).cpu;
    println!(
        "{label:<34} cpu {:>11} ({:.1}% of 400M)  mem {:>10}  wasm-insn cpu {:>11}  keccak calls {:>5} cpu {:>9}  vm-inst cpu {:>9}  reads {} writes {} write-bytes {}",
        r.instructions,
        r.instructions as f64 / 4e6,
        r.mem_bytes,
        wasm,
        keccak.iterations,
        keccak.cpu,
        vm,
        r.memory_read_entries,
        r.write_entries,
        r.write_bytes
    );
    r.instructions
}

#[test]
fn part_digests_match_the_blobs() {
    for c in &CASES {
        let blob = fixture(c.name, "pqc");
        let circuit = gloam_pq_verify::Circuit::from_id(c.id).unwrap();
        assert_eq!(keccak(&blob), circuit.digest(), "{} blob", c.name);
        assert_eq!(blob.len(), circuit.blob_len());
        let digests = gloam_pq_verifier::part_digests(circuit);
        let parts: std::vec::Vec<&[u8]> = blob.chunks(BLOB_PART).collect();
        assert_eq!(parts.len(), digests.len());
        for (p, d) in parts.iter().zip(digests) {
            assert_eq!(hex(&keccak(p)), std::str::from_utf8(&d[..]).unwrap(), "{} part", c.name);
        }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn load_takes_only_the_pinned_parts() {
    let env = Env::default();
    env.cost_estimate().disable_resource_limits();
    let c = &CASES[1];
    let id = env.register(pq::WASM, (c.id,));
    let client = pq::Client::new(&env, &id);
    let blob = fixture(c.name, "pqc");
    let parts: std::vec::Vec<&[u8]> = blob.chunks(BLOB_PART).collect();
    let proof = Bytes::from_slice(&env, &fixture(c.name, "proof"));
    // nothing verifies before the blob is in
    assert!(!client.ready());
    assert!(!client.verify(&proof, &pubs(&env, c)));
    // a changed byte, the wrong index, a short part, another circuit's part, an index past the end
    let mut bad = parts[0].to_vec();
    bad[40] ^= 1;
    assert!(client.try_load(&0, &Bytes::from_slice(&env, &bad)).is_err());
    assert!(client.try_load(&1, &Bytes::from_slice(&env, parts[0])).is_err());
    assert!(client.try_load(&0, &Bytes::from_slice(&env, &parts[0][..1000])).is_err());
    assert!(client.try_load(&0, &Bytes::from_slice(&env, &fixture("unshield", "pqc")[..BLOB_PART])).is_err());
    assert!(client.try_load(&2, &Bytes::from_slice(&env, parts[1])).is_err());
    // half loaded: still refuses
    client.load(&0, &Bytes::from_slice(&env, parts[0]));
    assert!(!client.ready());
    assert!(!client.verify(&proof, &pubs(&env, c)));
    // loading a right part again is harmless
    client.load(&0, &Bytes::from_slice(&env, parts[0]));
    client.load(&1, &Bytes::from_slice(&env, parts[1]));
    report(&env, "transfer load part 1");
    assert!(client.ready());
    assert!(client.verify(&proof, &pubs(&env, c)));
    // an unknown circuit does not deploy
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.register(pq::WASM, (4u32,))));
    assert!(r.is_err());
}

#[test]
fn shield_verifies_in_one_call() {
    let env = Env::default();
    let c = &CASES[0];
    let client = deploy(&env, c);
    report(&env, "shield load (blob 54,464 B)");
    for ext in ["proof", "proof2"] {
        let proof = Bytes::from_slice(&env, &fixture(c.name, ext));
        assert!(client.verify(&proof, &pubs(&env, c)));
        report(&env, &format!("shield verify ({} B)", proof.len()));
    }
}

/// Every circuit in one call, with the limits lifted for the two that cannot be one
/// transaction anyway (their proofs are over 129 KiB): this is the verification cost alone.
#[test]
fn verification_cost_per_circuit() {
    for c in &CASES {
        let env = Env::default();
        env.cost_estimate().disable_resource_limits();
        let client = deploy(&env, c);
        let proof = Bytes::from_slice(&env, &fixture(c.name, "proof"));
        assert!(client.verify(&proof, &pubs(&env, c)));
        let cpu = report(&env, &format!("{} verify ({} B)", c.name, proof.len()));
        assert!(cpu < 400_000_000, "{} needs {cpu} instructions", c.name);
        env.cost_estimate().budget().print();
    }
}

#[test]
fn tampered_proofs_and_inputs_are_refused() {
    for c in &CASES {
        let env = Env::default();
        env.cost_estimate().disable_resource_limits();
        let client = deploy(&env, c);
        let good = fixture(c.name, "proof");
        let p = pubs(&env, c);
        // flipped bytes in the root, a sumcheck round, Q, a column and the last sibling
        for at in [40usize, 32 * 5 + 3, 32 * 600 + 17, good.len() / 2 + 1, good.len() - 2] {
            let mut bad = good.clone();
            bad[at] ^= 0x10;
            assert!(!client.verify(&Bytes::from_slice(&env, &bad), &p), "{} byte {at}", c.name);
        }
        // a wrong public input
        let mut wrong = p.clone();
        let mut w = wrong.get(0).unwrap().to_array();
        w[31] ^= 1;
        wrong.set(0, BytesN::from_array(&env, &w));
        assert!(!client.verify(&Bytes::from_slice(&env, &good), &wrong));
        // a non-canonical public input (x + p) and a non-canonical proof word (G1 + p)
        let add_p = |x: &mut [u8]| {
            let pb = gloam_pq_verify::field::P_BE;
            let mut carry = 0u16;
            for i in (0..32).rev() {
                let s = x[i] as u16 + pb[i] as u16 + carry;
                x[i] = s as u8;
                carry = s >> 8;
            }
            assert_eq!(carry, 0);
        };
        let mut np = p.clone();
        let mut w0 = np.get(0).unwrap().to_array();
        add_p(&mut w0);
        np.set(0, BytesN::from_array(&env, &w0));
        assert!(!client.verify(&Bytes::from_slice(&env, &good), &np));
        let mut bad = good.clone();
        add_p(&mut bad[64..96]);
        assert!(!client.verify(&Bytes::from_slice(&env, &bad), &p));
        // wrong count of public inputs, truncated and padded proofs, an empty proof
        let mut fewer = p.clone();
        fewer.pop_back();
        assert!(!client.verify(&Bytes::from_slice(&env, &good), &fewer));
        assert!(!client.verify(&Bytes::from_slice(&env, &good[..good.len() - 32]), &p));
        let mut longer = good.clone();
        longer.extend_from_slice(&[0u8; 32]);
        assert!(!client.verify(&Bytes::from_slice(&env, &longer), &p));
        assert!(!client.verify(&Bytes::new(&env), &p));
        // another circuit's valid proof
        let other = &CASES[(c.id as usize) % 3];
        assert_ne!(other.id, c.id);
        assert!(!client.verify(&Bytes::from_slice(&env, &fixture(other.name, "proof")), &pubs(&env, other)));
    }
}

/// Transfer and unshield in two transactions under the live limits: stage the first part,
/// then send the rest and verify.
#[test]
fn staged_two_transactions() {
    for c in &CASES[1..] {
        let env = Env::default();
        let client = deploy(&env, c);
        env.mock_all_auths();
        let sender = Address::generate(&env);
        let proof = fixture(c.name, "proof");
        let hash = BytesN::from_array(&env, &keccak(&proof));
        let cut = 64_000;
        client.stage(&sender, &hash, &0, &Bytes::from_slice(&env, &proof[..cut]));
        report(&env, &format!("{} stage part 0 ({} B)", c.name, cut));
        let tail = Bytes::from_slice(&env, &proof[cut..]);
        assert!(client.verify_staged(&sender, &hash, &1, &tail, &pubs(&env, c)));
        report(&env, &format!("{} verify_staged (tail {} B)", c.name, tail.len()));
        // the parts are gone: the same call again is refused
        assert!(!client.verify_staged(&sender, &hash, &1, &tail, &pubs(&env, c)));
    }
}

#[test]
fn staged_parts_cannot_be_hijacked() {
    let c = &CASES[1];
    let env = Env::default();
    env.cost_estimate().disable_resource_limits();
    let client = deploy(&env, c);
    env.mock_all_auths();
    let alice = Address::generate(&env);
    let mallory = Address::generate(&env);
    let proof = fixture(c.name, "proof");
    let hash = BytesN::from_array(&env, &keccak(&proof));
    let cut = 64_000;
    let part = Bytes::from_slice(&env, &proof[..cut]);
    let tail = Bytes::from_slice(&env, &proof[cut..]);
    client.stage(&alice, &hash, &0, &part);

    // Mallory cannot finish Alice's proof: her key holds nothing
    assert!(!client.verify_staged(&mallory, &hash, &1, &tail, &pubs(&env, c)));
    // Mallory cannot write into Alice's slot without Alice's authorization
    env.set_auths(&[]);
    let mut junk = proof[..cut].to_vec();
    junk[100] ^= 1;
    assert!(client.try_stage(&alice, &hash, &0, &Bytes::from_slice(&env, &junk)).is_err());
    assert!(client.try_verify_staged(&alice, &hash, &1, &tail, &pubs(&env, c)).is_err());
    env.mock_all_auths();
    // a swapped part under the same hash is refused (the joined proof no longer hashes to it)
    let bob = Address::generate(&env);
    client.stage(&bob, &hash, &0, &Bytes::from_slice(&env, &junk));
    assert!(!client.verify_staged(&bob, &hash, &1, &tail, &pubs(&env, c)));
    // Alice's own parts are intact and verify
    assert!(client.verify_staged(&alice, &hash, &1, &tail, &pubs(&env, c)));
    // only the sender can call verify_staged: the recorded auth is Alice's, over the proof
    // hash, the part count and the public inputs (not the tail)
    let auths = env.auths();
    assert_eq!(auths.len(), 1);
    assert_eq!(auths[0].0, alice);
    let want: Vec<Val> = (hash.clone(), 1u32, pubs(&env, c)).into_val(&env);
    match &auths[0].1.function {
        AuthorizedFunction::Contract((addr, f, args)) => {
            assert_eq!(addr, &client.address);
            assert_eq!(f, &Symbol::new(&env, "verify_staged"));
            assert_eq!(args, &want);
        }
        _ => panic!("unexpected auth"),
    }
    // and stage is authorized over the part's Keccak, not the part
    client.stage(&alice, &hash, &0, &part);
    let auths = env.auths();
    let part_hash = BytesN::from_array(&env, &keccak(&proof[..cut]));
    let want: Vec<Val> = (hash.clone(), 0u32, part_hash).into_val(&env);
    match &auths[0].1.function {
        AuthorizedFunction::Contract((_, f, args)) => {
            assert_eq!(f, &Symbol::new(&env, "stage"));
            assert_eq!(args, &want);
        }
        _ => panic!("unexpected auth"),
    }
}

/// How far one circuit's cost moves from proof to proof: every proof draws its own queries.
/// `PROOFS=<dir of proofs for the committed public inputs> cargo test --release -p
/// gloam-pq-verifier --test wasm spread -- --ignored --nocapture`
#[test]
#[ignore]
fn payroll_cost_spread() {
    let dir = std::env::var("PROOFS").unwrap();
    let files: std::vec::Vec<_> = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).collect();
    let costs: std::vec::Vec<(i64, usize)> = std::thread::scope(|s| {
        let lanes: std::vec::Vec<_> = (0..5).map(|lane| {
            let mine: std::vec::Vec<_> = files.iter().skip(lane).step_by(5).cloned().collect();
            s.spawn(move || {
                let env = Env::default();
                env.cost_estimate().disable_resource_limits();
                let c = CASES.iter().find(|c| c.name == "payroll").unwrap();
                let client = deploy(&env, c);
                mine.iter().map(|f| {
                    let proof = std::fs::read(f).unwrap();
                    assert!(client.verify(&Bytes::from_slice(&env, &proof), &pubs(&env, c)));
                    (env.cost_estimate().resources().instructions, proof.len())
                }).collect::<std::vec::Vec<_>>()
            })
        }).collect();
        lanes.into_iter().flat_map(|l| l.join().unwrap()).collect()
    });
    let mut cpu: std::vec::Vec<i64> = costs.iter().map(|c| c.0).collect();
    cpu.sort();
    let mean = cpu.iter().sum::<i64>() as f64 / cpu.len() as f64;
    let sd = (cpu.iter().map(|c| (*c as f64 - mean).powi(2)).sum::<f64>() / cpu.len() as f64).sqrt();
    println!("{} proofs: least {}, mean {mean:.0}, most {}, standard deviation {sd:.0}; sizes {} to {} B", cpu.len(), cpu[0], cpu[cpu.len() - 1], costs.iter().map(|c| c.1).min().unwrap(), costs.iter().map(|c| c.1).max().unwrap());
}
