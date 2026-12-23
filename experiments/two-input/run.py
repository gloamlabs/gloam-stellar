#!/usr/bin/env python3
"""Build an isolated two-input proof experiment. Never changes upstream source or deploys.

python3 run.py /path/to/gloam-monorepo /path/to/node_modules-containing-circomlib
All generated source, proofs and binaries stay in ignored build/. Source patches below
are deliberately exact so an upstream change fails rather than silently mispatching.
"""
import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BUILD = HERE / "build"
MONO = Path(sys.argv[1]).resolve()
LIBS = Path(sys.argv[2]).resolve()
WIDE_MATRIX = "--wide-matrix" in sys.argv[3:]
# A wider commitment matrix gives shorter opening polynomials, at the cost of
# larger proofs and more staging calls. Both sets use the existing soundness model.
PARAMS = {"mu": 14, "nu": 14, "log_m": 7 if WIDE_MATRIX else 6, "log_k": 7 if WIDE_MATRIX else 8,
          "t": 86 if WIDE_MATRIX else 85, "log_n": 13 if WIDE_MATRIX else 14, "grind": 20}
RUST_PARAMS = ", ".join(f"{k}: {v}" for k, v in PARAMS.items())
MAX_PROOF = 500_000 if WIDE_MATRIX else 300_000
MAX_PARTS = 8 if WIDE_MATRIX else 4
sys.path.insert(0, str(ROOT / "tools"))
from keccak import keccak256
from pq_kinds import TRANSFER_MEMO, add_kind

# Circuit 6: the memo-bound two-input statement. Id 4 was its first version, deployed on
# testnet without the memo input; a new id keeps an old verifier from passing the vault's check.
CIRCUIT_ID = 6
N_PUB = 6


# The compiler and library the deployed circuits were made with: another version can give
# another constraint system, and so another verifier.
CIRCOM = subprocess.check_output(["circom", "--version"], text=True).strip()
assert CIRCOM == "circom compiler 2.1.9", f"needs circom 2.1.9, this is {CIRCOM!r}"
CIRCOMLIB = json.loads((LIBS / "circomlib/package.json").read_text())["version"]
assert CIRCOMLIB == "2.0.5", f"needs circomlib 2.0.5, this is {CIRCOMLIB}"


def run(*args, cwd=HERE):
    print("+", *map(str, args), flush=True)
    subprocess.run(list(map(str, args)), cwd=cwd, check=True)


def patch(path, pairs):
    text = path.read_text()
    for before, after in pairs:
        assert text.count(before) == 1, (path, before, text.count(before))
        text = text.replace(before, after)
    path.write_text(text)


def copy_sources(src, dst):
    shutil.copytree(src, dst, dirs_exist_ok=True, ignore=shutil.ignore_patterns("target", "test_snapshots", "tests", "__pycache__"))


BUILD.mkdir(exist_ok=True)
circuit = BUILD / "circuit"
circuit.mkdir(exist_ok=True)
shutil.copy2(HERE / "transfer2.circom", circuit)
shutil.copy2(MONO / "contracts/circuits/common/merkle_poseidon.circom", circuit)
run("circom", "transfer2.circom", "--r1cs", "--wasm", "--sym", "--O2", "-l", LIBS, cwd=circuit)
run("node", HERE / "witness.ts")

prover = BUILD / "prover"
prover.mkdir(exist_ok=True)
for file in ["Cargo.toml", "Cargo.lock"]:
    shutil.copy2(MONO / "packages/pq-prover" / file, prover / file)
copy_sources(MONO / "packages/pq-prover/src", prover / "src")
(prover / "artifacts").mkdir(exist_ok=True)
shutil.copy2(MONO / "packages/pq-prover/artifacts/digests.txt", prover / "artifacts/digests.txt")
with (prover / "Cargo.toml").open("a") as f:
    f.write('\n[workspace]\n\n[[bin]]\nname = "experiment-security"\npath = "src/bin/experiment_security.rs"\n')
