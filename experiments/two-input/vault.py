#!/usr/bin/env python3
"""Build the two-input vault and run its two-input tests.

This script used to copy contracts/gloam-vault into build/ and patch the two-input send, the
history archive and the combine verifier into it. That source is now contracts/gloam-vault
itself (transfer2.rs, archive.rs and the helpers here are kept as the record of how it was made),
and the testnet deployment is reproduced by its `testnet` feature (tools/mainnet_build.py
--testnet checks the code hash). No contracts are deployed.

    python3 vault.py            the testnet build: prepare2, settle2 and the direct transfer2
    python3 vault.py --mainnet  the mainnet build, without the direct transfer2
"""
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FEATURES = [] if '--mainnet' in sys.argv[1:] else ['--features', 'testnet']


def run(*args):
    print('+', *args, flush=True)
    subprocess.run(list(args), cwd=ROOT, check=True)


# The tests load both contracts' wasm, so build the verifier (circuit 6 pinned) as well.
run('stellar', 'contract', 'build', '--package', 'gloam-pq-verifier', *FEATURES)
run('stellar', 'contract', 'build', '--package', 'gloam-vault', *FEATURES)
run('cargo', 'test', '--release', '-p', 'gloam-vault', *FEATURES, '--lib', 'combine_tests', '--', '--nocapture', '--test-threads', '1')
