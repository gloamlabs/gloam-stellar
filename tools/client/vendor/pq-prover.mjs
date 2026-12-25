// Vendored from the Gloam monorepo, packages/pq-prover/js/index.mjs (MIT): the JS side of the
// post-quantum prover, which calls the prover compiled to wasm (plain C ABI). One change: the
// Stellar circuits' ids and public input counts (transfer_memo 5, transfer2 6,
// payroll 7) are added below.

// Gloam hash-based proofs (gloam-pq v1) in the browser and Node. See ../DESIGN.md.
// The prover and verifier are the Rust crate compiled to wasm32 (pq_prover.wasm, plain C ABI,
// no imports). Circom witnesses come from the circuit's own witness generator wasm.

export const FIELD_MODULUS = 21888242871839275222246405745257275088548364400416034343698204186575808495617n;
export const CIRCUIT_IDS = Object.freeze({ shield: 1, transfer: 2, unshield: 3, transfer_memo: 5, transfer2: 6, payroll: 7 });
const NUM_PUBLIC = Object.freeze({ shield: 3, transfer: 4, unshield: 5, transfer_memo: 5, transfer2: 6, payroll: 29 });

let ex = null;
let initP = null;
const loaded = new Map(); // circuit -> blob length (the wasm side keeps the parsed circuit)

export async function init(wasmBytes) {
  if (ex) return;
  if (!initP) {
    initP = (async () => {
      let bytes = wasmBytes;
      if (!bytes) {
        const { readFile } = await import("node:fs/promises");
        bytes = await readFile(new URL("./pq_prover.wasm", import.meta.url));
      }
      const { instance } = await WebAssembly.instantiate(bytes, {});
      ex = instance.exports;
    })().catch((e) => {
      initP = null;
      throw e;
    });
  }
  await initP;
}

function idOf(circuit) {
  const id = CIRCUIT_IDS[circuit];
  if (!id) throw new Error(`Unknown circuit ${circuit}.`);
  return id;
}

function copyIn(bytes) {
  const len = bytes.length;
  const ptr = ex.pq_alloc(len);
  new Uint8Array(ex.memory.buffer, ptr, len).set(bytes);
  return [ptr, len];
}

function free([ptr, len]) {
  ex.pq_free(ptr, len);
}

function out() {
  return new Uint8Array(ex.memory.buffer, ex.pq_out_ptr(), ex.pq_out_len()).slice();
}

function words(values) {
  const b = new Uint8Array(32 * values.length);
  values.forEach((v, i) => {
    let x = BigInt(v);
    if (x < 0n || x >= FIELD_MODULUS) throw new Error("A field element is out of range.");
    for (let j = 31; j >= 0; j--) {
      b[32 * i + j] = Number(x & 0xffn);
      x >>= 8n;
    }
  });
  return b;
}

const ERRORS = {
  [-1]: "Unknown circuit.",
  [-2]: "This circuit file is not the pinned one.",
  [-3]: "This circuit file could not be read.",
  [-4]: "Load the circuit first.",
  [-5]: "The witness could not be read.",
  [-6]: "The witness does not satisfy the circuit.",
  [-7]: "The public inputs could not be read.",
};

function check(code) {
  if (code < 0) throw new Error(ERRORS[code] || `Prover error ${code}.`);
  return code;
}

/** Load a circuit blob (artifacts/<circuit>.pqc). Throws unless its Keccak is the pinned digest. */
export async function loadCircuit(circuit, blob) {
  await init();
  const id = idOf(circuit);
  if (loaded.get(circuit) === blob.length) return;
  const a = copyIn(blob);
  try {
    check(ex.pq_load_circuit(id, a[0], a[1]));
  } finally {
    free(a);
  }
  loaded.set(circuit, blob.length);
}

function randomSeed() {
  const s = new Uint8Array(32);
  globalThis.crypto.getRandomValues(s);
  return s;
}

function proveRaw(circuit, witness, seed) {
  const id = idOf(circuit);
  const w = copyIn(words(witness));
  const s = copyIn(seed);
  try {
    check(ex.pq_prove(id, w[0], w[1], s[0]));
  } finally {
    free(w);
    free(s);
  }
  return { proof: out(), publicInputs: witness.slice(1, 1 + NUM_PUBLIC[circuit]).map((x) => BigInt(x)) };
}