# The memo-bound one-input transfer (circuits/build.py) too, so browser.py builds one prover
# for every circuit the Stellar apps use.
add_kind(prover, *TRANSFER_MEMO)
add_kind(prover, "Transfer2", CIRCUIT_ID, "transfer2", N_PUB, RUST_PARAMS)
# The upstream grouping stops at trees[0], swallowing its 20 repeated hashers.
# Prefer the inner component at the same supported depth. This changes only the
# row/column permutation; the blob-vs-R1CS check below must still pass exactly.
if "--raw-layout" not in sys.argv[3:]:
    patch(prover / "src/layout.rs", [
        ("    for i in 1..parts.len().min(3) {", "    for i in (1..parts.len().min(3)).rev() {"),
    ])
(prover / "src/bin/experiment_security.rs").write_text('''fn main() {
    let p = gloam_pq::CircuitKind::Transfer2.params();
    p.check();
    let r = gloam_pq::security::report(&p);
    assert!(r.total_bits >= 100.0);
    println!("Existing model: {:.4} soundness bits; queries {:.4}, grind {:.0}. Not an independent security review.", r.total_bits, r.query_bits, r.grind_bits);
}
''')
run("cargo", "build", "--release", "--bin", "pq-cli", "--bin", "experiment-security", cwd=prover)
cli = prover / "target/release/pq-cli"
run(prover / "target/release/experiment-security")
run(cli, "blob", "transfer2", circuit / "transfer2.r1cs", circuit / "transfer2.pqc", circuit / "transfer2.sym")
run(cli, "check", "transfer2", circuit / "transfer2.pqc", circuit / "transfer2.r1cs")
fixtures = BUILD / "fixtures"
run(cli, "fixtures", "transfer2", circuit / "transfer2.pqc", circuit / "transfer2.wtns", fixtures)
run(cli, "bench", "transfer2", circuit / "transfer2.pqc", circuit / "transfer2.wtns", "3")

blob = (fixtures / "transfer2.pqc").read_bytes()
digest = keccak256(blob).hex()
committed = (ROOT / "crates/gloam-pq-verify/src/verify.rs").read_text()
if "Circuit::Transfer2" in committed:
    # The committed verifier (crates/gloam-pq-verify, contracts/pq-verifier) already pins circuit 6.
    # Check it pins this blob instead of patching a copy; measure with `make costs`.
    assert f'Circuit::Transfer2 => hex32(b"{digest}")' in committed, "the committed verifier pins another transfer2 blob"
    assert f"Circuit::Transfer2 => {len(blob)}," in committed, "the committed verifier pins another transfer2 size"
    measurement = "see the committed verifier (make costs)"
