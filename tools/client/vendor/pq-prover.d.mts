// Vendored from the Gloam monorepo, packages/pq-prover/js/index.d.ts (MIT), with the Stellar
// circuits (transfer_memo, id 5; transfer2, id 6; payroll, id 7) added to PqCircuit.

/** Gloam hash-based proofs (gloam-pq v1). See ../DESIGN.md. */
export type PqCircuit = "shield" | "transfer" | "unshield" | "transfer_memo" | "transfer2" | "payroll";

/** BN254 scalar field modulus. Every public input and field element in a proof is below it. */
export declare const FIELD_MODULUS: bigint;

/** Circuit ids written in proof byte 4. */
export declare const CIRCUIT_IDS: Readonly<Record<PqCircuit, number>>;

/**
 * Load the prover/verifier wasm. In the browser pass the bytes (or a URL fetch result);
 * in Node the default reads js/pq_prover.wasm next to this file.
 */
export declare function init(wasmBytes?: Uint8Array | ArrayBuffer): Promise<void>;

/**
 * Load a circuit blob (packages/pq-prover/artifacts/<circuit>.pqc, the bytes the verifier's data
 * contracts hold). Throws unless its Keccak is the pinned digest (artifacts/digests.txt).
 */
export declare function loadCircuit(circuit: PqCircuit, blob: Uint8Array): Promise<void>;

/**
 * Prove. Runs the Circom witness generator on `input`, then the hash-based prover.
 * publicInputs are in the vault's order (same as snarkjs publicSignals today).
 */
export declare function prove(
  circuit: PqCircuit,
  blob: Uint8Array,
  witnessGenWasm: Uint8Array,
  input: Record<string, unknown>,
): Promise<{ proof: Uint8Array; publicInputs: bigint[] }>;

/** Same checks as the Solidity verifier, on the same bytes. Needs loadCircuit (or prove) first. */
export declare function verify(circuit: PqCircuit, proof: Uint8Array, publicInputs: bigint[]): Promise<boolean>;

/** Circom witness (wire 0 = 1) for `input`, from the circuit's witness generator wasm. */
export declare function calculateWitness(witnessGenWasm: Uint8Array, input: Record<string, unknown>): Promise<bigint[]>;

/** Prove from a ready witness (wire 0 = 1). */
export declare function proveWitness(
  circuit: PqCircuit,
  blob: Uint8Array,
  witness: bigint[],
): Promise<{ proof: Uint8Array; publicInputs: bigint[] }>;

/**
 * Tests only: the proof for a given 32-byte seed (the native prover gives the same bytes for the
 * same seed). Reusing a seed for two real proofs breaks zero knowledge.
 */
export declare function proveWitnessWithSeed(
  circuit: PqCircuit,
  blob: Uint8Array,
  witness: bigint[],
  seed: Uint8Array,
): Promise<{ proof: Uint8Array; publicInputs: bigint[] }>;

/** Proof as 0x hex, for contract calls. */
export declare function toHex(proof: Uint8Array): `0x${string}`;
