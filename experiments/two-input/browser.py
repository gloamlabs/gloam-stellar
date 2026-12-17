"""Build the testnet-only WASM for the same pinned transfer2 statement as run.py."""
import hashlib, json, subprocess
from pathlib import Path

root = Path(__file__).resolve().parent
build = root / "build"
prover = build / "prover"
params = json.loads((build / "result.json").read_text())
expected = json.loads((root / "result.json").read_text())["blob_keccak256"]
if params["blob_keccak256"] != expected:
    raise ValueError("Run the standard two-input build before the browser build")
digests = prover / "artifacts/digests.txt"
lines = [s for s in digests.read_text().splitlines() if not s.startswith("transfer2 ")]
digests.write_text("\n".join(lines + ["transfer2 0x" + expected]) + "\n")
wasm = prover / "src/wasm.rs"
s = wasm.read_text().replace("[Option<Circuit>; 3]", "[Option<Circuit>; 4]").replace(
    "[None, None, None]", "[None, None, None, None]").replace(
    "CircuitKind::from_id(id as u8)", "CircuitKind::from_id(u8::try_from(id).ok()?)")
assert "[Option<Circuit>; 4]" in s and "[None, None, None, None]" in s
wasm.write_text(s)
subprocess.run(["cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown", "--lib"], cwd=prover, check=True)
for file in [prover / "target/wasm32-unknown-unknown/release/gloam_pq.wasm",
             build / "circuit/transfer2.pqc", build / "circuit/transfer2_js/transfer2.wasm"]:
    print(file.name, hashlib.sha256(file.read_bytes()).hexdigest())
