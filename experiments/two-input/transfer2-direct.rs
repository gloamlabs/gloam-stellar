// The direct two-input send, in its own contract impl so that a build without the
// `direct-transfer2` feature (the mainnet build) does not export it at all. vault.py appends
// this to the copied vault's lib.rs.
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
