// Offline protocol 30 replay of a public testnet snapshot, without credentials.
use serde_json::Value;
use sha2::{Digest, Sha256};
use soroban_env_host::{
    budget::Budget,
    e2e_invoke::*,
    storage::{EntryWithLiveUntil, SnapshotSource},
    xdr::*,
    HostError, LedgerInfo,
};
use std::{collections::BTreeMap, rc::Rc};
#[derive(Clone, Default)]
struct State(BTreeMap<LedgerKey, (Rc<LedgerEntry>, u32)>);
impl SnapshotSource for State {
    fn get(&self, k: &Rc<LedgerKey>) -> Result<Option<EntryWithLiveUntil>, HostError> {
        Ok(self.0.get(k.as_ref()).map(|(v, t)| (v.clone(), Some(*t))))
    }
}
fn bytes(v: &Value) -> Vec<u8> {
    hex::decode(v.as_str().unwrap()).unwrap()
}
fn x<T: WriteXdr>(v: &T) -> Vec<u8> {
    v.to_xdr(Limits::none()).unwrap()
}
fn number(v: &Value) -> u32 {
    v.as_u64().unwrap().try_into().unwrap()
}

fn record(
    state: &State,
    info: &LedgerInfo,
    func: &HostFunction,
    source: &AccountId,
) -> InvokeHostFunctionRecordingModeResult {
    invoke_host_function_in_recording_mode(
        &Budget::default(),
        false,
        func,
        source,
        RecordingInvocationAuthMode::Enforcing(vec![]),
        info.clone(),
        Rc::new(state.clone()),
        [1; 32],
        &mut vec![],
    )
    .unwrap()
}

fn run(state: &mut State, info: &LedgerInfo, call: &Value) -> usize {
    let func = HostFunction::from_xdr(bytes(&call["invocation"]), Limits::none()).unwrap();
    let expected = bytes(&call["result"]);
    let source = AccountId(PublicKey::PublicKeyTypeEd25519(Uint256([1; 32])));
    let result = record(state, info, &func, &source);
    assert!(
        x(&result.invoke_result.unwrap()) == expected,
        "RPC and host differ"
    );
    let ids = &result.restored_rw_entry_indices;
    let fp = &result.resources.footprint;
    assert_eq!(
        ids.len(),
        fp.read_write.len(),
        "read method made an unexpected write"
    );
    let target = info.sequence_number + info.min_persistent_entry_ttl - 1;
    // Stellar Core supplies restored values and the bumped TTL to the enforcing host.
    // Stage them locally and only keep the changes after the invocation succeeds.
    let mut staged = state.clone();
    for idx in ids {
        let key = &fp.read_write[*idx as usize];
        let (_, ttl) = staged.0.get_mut(key).unwrap();
        assert!(*ttl < info.sequence_number);
        *ttl = target;
    }
    let entries = fp
        .read_only
        .iter()
        .chain(fp.read_write.iter())
        .map(|k| {
            let (entry, until) = staged.0.get(k).unwrap();
            let raw = x(entry.as_ref());
            let ttl = TtlLedgerEntryMeta {
                live_until_ledger: *until,
                entry_size_for_rent: entry_size_for_rent(
                    &Budget::default(),
                    entry,
                    raw.len() as u32,
                )
                .unwrap(),
            };
            (Some(raw), Some(ttl))
        })
        .collect::<Vec<_>>();
    let applied = invoke_host_function(
        &Budget::default(),
        false,
        x(&func),
        x(&result.resources),
        ids,
        x(&source),
        std::iter::empty(),
        info.clone(),
        entries.into_iter(),
        vec![1; 32],
        &mut vec![],
        None,
        None,
    )
    .unwrap();
    assert!(
        applied.encoded_invoke_result.unwrap() == expected,
        "enforcing result differs"
    );
    assert_eq!(
        applied
            .ledger_changes
            .iter()
            .filter(|v| !v.read_only)
            .count(),
        ids.len()
    );
    for change in applied.ledger_changes.iter().filter(|c| !c.read_only) {
        let key = LedgerKey::from_xdr(&change.encoded_key, Limits::none()).unwrap();
        let ttl = change.ttl_change.as_ref().unwrap();
        assert_eq!(ttl.new_live_until_ledger, target);
        assert!(
            change.encoded_new_value.as_ref().unwrap() == &x(state.0[&key].0.as_ref()),
            "restored data changed"
        );
    }
    *state = staged;
    ids.len()
}

