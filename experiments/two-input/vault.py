#!/usr/bin/env python3
"""Extend only the experiment's copied vault and run atomic state-transition tests.
Run run.py first. No contracts are deployed and no token balances are fabricated.
The host harness explicitly seeds a synthetic two-leaf tree to test settlement.

    python3 vault.py            the testnet build: prepare2, settle2 and the direct transfer2
    python3 vault.py --mainnet  without the direct transfer2 (cargo feature `direct-transfer2`
                                off), and a test that the built contract does not export it
"""
import shutil
import json
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BUILD = HERE / "build/soroban"
PARAMS = json.loads((HERE / 'build/result.json').read_text())
CIRCUIT_ID = PARAMS['circuit_id']
MAINNET = '--mainnet' in sys.argv[1:]
FEATURES = ['--no-default-features'] if MAINNET else []


def patch(path, pairs):
    s = path.read_text()
    for before, after in pairs:
        assert s.count(before) == 1, (path, before, s.count(before))
        s = s.replace(before, after)
    path.write_text(s)


def run(*args, cwd=BUILD):
    print('+', *map(str, args), flush=True)
    subprocess.run(list(map(str, args)), cwd=cwd, check=True)


run('node', HERE / 'witness.ts')
shutil.copy2(HERE / 'build/circuit/state.pub', BUILD / 'fixtures/state.pub')
for name in ['shield', 'transfer_memo', 'unshield']:
    shutil.copy2(ROOT / f'fixtures/{name}.pqc', BUILD / f'fixtures/{name}.pqc')
target = BUILD / 'contracts/gloam-vault'
shutil.copytree(ROOT / 'contracts/gloam-vault', target, dirs_exist_ok=True,
                ignore=shutil.ignore_patterns('target', 'tests', 'test_snapshots'))
manifest = target / 'Cargo.toml'
if '[features]' not in manifest.read_text():
    with manifest.open('a') as f:
        f.write('\n[features]\n# The direct two-input send (`transfer2`). On for testnet; a mainnet build turns it off.\n'
                'default = ["direct-transfer2"]\ndirect-transfer2 = []\n')
workspace = BUILD / 'Cargo.toml'
if '"contracts/gloam-vault"' not in workspace.read_text():
    patch(workspace, [('"contracts/pq-verifier"]', '"contracts/pq-verifier", "contracts/gloam-vault"]')])
event = '''#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Combined {
    #[topic]
    pub nullifier0: BytesN<32>,
    pub nullifier1: BytesN<32>,
    pub payment: BytesN<32>,
    pub change: BytesN<32>,
    pub index: u32,
    pub root: BytesN<32>,
}

'''
lib = target / 'src/lib.rs'
patch(lib, [
    ('pub const MAX_PROOF: u32 = 200_000;', f"pub const MAX_PROOF: u32 = {PARAMS.get('max_proof_bytes', 300_000)};"),
    ('pub const MAX_PARTS: u32 = 4;', f"pub const MAX_PARTS: u32 = {PARAMS.get('max_staged_parts', 4)};"),
    ('const KEEP_TTL: u32 = 120 * DAY;', 'const KEEP_TTL: u32 = 1_000_000;'),
    ('const KEEP_THRESHOLD: u32 = 30 * DAY;', 'const KEEP_THRESHOLD: u32 = 500_000;'),
    ('    Verifiers,\n', '    Verifiers,\n    CombineVerifier,\n    RecordCount,\n    Head,\n    Record(BytesN<32>),\n    Prepared2(Address, BytesN<32>),\n'),
    ('        Shielded { commitment,', '        record(&env, Record::Deposit(env.ledger().sequence(), index, root.clone(), commitment.clone(), from.clone(), asset.clone(), amount));\n        Shielded { commitment,'),
    ('        Transferred { nullifier,', '        record(&env, Record::Payment(env.ledger().sequence(), index, new_root.clone(), payment.clone(), change.clone(), soroban_sdk::vec![&env, nullifier.clone()], memo.clone()));\n        Transferred { nullifier,'),
    ('        Unshielded { nullifier,', '        record(&env, Record::Withdrawal(env.ledger().sequence(), nullifier.clone(), asset.clone(), to.clone(), amount, fee));\n        Unshielded { nullifier,'),
    ('    BadLimit = 29,', '    BadLimit = 29,\n    DuplicateInput = 30,\n    PreparedMissing = 31,'),
    ('// ───────────────────────────────────────────────────────────── events', event + '// ───────────────────────────────────────────────────────────── events'),
    ('limits: Vec<Limit>) {', 'limits: Vec<Limit>, combine_verifier: Address) {\n        let cv = VerifierClient::new(&env, &combine_verifier);\n        ensure(&env, cv.circuit() == ' + str(CIRCUIT_ID) + ', Error::WrongVerifier);\n        ensure(&env, cv.ready(), Error::VerifierNotReady);\n        env.storage().instance().set(&Key::CombineVerifier, &combine_verifier);\n        env.storage().instance().set(&Key::Head, &BytesN::from_array(&env, &[0u8; 32]));\n        env.storage().instance().set(&Key::RecordCount, &0u32);'),
    ('    // ───────────────────────────────────────────────────────── cash out', (HERE / 'transfer2.rs').read_text() + '\n    // ───────────────────────────────────────────────────────── cash out'),
])
with lib.open('a') as f:
    f.write('\n' + (HERE / 'archive.rs').read_text())
    f.write('\n' + (HERE / 'transfer2-helpers.rs').read_text())
    f.write('\n' + (HERE / 'transfer2-direct.rs').read_text())
    f.write('\n#[cfg(test)]\nmod combine_tests;\n')
shutil.copy2(HERE / 'vault-tests.rs', target / 'src/combine_tests.rs')
run('stellar', 'contract', 'build', '--package', 'gloam-vault', *FEATURES)
run('cargo', 'test', '--release', '-p', 'gloam-vault', *FEATURES, '--lib', 'combine_tests', '--', '--nocapture', '--test-threads', '1')
