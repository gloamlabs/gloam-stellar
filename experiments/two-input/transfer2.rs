    /// Experimental atomic two-input transfer, with a separate immutable verifier.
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
        let memo_hash = env.crypto().keccak256(&memo).to_bytes();
        sender.require_auth_for_args((
            proof_hash.clone(), parts, root.clone(), nullifier0.clone(),
            nullifier1.clone(), payment.clone(), change.clone(), memo_hash,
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
        ensure(&env, flag(&env, &Key::Root(root.clone())), Error::UnknownRoot);
        let proof = take_proof(&env, &sender, &proof_hash, parts, &tail);
        let verifier: Address = env.storage().instance().get(&Key::CombineVerifier).unwrap();
        require_proof(&env, &verifier, &proof, &[r, n0, n1, payment.to_array(), change.to_array()]);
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

    /// Verify without spending. The receipt is scoped to this contract, caller,
    /// all public inputs and the exact memo, and expires after one day.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare2(env: Env, sender: Address, proof_hash: BytesN<32>, parts: u32,
        tail: Bytes, root: BytesN<32>, nullifier0: BytesN<32>, nullifier1: BytesN<32>,
        payment: BytesN<32>, change: BytesN<32>, memo: Bytes) {
        let statement = combine_statement(&env, &root, &nullifier0, &nullifier1, &payment, &change, &memo);
        sender.require_auth_for_args((proof_hash.clone(), parts, statement.clone()).into_val(&env));
        check_combine(&env, &root, &nullifier0, &nullifier1, &payment, &change, &memo);
        let proof = take_proof(&env, &sender, &proof_hash, parts, &tail);
        let verifier: Address = env.storage().instance().get(&Key::CombineVerifier).unwrap();
        require_proof(&env, &verifier, &proof, &[root.to_array(), nullifier0.to_array(), nullifier1.to_array(), payment.to_array(), change.to_array()]);
        let key = Key::Prepared2(sender, statement);
        let expires = env.ledger().sequence().checked_add(DAY).unwrap();
        env.storage().temporary().set(&key, &expires);
        env.storage().temporary().extend_ttl(&key, 0, DAY);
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