/** Prove from a ready witness (wire 0 = 1). Fresh randomness from crypto.getRandomValues. */
export async function proveWitness(circuit, blob, witness) {
  await loadCircuit(circuit, blob);
  return proveRaw(circuit, witness, randomSeed());
}

/**
 * Tests only: the proof for a given 32-byte seed (the native prover gives the same bytes for the
 * same seed). Reusing a seed for two real proofs would break zero knowledge.
 */
export async function proveWitnessWithSeed(circuit, blob, witness, seed) {
  if (!(seed instanceof Uint8Array) || seed.length !== 32) throw new Error("The seed must be 32 bytes.");
  await loadCircuit(circuit, blob);
  return proveRaw(circuit, witness, seed);
}

/** Prove: Circom witness from the circuit's witness generator, then the hash-based prover. */
export async function prove(circuit, blob, witnessGenWasm, input) {
  await loadCircuit(circuit, blob);
  const witness = await calculateWitness(witnessGenWasm, input);
  return proveRaw(circuit, witness, randomSeed());
}

/** Same checks as the Solidity verifier, on the same bytes. Needs loadCircuit (or prove) first. */
export async function verify(circuit, proof, publicInputs) {
  await init();
  const id = idOf(circuit);
  if (!loaded.has(circuit)) throw new Error(ERRORS[-4]);
  let pubs;
  try {
    pubs = words(publicInputs);
  } catch {
    return false;
  }
  const p = copyIn(proof);
  const q = copyIn(pubs);
  try {
    return check(ex.pq_verify(id, p[0], p[1], q[0], q[1])) === 1;
  } finally {
    free(p);
    free(q);
  }
}

export function toHex(proof) {
  let s = "0x";
  for (const b of proof) s += b.toString(16).padStart(2, "0");
  return s;
}

// ---------- Circom witness generator (circom 2.x wasm ABI)

function fnv64(str) {
  let h = 0xcbf29ce484222325n;
  for (let i = 0; i < str.length; i++) {
    h ^= BigInt(str.charCodeAt(i));
    h = (h * 0x100000001b3n) & 0xffffffffffffffffn;
  }
  return [Number(h >> 32n), Number(h & 0xffffffffn)];
}

function flat(v, outArr = []) {
  if (Array.isArray(v)) v.forEach((x) => flat(x, outArr));
  else outArr.push(BigInt(v));
  return outArr;
}

/** Circom witness (wire 0 = 1) for `input`, from the circuit's witness generator wasm. */
export async function calculateWitness(witnessGenWasm, input) {
  let w;
  const { instance } = await WebAssembly.instantiate(witnessGenWasm, {
    runtime: {
      exceptionHandler(code) {
        const why = { 1: "signal not found", 2: "too many signals set", 3: "signal already set", 4: "assert failed", 5: "not enough memory", 6: "input array too short" }[code];
        throw new Error(`Witness generation failed: ${why || "unknown error"}.`);
      },
      printErrorMessage() {},
      writeBufferMessage() {},
      showSharedRWMemory() {},
    },
  });
  w = instance.exports;
  const n32 = w.getFieldNumLen32();
  const read = () => {
    let x = 0n;
    for (let j = n32 - 1; j >= 0; j--) x = (x << 32n) | BigInt(w.readSharedRWMemory(j) >>> 0);
    return x;
  };
  w.getRawPrime();
  if (read() !== FIELD_MODULUS) throw new Error("The witness generator is not for the BN254 field.");
  w.init(1);
  let set = 0;
  for (const [name, value] of Object.entries(input)) {
    const [hi, lo] = fnv64(name);
    const vals = flat(value);
    const size = w.getInputSignalSize(hi, lo);
    if (size < 0) throw new Error(`The circuit has no input ${name}.`);
    if (vals.length !== size) throw new Error(`Input ${name} needs ${size} values.`);
    vals.forEach((v, i) => {
      let x = ((v % FIELD_MODULUS) + FIELD_MODULUS) % FIELD_MODULUS;
      for (let j = 0; j < n32; j++) {
        w.writeSharedRWMemory(j, Number(x & 0xffffffffn));
        x >>= 32n;
      }
      w.setInputSignal(hi, lo, i);
      set++;
    });
  }
  if (set < w.getInputSize()) throw new Error("Not every circuit input is set.");
  const n = w.getWitnessSize();
  const out = new Array(n);
  for (let i = 0; i < n; i++) {
    w.getWitness(i);
    out[i] = read();
  }
  return out;
}
