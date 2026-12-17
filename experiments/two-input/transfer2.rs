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
