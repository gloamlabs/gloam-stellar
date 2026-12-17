#!/usr/bin/env python3
"""Build the vault's memo-bound transfer circuit (circuit id 5) and its prover files.

    python3 circuits/build.py /path/to/gloam-monorepo /path/to/node_modules-containing-circomlib

Never edits the monorepo, never deploys. Generated sources and binaries stay in ignored
circuits/build/. The run:

1. checks the toolchain: circom 2.1.9 rebuilds the monorepo's transfer circuit to the exact
   .r1cs its prover pins, and transfer_memo.circom keeps every line of that template;
2. compiles transfer_memo.circom (r1cs, sym, witness generator) and runs witness.ts;
3. copies packages/pq-prover, adds circuit 5 (tools/pq_kinds.py) and checks that the copy
   still rebuilds the monorepo's transfer blob byte for byte;
4. builds the blob, checks it encodes the .r1cs exactly, and makes two proofs;
5. builds the prover wasm (paths remapped, as packages/pq-prover/scripts/build-wasm.sh does)
   and lays out build/artifacts like gloam.trade/circuits for GLOAM_ARTIFACTS_DIR, with a
   copy in circuits/artifacts, which the client reads before downloading (the web host does
   not serve these files yet);
6. copies the blob and proofs to fixtures/transfer_memo.* and writes circuits/result.json.

The verifier pins (crates/gloam-pq-verify, contracts/pq-verifier) and the client pins
(tools/client/src/artifacts.ts) are source: compare them with result.json after a rebuild.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
BUILD = HERE / "build"
MONO = Path(sys.argv[1]).resolve()
LIBS = Path(sys.argv[2]).resolve()
sys.path.insert(0, str(ROOT / "tools"))
from keccak import keccak256
from pq_kinds import TRANSFER_MEMO, add_kind, pin_digest, widen_wasm


def run(*args, cwd=HERE, env=None):
    print("+", *map(str, args), flush=True)
    subprocess.run(list(map(str, args)), cwd=cwd, check=True, env=env)


def out(*args, cwd=HERE):
    return subprocess.check_output(list(map(str, args)), cwd=cwd, text=True).strip()


def sha256(p):
    return hashlib.sha256(Path(p).read_bytes()).hexdigest()


def template_lines(text, name):
    body = text.split(f"template {name}(levels) {{", 1)[1].split("component main", 1)[0]
    return [line.strip() for line in body.splitlines() if line.strip() and not line.strip().startswith("//")]


# 1. toolchain and statement
assert "2.1.9" in out("circom", "--version"), "need circom 2.1.9"
circomlib = json.loads((LIBS / "circomlib/package.json").read_text())["version"]
assert circomlib == "2.0.5", f"need circomlib 2.0.5, have {circomlib}"
mono_circuit = MONO / "contracts/circuits/transfer/transfer.circom"
ours = template_lines((HERE / "transfer_memo.circom").read_text(), "TransferMemo")
theirs = template_lines(mono_circuit.read_text(), "Transfer")
at = 0
for line in theirs:
    while at < len(ours) and ours[at] != line:
        at += 1
    assert at < len(ours), f"transfer_memo.circom lost the monorepo line: {line}"
    at += 1

BUILD.mkdir(exist_ok=True)
check = BUILD / "mono-transfer"
check.mkdir(exist_ok=True)
for f in ["transfer/transfer.circom", "common/merkle_poseidon.circom"]:
    (check / f).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(MONO / "contracts/circuits" / f, check / f)
run("circom", "transfer/transfer.circom", "--r1cs", "-o", ".", "-l", LIBS, cwd=check)
mono_prover = MONO / "packages/pq-prover"
assert (check / "transfer.r1cs").read_bytes() == (mono_prover / "circuits/transfer.r1cs").read_bytes(), \
    "this circom does not rebuild the monorepo's transfer.r1cs"

# 2. the circuit
shutil.copy2(HERE / "transfer_memo.circom", BUILD)
shutil.copy2(MONO / "contracts/circuits/common/merkle_poseidon.circom", BUILD)
run("circom", "transfer_memo.circom", "--r1cs", "--wasm", "--sym", "-o", ".", "-l", LIBS, cwd=BUILD)
run("node", HERE / "witness.ts")

# 3. the prover, with circuit 5 added
prover = BUILD / "prover"
prover.mkdir(exist_ok=True)
for file in ["Cargo.toml", "Cargo.lock"]:
    shutil.copy2(mono_prover / file, prover / file)
shutil.copytree(mono_prover / "src", prover / "src", dirs_exist_ok=True)
(prover / "artifacts").mkdir(exist_ok=True)
shutil.copy2(mono_prover / "artifacts/digests.txt", prover / "artifacts/digests.txt")
with (prover / "Cargo.toml").open("a") as f:
    f.write("\n[workspace]\n")
add_kind(prover, *TRANSFER_MEMO)
widen_wasm(prover, 6)
run("cargo", "build", "--locked", "--release", "--bin", "pq-cli", cwd=prover)
cli = prover / "target/release/pq-cli"
rebuilt = BUILD / "mono-transfer/transfer.pqc"
run(cli, "blob", "transfer", mono_prover / "circuits/transfer.r1cs", rebuilt, mono_prover / "circuits/transfer.sym")
assert rebuilt.read_bytes() == (mono_prover / "artifacts/transfer.pqc").read_bytes(), \
    "the patched prover no longer rebuilds the monorepo's transfer blob"

# 4. blob, exact check, proofs
blob_path = BUILD / "transfer_memo.pqc"
run(cli, "blob", "transfer_memo", BUILD / "transfer_memo.r1cs", blob_path, BUILD / "transfer_memo.sym")
checked = out(cli, "check", "transfer_memo", blob_path, BUILD / "transfer_memo.r1cs")
print(checked)
fixtures = BUILD / "fixtures"
run(cli, "fixtures", "transfer_memo", blob_path, BUILD / "transfer_memo.wtns", fixtures)
blob = blob_path.read_bytes()
digest = keccak256(blob).hex()
parts = [keccak256(blob[i:i + 60_000]).hex() for i in range(0, len(blob), 60_000)]

# 5. the prover wasm and the artifact layout
pin_digest(prover, "transfer_memo", digest)
registry = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/src"
env = dict(os.environ, CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS=(
    f"--remap-path-prefix={registry}=/cargo --remap-path-prefix={prover}=/pq-prover --remap-path-prefix={Path.home()}=/home"))
run("cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown", "--lib", cwd=prover, env=env)
artifacts = BUILD / "artifacts"
(artifacts / "pq").mkdir(parents=True, exist_ok=True)
shutil.copy2(prover / "target/wasm32-unknown-unknown/release/gloam_pq.wasm", artifacts / "pq/stellar_prover.wasm")
shutil.copy2(blob_path, artifacts / "pq/transfer_memo.pqc")
shutil.copy2(BUILD / "transfer_memo_js/transfer_memo.wasm", artifacts / "transfer_memo.wasm")
shutil.copytree(artifacts, HERE / "artifacts", dirs_exist_ok=True)

# 6. fixtures and the record
for ext in ["pqc", "proof", "proof2", "pub"]:
    shutil.copy2(fixtures / f"transfer_memo.{ext}", ROOT / f"fixtures/transfer_memo.{ext}")
result = {
    "purpose": "The Stellar vault's private send with the payment message bound into the proof (circuit 5)",
    "monorepo_commit": out("git", "rev-parse", "HEAD", cwd=MONO),
    "stellar_base_commit": out("git", "rev-parse", "HEAD", cwd=ROOT),
    "tools": {"circom": out("circom", "--version").split()[-1], "circomlib": circomlib,
              "rustc": out("rustc", "--version").split()[1]},
    "circuit_sha256": sha256(HERE / "transfer_memo.circom"),
    "r1cs_keccak256": keccak256((BUILD / "transfer_memo.r1cs").read_bytes()).hex(),
    "check": checked,
    "blob_keccak256": digest,
    "blob_bytes": len(blob),
    "blob_part_keccak256": parts,
    "proof_bytes": (fixtures / "transfer_memo.proof").stat().st_size,
    "params": {"mu": 13, "nu": 13, "log_m": 5, "log_k": 8, "t": 85, "log_n": 14, "grind": 20, "n_pub": 5},
    "artifacts_sha256": {
        "pq/stellar_prover.wasm": sha256(artifacts / "pq/stellar_prover.wasm"),
        "pq/transfer_memo.pqc": sha256(artifacts / "pq/transfer_memo.pqc"),
        "transfer_memo.wasm": sha256(artifacts / "transfer_memo.wasm"),
    },
    "witness_checks": json.loads((BUILD / "witness-checks.json").read_text())["checks"],
}
(HERE / "result.json").write_text(json.dumps(result, indent=2) + "\n")
print(json.dumps(result, indent=2))
