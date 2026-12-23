#!/usr/bin/env python3
"""Build the payroll proof (circuit 7) and measure it. Never changes the monorepo, never deploys.

    python3 run.py /path/to/gloam-monorepo /path/to/node_modules-containing-circomlib [people]

Everything generated stays in ignored build/<people>/. Patches must match exactly, so an
upstream change fails here instead of being patched in the wrong place.
"""
import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MONO = Path(sys.argv[1]).resolve()
LIBS = Path(sys.argv[2]).resolve()
PEOPLE = int(sys.argv[3]) if len(sys.argv) > 3 else 25
BUILD = HERE / "build" / str(PEOPLE)
CIRCUIT_ID = 7
N_PUB = PEOPLE + 4
# The two-input transfer's parameters (circuit 6): the same size of constraint system.
PARAMS = {"mu": 14, "nu": 14, "log_m": 6, "log_k": 8, "t": 85, "log_n": 14, "grind": 20}
RUST_PARAMS = ", ".join(f"{k}: {v}" for k, v in PARAMS.items())
sys.path.insert(0, str(ROOT / "tools"))
from keccak import keccak256
from pq_kinds import add_kind, patch


# The compiler and library the deployed circuits were made with: another version can give
# another constraint system, and so another verifier.
CIRCOM = subprocess.check_output(["circom", "--version"], text=True).strip()
assert CIRCOM == "circom compiler 2.1.9", f"needs circom 2.1.9, this is {CIRCOM!r}"
CIRCOMLIB = json.loads((LIBS / "circomlib/package.json").read_text())["version"]
assert CIRCOMLIB == "2.0.5", f"needs circomlib 2.0.5, this is {CIRCOMLIB}"


def run(*args, cwd=HERE):
    print("+", *map(str, args), flush=True)
    subprocess.run(list(map(str, args)), cwd=cwd, check=True)


circuit = BUILD / "circuit"
circuit.mkdir(parents=True, exist_ok=True)
(circuit / "payroll.circom").write_text((HERE / "payroll.circom").read_text()
    + f"\ncomponent main {{public [root, nullifier, payments, change, memo]}} = Payroll(20, {PEOPLE});\n")
shutil.copy2(MONO / "contracts/circuits/common/merkle_poseidon.circom", circuit)
run("circom", "payroll.circom", "--r1cs", "--wasm", "--sym", "--O2", "-l", LIBS, cwd=circuit)
run("node", HERE / "witness.ts", circuit, PEOPLE)

prover = BUILD / "prover"
prover.mkdir(exist_ok=True)
for file in ["Cargo.toml", "Cargo.lock"]:
    shutil.copy2(MONO / "packages/pq-prover" / file, prover / file)
shutil.copytree(MONO / "packages/pq-prover/src", prover / "src", dirs_exist_ok=True)
(prover / "artifacts").mkdir(exist_ok=True)
shutil.copy2(MONO / "packages/pq-prover/artifacts/digests.txt", prover / "artifacts/digests.txt")
with (prover / "Cargo.toml").open("a") as f:
    f.write('\n[workspace]\n\n[[bin]]\nname = "experiment-security"\npath = "src/bin/experiment_security.rs"\n')
add_kind(prover, "Payroll", CIRCUIT_ID, "payroll", N_PUB, RUST_PARAMS)
# As experiments/two-input: group the Merkle path's repeated hashers, not the whole path.
patch(prover / "src/layout.rs", [("    for i in 1..parts.len().min(3) {", "    for i in (1..parts.len().min(3)).rev() {")])
(prover / "src/bin/experiment_security.rs").write_text('''fn main() {
    let p = gloam_pq::CircuitKind::Payroll.params();
    p.check();
    let r = gloam_pq::security::report(&p);
    assert!(r.total_bits >= 100.0);
    println!("Existing model: {:.4} soundness bits; queries {:.4}, grind {:.0}. Not an independent security review.", r.total_bits, r.query_bits, r.grind_bits);
}
''')
run("cargo", "build", "--release", "--bin", "pq-cli", "--bin", "experiment-security", cwd=prover)
cli = prover / "target/release/pq-cli"
run(prover / "target/release/experiment-security")
run(cli, "blob", "payroll", circuit / "payroll.r1cs", circuit / "payroll.pqc", circuit / "payroll.sym")
run(cli, "check", "payroll", circuit / "payroll.pqc", circuit / "payroll.r1cs")
fixtures = BUILD / "fixtures"
run(cli, "fixtures", "payroll", circuit / "payroll.pqc", circuit / "payroll.wtns", fixtures)
run(cli, "bench", "payroll", circuit / "payroll.pqc", circuit / "payroll.wtns", "3")
run(cli, "prove", "payroll", circuit / "payroll.pqc", circuit / "payroll-few.wtns", fixtures / "payroll-few.proof")
for name in ["payroll-few.pub", "payroll-state.pub"]:
    shutil.copy2(circuit / name, fixtures / name)
blob = (fixtures / "payroll.pqc").read_bytes()
result = {
    "circuit_id": CIRCUIT_ID, "people": PEOPLE,
    "circuit_sha256": hashlib.sha256((HERE / "payroll.circom").read_bytes()).hexdigest(),
    "blob_keccak256": keccak256(blob).hex(), "blob_bytes": len(blob),
    "blob_part_keccak256": [keccak256(blob[i:i + 60_000]).hex() for i in range(0, len(blob), 60_000)],
    "proof_bytes": (fixtures / "payroll.proof").stat().st_size,
    "params": {**PARAMS, "n_pub": N_PUB},
    "witness_checks": json.loads((circuit / "witness-checks.json").read_text())["checks"],
}
(BUILD / "result.json").write_text(json.dumps(result, indent=2) + "\n")
print(json.dumps({k: v for k, v in result.items() if k != "witness_checks"}, indent=2))