fn is_record(key: &LedgerKey) -> bool {
    let LedgerKey::ContractData(d) = key else {
        return false;
    };
    let ScVal::Vec(Some(parts)) = &d.key else {
        return false;
    };
    matches!(parts.first(), Some(ScVal::Symbol(s)) if s.0.as_slice() == b"Record")
}

fn main() {
    let raw = std::fs::read(std::env::args().nth(1).expect("snapshot JSON")).unwrap();
    let snapshot: Value = serde_json::from_slice(&raw).unwrap();
    let mut state = State::default();
    for row in snapshot["entries"].as_array().unwrap() {
        let key = LedgerKey::from_xdr(bytes(&row["key"]), Limits::none()).unwrap();
        let entry = LedgerEntry::from_xdr(bytes(&row["value"]), Limits::none()).unwrap();
        let ttl = number(&row["until"]);
        assert!(state.0.insert(key, (Rc::new(entry), ttl)).is_none());
    }
    let mut info = LedgerInfo {
        protocol_version: 30,
        sequence_number: number(&snapshot["ledger"]),
        timestamp: 0,
        network_id: Sha256::digest(b"Test SDF Network ; September 2015").into(),
        base_reserve: 5000000,
        min_temp_entry_ttl: number(&snapshot["minTemporaryTtl"]),
        min_persistent_entry_ttl: number(&snapshot["minPersistentTtl"]),
        max_entry_ttl: number(&snapshot["maxEntryTtl"]),
    };
    let calls = snapshot["calls"].as_array().unwrap();
    let records = state.0.keys().filter(|k| is_record(k)).count();
    let pages = || calls.iter().filter(|c| c["method"] == "history");
    assert_eq!(pages().count(), records.div_ceil(8));
    println!(
        "{} history rows, {} pages, {} tracked entries at ledger {}",
        records,
        pages().count(),
        state.0.len(),
        info.sequence_number
    );
    assert!(
        calls.iter().any(|c| c["method"] == "history")
            && calls.iter().any(|c| c["method"] == "is_spent")
    );
    assert_eq!(calls.iter().filter(|c| c["method"] == "ready").count(), 4);
    assert_eq!(
        calls
            .iter()
            .filter(|c| c["method"] == "is_known_root")
            .count(),
        1
    );
    for call in calls {
        assert_eq!(run(&mut state, &info, call), 0);
    }
    // A missing record must fail, even if all its neighbors are available.
    let key = state
        .0
        .keys()
        .find(|k| is_record(k))
        .expect("no record in inventory")
        .clone();
    let mut missing = state.clone();
    missing.0.remove(&key).unwrap();
    let source = AccountId(PublicKey::PublicKeyTypeEd25519(Uint256([1; 32])));
    let failures = pages()
        .filter(|call| {
            let func = HostFunction::from_xdr(bytes(&call["invocation"]), Limits::none()).unwrap();
            record(&missing, &info, &func, &source)
                .invoke_result
                .is_err()
        })
        .count();
    assert_eq!(
        failures, 1,
        "missing record should prevent exactly one page read"
    );
    let mut partial = state.clone();
    partial.0.get_mut(&key).unwrap().1 = info.sequence_number - 1;
    assert_eq!(
        pages().map(|c| run(&mut partial, &info, c)).sum::<usize>(),
        1
    );
    assert_eq!(
        pages().map(|c| run(&mut partial, &info, c)).sum::<usize>(),
        0
    );
    println!("Missing record rejected, one expired record restored, repeat writes 0");

    info.sequence_number = state.0.values().map(|v| v.1).max().unwrap() + 1;
    let mut restored = 0;
    for call in calls {
        let n = run(&mut state, &info, call);
        // The history pages have already restored Tree, including its rolling roots.
        if call["method"] == "is_known_root" {
            assert_eq!(n, 0, "root lookup should reuse the restored tree");
        } else {
            assert!(n > 0, "no entries restored for {}", call["method"]);
        }
        println!("{} restored {n}", call["method"]);
        restored += n;
    }
    for call in calls {
        assert_eq!(run(&mut state, &info, call), 0);
    }
    assert_eq!(restored, state.0.len(), "unexercised snapshot entries");
    println!(
        "{} calls reproduced before and after expiry, {restored} unique entries restored, repeat writes 0",
        calls.len()
    );
}
