#!/usr/bin/env python3
"""Build the prover WASM the Stellar apps use: shield, unshield, the memo-bound transfer
(circuit 5), the memo-bound two-input transfer (circuit 6) and the payroll (circuit 7), with the
three new blobs pinned. Run run.py first (it makes the payroll's witness generator).

    python3 browser.py /path/to/gloam-monorepo

Writes build/artifacts/, laid out like gloam.trade/circuits under new file names (browsers
cache the old ones), and prints each file's SHA-256 for the apps' pins.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MONO = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(ROOT / "tools"))
from keccak import keccak256
from pq_kinds import TRANSFER_MEMO, add_kind, patch, pin_digest, widen_wasm

payroll = json.loads((HERE / "result.json").read_text())
two = json.loads((ROOT / "experiments/two-input/result.json").read_text())
memo = json.loads((ROOT / "circuits/result.json").read_text())
built = HERE / "build" / str(payroll["people"])
blob = ROOT / "fixtures/payroll.pqc"
if keccak256(blob.read_bytes()).hex() != payroll["blob_keccak256"]:
    raise ValueError("fixtures/payroll.pqc is not the blob result.json pins")
if (built / "circuit/payroll.pqc").read_bytes() != blob.read_bytes():
    raise ValueError("Run run.py first: its build is not the committed payroll circuit")

prover = HERE / "build/browser-prover"
shutil.rmtree(prover / "src", ignore_errors=True)
(prover / "artifacts").mkdir(parents=True, exist_ok=True)
for file in ["Cargo.toml", "Cargo.lock", "artifacts/digests.txt"]:
    shutil.copy2(MONO / "packages/pq-prover" / file, prover / file)
shutil.copytree(MONO / "packages/pq-prover/src", prover / "src")
with (prover / "Cargo.toml").open("a") as f:
    f.write("\n[workspace]\n")


def rust(params):
    return ", ".join(f"{k}: {params[k]}" for k in ["mu", "nu", "log_m", "log_k", "t", "log_n", "grind"])


add_kind(prover, *TRANSFER_MEMO)
add_kind(prover, "Transfer2", 6, "transfer2", two["params"]["n_pub"], rust(two["params"]))
add_kind(prover, "Payroll", 7, "payroll", payroll["params"]["n_pub"], rust(payroll["params"]))
patch(prover / "src/layout.rs", [("    for i in 1..parts.len().min(3) {", "    for i in (1..parts.len().min(3)).rev() {")])
pin_digest(prover, "transfer_memo", memo["blob_keccak256"])
pin_digest(prover, "transfer2", two["blob_keccak256"])
pin_digest(prover, "payroll", payroll["blob_keccak256"])
widen_wasm(prover, 7)
# The same path remapping as packages/pq-prover/scripts/build-wasm.sh, so the bytes do not
# depend on where the build ran.
registry = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/src"
env = dict(os.environ, CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS=(
    f"--remap-path-prefix={registry}=/cargo --remap-path-prefix={prover}=/pq-prover --remap-path-prefix={Path.home()}=/home"))
subprocess.run(["cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown", "--lib"], cwd=prover, check=True, env=env)

out = HERE / "build/artifacts"
(out / "pq").mkdir(parents=True, exist_ok=True)
for name, src in {
    "pq/stellar-payroll-prover.wasm": prover / "target/wasm32-unknown-unknown/release/gloam_pq.wasm",
    "pq/stellar_payroll.pqc": blob,
    "stellar_payroll.wasm": built / "circuit/payroll_js/payroll.wasm",
}.items():
    shutil.copy2(src, out / name)
    print(name, (out / name).stat().st_size, hashlib.sha256((out / name).read_bytes()).hexdigest())