else:
    # Build a separate copy of the Soroban verifier with the two-input circuit pinned as well.
    # No new circuit or increased proof limit is enabled in the ordinary build.
    soroban = BUILD / "soroban"
    soroban.mkdir(exist_ok=True)
    for file in ["Cargo.toml", "Cargo.lock"]:
        shutil.copy2(ROOT / file, soroban / file)
    copy_sources(ROOT / ".cargo", soroban / ".cargo")
    copy_sources(ROOT / "crates/gloam-pq-verify", soroban / "crates/gloam-pq-verify")
    copy_sources(ROOT / "contracts/pq-verifier", soroban / "contracts/pq-verifier")
    patch(soroban / "Cargo.toml", [
        ('members = ["crates/gloam-pq-verify", "contracts/pq-verifier", "contracts/pq-bench", "contracts/gloam-vault"]', 'members = ["crates/gloam-pq-verify", "contracts/pq-verifier"]'),
    ])
    part_digests = [keccak256(blob[i:i+60000]).hex() for i in range(0, len(blob), 60000)]
    patch(soroban / "crates/gloam-pq-verify/src/verify.rs", [
        ("    Unshield,\n", "    Unshield,\n    Transfer2,\n"),
        ("            Circuit::Unshield => 3,", f"            Circuit::Unshield => 3,\n            Circuit::Transfer2 => {CIRCUIT_ID},"),
        ("            3 => Some(Circuit::Unshield),", f"            3 => Some(Circuit::Unshield),\n            {CIRCUIT_ID} => Some(Circuit::Transfer2),"),
        ("            Circuit::Unshield => Params {", f"            Circuit::Transfer2 => Params {{ {RUST_PARAMS}, n_pub: {N_PUB} }},\n            Circuit::Unshield => Params {{"),
        ("            Circuit::Unshield => hex32(", f'            Circuit::Transfer2 => hex32(b"{digest}"),\n            Circuit::Unshield => hex32('),
        ("            Circuit::Unshield => 103_168,", f"            Circuit::Unshield => 103_168,\n            Circuit::Transfer2 => {len(blob)},"),
        ("    let mut beta = [Fr::ONE; 40];", "    let mut beta = vec![Fr::ONE; rows_n];"),
        ("    let mut col = [Raw::ZERO; 40];", "    let mut col = vec![Raw::ZERO; rows_n];"),
    ])
    # Use the existing blocked polynomial evaluator for BG, preserving every field
    # operation's mathematical result and all proof parameters/checks. --horner is
    # retained for an exact reference comparison on the same fixtures.
    if "--horner" not in sys.argv[3:]:
        patch(soroban / "crates/gloam-pq-verify/src/verify.rs", [
            ("let bgs = horner(&bg, &eta_inv);", "let bgs = Fr::eval(&bg, &eta_inv);"),
        ])
    parts_rust = ', '.join(f'b"{h}"' for h in part_digests)
    patch(soroban / "contracts/pq-verifier/src/lib.rs", [
        ("pub const MAX_PROOF: u32 = 200_000;", f"pub const MAX_PROOF: u32 = {MAX_PROOF};"),
        ("        if index >= 4 {", f"        if index >= {MAX_PARTS} {{"),
        ("        if parts > 4 {", f"        if parts > {MAX_PARTS} {{"),
        ("const KEEP_TTL: u32 = 3_000_000;", "const KEEP_TTL: u32 = 1_000_000;"),
        ("const KEEP_THRESHOLD: u32 = 2_073_600;", "const KEEP_THRESHOLD: u32 = 500_000;"),
        ("pub fn part_digests(c: Circuit)", f"const TRANSFER2_PARTS: [&[u8; 64]; {len(part_digests)}] = [{parts_rust}];\n\npub fn part_digests(c: Circuit)"),
        ("        Circuit::Unshield => &UNSHIELD_PARTS,", "        Circuit::Unshield => &UNSHIELD_PARTS,\n        Circuit::Transfer2 => &TRANSFER2_PARTS,"),
    ])
    copy_sources(fixtures, soroban / "fixtures")
    tests = soroban / "contracts/pq-verifier/tests"
    tests.mkdir(exist_ok=True)
    shutil.copy2(HERE / "meter.rs", tests / "meter.rs")
    run("stellar", "contract", "build", "--package", "gloam-pq-verifier", cwd=soroban)
    run("cargo", "test", "--release", "-p", "gloam-pq-verifier", "--test", "meter", "--", "--nocapture", "--test-threads", "1", cwd=soroban)

    measurement = json.loads((soroban / "meter.json").read_text())

manifest = {
    "purpose": "Separate testnet prototype; no default vault or production integration",
    "circuit_id": CIRCUIT_ID,
    "variant": "wide-matrix" if WIDE_MATRIX else "balanced",
    "blocked_bg_evaluation": "--horner" not in sys.argv[3:],
    "max_proof_bytes": MAX_PROOF,
    "max_staged_parts": MAX_PARTS,
    "nested_component_grouping": "--raw-layout" not in sys.argv[3:],
    "monorepo_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=MONO, text=True).strip(),
    "stellar_base_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
    "circuit_sha256": hashlib.sha256((HERE / "transfer2.circom").read_bytes()).hexdigest(),
    "blob_keccak256": digest,
    "blob_bytes": len(blob),
    "proof_bytes": (fixtures / "transfer2.proof").stat().st_size,
    "params": {**PARAMS, "n_pub": N_PUB},
    "measurement": measurement,
    "witness_checks": json.loads((circuit / "witness-checks.json").read_text())["checks"],
}
(BUILD / "result.json").write_text(json.dumps(manifest, indent=2) + "\n")
print(json.dumps(manifest, indent=2))
