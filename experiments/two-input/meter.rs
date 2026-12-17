//! Actual compiled verifier WASM under Soroban's metered host, not a native timing estimate.
use sha3::{Digest, Keccak256};
use soroban_sdk::{testutils::Address as _, Address, Bytes, BytesN, Env, Vec};

mod pq {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_pq_verifier.wasm");
}
fn bytes(ext: &str) -> std::vec::Vec<u8> {
    std::fs::read(format!("{}/../../fixtures/transfer2.{ext}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
fn setup(env: &Env) -> (pq::Client<'static>, Vec<BytesN<32>>) {
    let id = env.register(pq::WASM, (6u32,));
    let client = pq::Client::new(env, &id);
    let blob = bytes("pqc");
    let digest: [u8; 32] = Keccak256::digest(&blob).into();
    assert_eq!(digest, gloam_pq_verify::Circuit::from_id(6).unwrap().digest());
    for (i, chunk) in blob.chunks(60_000).enumerate() {
        client.load(&(i as u32), &Bytes::from_slice(env, chunk));
    }
    assert!(client.ready());
    let mut pubs = Vec::new(env);
    for word in bytes("pub").chunks_exact(32) {
        pubs.push_back(BytesN::from_array(env, word.try_into().unwrap()));
    }
    (client, pubs)
}

#[test]
fn real_two_input_proof_and_staged_cost() {
    let env = Env::default();
    // Measure even if the experiment exceeds a network limit, then report it honestly.
    env.cost_estimate().disable_resource_limits();
    env.mock_all_auths();
    let (client, pubs) = setup(&env);
    let proof = bytes("proof");
    assert!(client.verify(&Bytes::from_slice(&env, &proof), &pubs));
    let direct = env.cost_estimate().resources();
    println!("direct: instructions {} memory {} proof_bytes {}", direct.instructions, direct.mem_bytes, proof.len());
    assert!(client.verify(&Bytes::from_slice(&env, &bytes("proof2")), &pubs));
    let sender = Address::generate(&env);
    let hash = BytesN::from_array(&env, &Keccak256::digest(&proof).into());
    let split = proof.len().saturating_sub(120_000);
    let mut stages = 0;
    for chunk in proof[..split].chunks(60_000) {
        client.stage(&sender, &hash, &stages, &Bytes::from_slice(&env, chunk));
        stages += 1;
    }
    assert!(client.verify_staged(&sender, &hash, &stages, &Bytes::from_slice(&env, &proof[split..]), &pubs));
    let staged = env.cost_estimate().resources();
    println!("staged: instructions {} memory {} stages {}", staged.instructions, staged.mem_bytes, stages);
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../../meter.json"), format!(
        "{{\"direct_instructions\":{},\"staged_instructions\":{},\"staged_memory_bytes\":{},\"staging_transactions\":{},\"cpu_limit\":400000000,\"staged_cpu_fits\":{}}}\n",
        direct.instructions, staged.instructions, staged.mem_bytes, stages, staged.instructions < 400_000_000
    )).unwrap();
    // Every public input is bound, including the second nullifier.
    for i in 0..pubs.len() {
        let mut wrong = pubs.clone();
        let mut word = wrong.get(i).unwrap().to_array();
        word[31] ^= 1;
        wrong.set(i, BytesN::from_array(&env, &word));
        assert!(!client.verify(&Bytes::from_slice(&env, &proof), &wrong));
    }
    for at in [40, proof.len() / 2, proof.len() - 2] {
        let mut bad = proof.clone(); bad[at] ^= 1;
        assert!(!client.verify(&Bytes::from_slice(&env, &bad), &pubs));
    }
    let mut wrong = pubs.clone();
    wrong.set(0, BytesN::from_array(&env, &[255u8; 32]));
    assert!(!client.verify(&Bytes::from_slice(&env, &proof), &wrong));
}
