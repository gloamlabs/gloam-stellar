#!/usr/bin/env python3
"""Build the vault, the verifier, the exit and its factory from this commit and record what a
deploy must match.

    python3 tools/mainnet_build.py            the mainnet build: writes deploy/mainnet/build.json
    python3 tools/mainnet_build.py --testnet  the same source with the `testnet` feature, against
                                              the 17 December app vault
                                              (experiments/two-input/previous-testnet.json):
                                              equal at a98cb22 only, since keep() changed

The mainnet build also says whether the testnet app vault (experiments/two-input/app-testnet.json,
deployed by tools/client/src/deploy-app-testnet.ts) runs it.

The mainnet vault must not export the direct two-input send (`transfer2`), only the prepared
path (`prepare2`, `settle2`). One verifier build serves every circuit (1, 3, 5, 6 and 7), one
instance per circuit. Nothing here deploys or signs.
"""
import hashlib
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WASM = ROOT / "target/wasm32v1-none/release"
TESTNET = "--testnet" in sys.argv[1:]
FEATURES = ["--features", "testnet"] if TESTNET else []


def out(*args):
    return subprocess.check_output(list(args), cwd=ROOT, text=True).strip()


def build(package):
    print("+ stellar contract build --package", package, *FEATURES, flush=True)
    subprocess.run(["stellar", "contract", "build", "--package", package, *FEATURES], cwd=ROOT, check=True)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def functions(path):
    spec = json.loads(out("stellar", "contract", "info", "interface", "--wasm", str(path), "--output", "json"))
    names = set()
    for entry in spec:
        f = entry.get("function_v0") if isinstance(entry, dict) else None
        if f:
            names.add(f["name"])
    return names


build("gloam-pq-verifier")
verifier = WASM / "gloam_pq_verifier.wasm"
verifier_hash = sha256(verifier)
build("gloam-vault")
vault = WASM / "gloam_vault.wasm"
vault_hash = sha256(vault)
exported = functions(vault)
for needed in ["shield", "transfer", "prepare2", "settle2", "prepare_many", "settle_many", "unshield", "history", "keep"]:
    assert needed in exported, f"the vault does not export {needed}"

if TESTNET:
    deployed = json.loads((ROOT / "experiments/two-input/previous-testnet.json").read_text())
    assert "transfer2" in exported, "the testnet build exports the direct two-input send"
    print(f"vault    {vault_hash} (testnet {deployed['code_hash']})")
    print(f"verifier {verifier_hash} (testnet {deployed['verifier_code_hash']})")
    if vault_hash != deployed["code_hash"] or verifier_hash != deployed["verifier_code_hash"]:
        sys.exit("Not the 17 December testnet code: a98cb22 is the last commit that gives it.")
    print("Same code as the testnet deployment.")
    sys.exit(0)

assert "transfer2" not in exported, "the mainnet vault must not export the direct two-input send"
exits = {}
for name, package, needed in [("exit", "gloam-exit", {"burn", "terms"}), ("exit_factory", "gloam-exit-factory", {"address", "send", "config"})]:
    build(package)
    path = WASM / (package.replace("-", "_") + ".wasm")
    names = functions(path)
    assert names == needed | {"__constructor"}, f"{package} exports {sorted(names)}"
    exits[name] = {"file": str(path.relative_to(ROOT)), "sha256": sha256(path), "bytes": path.stat().st_size, "functions": sorted(names)}
dirty = out("git", "status", "--porcelain", "--untracked-files=no") != ""
record = {
    "purpose": "Mainnet build. A deploy uploads exactly these files; check both hashes first.",
    "commit": out("git", "rev-parse", "HEAD"),
    "dirty": dirty,
    "stellar_cli": out("stellar", "--version").splitlines()[0],
    "rustc": out("rustc", "--version"),
    "vault": {"file": "target/wasm32v1-none/release/gloam_vault.wasm", "sha256": vault_hash,
              "bytes": vault.stat().st_size, "functions": sorted(exported)},
    "verifier": {"file": "target/wasm32v1-none/release/gloam_pq_verifier.wasm", "sha256": verifier_hash,
                 "bytes": verifier.stat().st_size, "circuits": [1, 3, 5, 6, 7]},
    **exits,
}
dest = ROOT / "deploy/mainnet/build.json"
dest.parent.mkdir(parents=True, exist_ok=True)
dest.write_text(json.dumps(record, indent=2) + "\n")
print(json.dumps(record, indent=2))
app_file = ROOT / "experiments/two-input/app-testnet.json"
app = json.loads(app_file.read_text()) if app_file.exists() else {}
if (app.get("code_hash"), app.get("verifier_code_hash")) == (vault_hash, verifier_hash):
    print(f"The testnet app vault {app['contract']} runs this build.")
else:
    print("The testnet app vault runs other code: rehearse this build (make rehearse-testnet) and deploy it there first.",
          file=sys.stderr)
if dirty:
    print("Built from uncommitted changes: commit, then build again before a deploy.", file=sys.stderr)
