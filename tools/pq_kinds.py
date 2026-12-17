"""Add circuits to a copy of the monorepo's prover (packages/pq-prover). Never edits the monorepo.

Used by circuits/build.py (the vault's memo-bound transfer) and experiments/two-input/run.py
(the two-input transfer). Each patch must match exactly once, so an upstream change fails here
instead of being patched in the wrong place.

The prover's wasm keeps loaded circuits in an array indexed by id - 1; `widen_wasm` sizes it for
the largest id. Ids already in use: 1 shield, 2 transfer (EVM), 3 unshield, 4 the first two-input
experiment (deployed on testnet, never memo-bound). New statements get new ids so a proof's
circuit id byte and a verifier's `circuit()` always name one statement.
"""
from pathlib import Path


def patch(path, pairs):
    text = Path(path).read_text()
    for before, after in pairs:
        assert text.count(before) == 1, (path, before, text.count(before))
        text = text.replace(before, after)
    Path(path).write_text(text)


def add_kind(prover, variant, cid, name, n_pub, params):
    """Add CircuitKind::<variant> with id `cid`, CLI name `name`, `n_pub` public inputs and
    `params` (the Rust fields of Params, e.g. "mu: 13, nu: 13, ...")."""
    patch(Path(prover) / "src/circuit.rs", [
        ("    Unshield,\n", f"    Unshield,\n    {variant},\n"),
        ("            CircuitKind::Unshield => 3,", f"            CircuitKind::Unshield => 3,\n            CircuitKind::{variant} => {cid},"),
        ("            3 => Some(CircuitKind::Unshield),", f"            3 => Some(CircuitKind::Unshield),\n            {cid} => Some(CircuitKind::{variant}),"),
        ('            CircuitKind::Unshield => "unshield",', f'            CircuitKind::Unshield => "unshield",\n            CircuitKind::{variant} => "{name}",'),
        ('            "unshield" => Some(CircuitKind::Unshield),', f'            "unshield" => Some(CircuitKind::Unshield),\n            "{name}" => Some(CircuitKind::{variant}),'),
        ("            CircuitKind::Unshield => 5,", f"            CircuitKind::Unshield => 5,\n            CircuitKind::{variant} => {n_pub},"),
        ("            CircuitKind::Transfer | CircuitKind::Unshield => {", f"            CircuitKind::{variant} => Params {{ {params} }},\n            CircuitKind::Transfer | CircuitKind::Unshield => {{"),
    ])


def widen_wasm(prover, max_id):
    """Let the wasm build hold circuits with ids up to `max_id`."""
    nones = ", ".join(["None"] * max_id)
    patch(Path(prover) / "src/wasm.rs", [
        ("[Option<Circuit>; 3]", f"[Option<Circuit>; {max_id}]"),
        ("RefCell::new([None, None, None])", f"RefCell::new([{nones}])"),
        ("CircuitKind::from_id(id as u8)", "CircuitKind::from_id(u8::try_from(id).ok()?)"),
    ])


def pin_digest(prover, name, digest_hex):
    """Pin a blob digest for `name` in the copy's artifacts/digests.txt (the wasm loads only pinned blobs)."""
    path = Path(prover) / "artifacts/digests.txt"
    lines = [s for s in path.read_text().splitlines() if s.split(" ")[0] != name]
    path.write_text("\n".join(lines + [f"{name} 0x{digest_hex}"]) + "\n")


# The one-input transfer's parameters (packages/pq-prover CircuitKind::Transfer), for the
# memo-bound transfer: the same constraint system plus one public input and one constraint.
TRANSFER_PARAMS = "mu: 13, nu: 13, log_m: 5, log_k: 8, t: 85, log_n: 14, grind: 20"
TRANSFER_MEMO = ("TransferMemo", 5, "transfer_memo", 5, TRANSFER_PARAMS)
