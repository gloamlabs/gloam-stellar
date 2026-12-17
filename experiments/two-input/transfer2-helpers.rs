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
        ensure(&env, flag(&env, &Key::Root(root.clone())), Error::UnknownRoot);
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
