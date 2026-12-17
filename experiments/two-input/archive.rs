// Append exactly once per successful balance change. Contents match public events,
// including the opaque encrypted memo. No witness, receive code or note secret.
#[contracttype]
#[derive(Clone)]
pub enum Record {
    Deposit(u32, u32, BytesN<32>, BytesN<32>, Address, Address, i128),
    Payment(u32, u32, BytesN<32>, BytesN<32>, BytesN<32>, Vec<BytesN<32>>, Bytes),
    Withdrawal(u32, BytesN<32>, Address, Address, i128, i128),
}

fn count(env: &Env) -> u32 {
    env.storage().instance().get(&Key::RecordCount).unwrap_or(0)
}

fn head(env: &Env) -> BytesN<32> {
    env.storage().instance().get(&Key::Head).unwrap()
}

// A sequence-number key changes between simulation and submission if any other
// operation lands. Use a unique value already fixed by this operation instead.
// The pointer and count live in the instance, always part of the footprint.
fn record(env: &Env, entry: Record) {
    let (tag, word) = match &entry {
        Record::Deposit(_, _, _, commitment, ..) => (0u32, commitment),
        Record::Payment(_, _, _, payment, ..) => (1u32, payment),
        Record::Withdrawal(_, nullifier, ..) => (2u32, nullifier),
    };
    let id = env.crypto().sha256(&(tag, word.clone()).to_xdr(env)).to_bytes();
    let key = Key::Record(id.clone());
    let store = env.storage().persistent();
    assert!(id != BytesN::from_array(env, &[0u8; 32]) && !store.has(&key));
    store.set(&key, &(head(env), entry));
    store.extend_ttl(&key, KEEP_THRESHOLD, KEEP_TTL);
    env.storage().instance().set(&Key::Head, &id);
    env.storage().instance().set(&Key::RecordCount, &count(env).checked_add(1).unwrap());
}

#[contractimpl]
impl GloamVault {
    /// Newest first. Start at zero. The returned cursor points to the next
    /// older entry, or zero at genesis. No cursor authorizes a state change.
    pub fn history(env: Env, start: BytesN<32>) -> (u32, BytesN<32>, Vec<Record>, BytesN<32>) {
        let end = BytesN::from_array(&env, &[0u8; 32]);
        let mut cursor = if start == end { head(&env) } else { start };
        let mut page = Vec::new(&env);
        while cursor != end && page.len() < 8 {
            let (previous, entry): (BytesN<32>, Record) =
                env.storage().persistent().get(&Key::Record(cursor)).unwrap();
            page.push_back(entry);
            cursor = previous;
        }
        (count(&env), Self::root(env), page, cursor)
    }
}
