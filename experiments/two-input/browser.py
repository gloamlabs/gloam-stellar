"""Build the testnet prover WASM the Stellar apps use: one prover for shield, unshield, the
memo-bound transfer (circuit 5, circuits/build.py) and the memo-bound two-input transfer
(circuit 6, run.py), with both new blobs pinned. Run circuits/build.py and run.py first.

Writes build/artifacts/, laid out like gloam.trade/circuits under new file names (browsers
cache the old names), and prints each file's SHA-256 for the apps' pins.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

root = Path(__file__).resolve().parent
repo = root.parents[1]
build = root / "build"
prover = build / "prover"
sys.path.insert(0, str(repo / "tools"))
from keccak import keccak256
from pq_kinds import pin_digest, widen_wasm

params = json.loads((build / "result.json").read_text())
expected = json.loads((root / "result.json").read_text())["blob_keccak256"]
if params["blob_keccak256"] != expected:
    raise ValueError("Run the standard two-input build before the browser build")
memo = json.loads((repo / "circuits/result.json").read_text())
memo_blob = repo / "fixtures/transfer_memo.pqc"
if keccak256(memo_blob.read_bytes()).hex() != memo["blob_keccak256"]:
    raise ValueError("fixtures/transfer_memo.pqc is not the blob circuits/result.json pins")

pin_digest(prover, "transfer_memo", memo["blob_keccak256"])
pin_digest(prover, "transfer2", expected)
if "[Option<Circuit>; 6]" not in (prover / "src/wasm.rs").read_text():
    widen_wasm(prover, 6)
# The same path remapping as packages/pq-prover/scripts/build-wasm.sh, so the bytes do not
# depend on where the build ran.
registry = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/src"
env = dict(os.environ, CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS=(
    f"--remap-path-prefix={registry}=/cargo --remap-path-prefix={prover}=/pq-prover --remap-path-prefix={Path.home()}=/home"))
subprocess.run(["cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown", "--lib"], cwd=prover, check=True, env=env)

out = build / "artifacts"
(out / "pq").mkdir(parents=True, exist_ok=True)
files = {
    "pq/stellar-memo-prover.wasm": prover / "target/wasm32-unknown-unknown/release/gloam_pq.wasm",
    "pq/transfer_memo.pqc": memo_blob,
    "transfer_memo.wasm": repo / "circuits/build/transfer_memo_js/transfer_memo.wasm",
    "pq/transfer2_memo.pqc": build / "circuit/transfer2.pqc",
    "transfer2_memo.wasm": build / "circuit/transfer2_js/transfer2.wasm",
}
for name, src in files.items():
    shutil.copy2(src, out / name)
    print(name, hashlib.sha256((out / name).read_bytes()).hexdigest())
