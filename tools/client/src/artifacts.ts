// The prover's files, each pinned by SHA-256: the post-quantum prover compiled to wasm, each
// circuit's blob, and each circuit's Circom witness generator. Shield and unshield are Gloam's
// SDK circuits (PQ_ARTIFACTS, CIRCUIT_SHA256); the private send is the Stellar vault's
// memo-bound transfer (circuit 5), and the prover is the monorepo's with that circuit added.
// circuits/build.py builds both and records their hashes in circuits/result.json. They are read
// from a cache directory, filled from a local copy (GLOAM_ARTIFACTS_DIR, laid out like
// gloam.trade/circuits), then the repository's circuits/artifacts (the memo-bound transfer's
// files, until the web host serves them), then https://www.gloam.trade/circuits, and refused
// unless the hash matches.
import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

export type Circuit = "shield" | "transfer_memo" | "unshield";
export const CIRCUITS: readonly Circuit[] = ["shield", "transfer_memo", "unshield"];

type Pinned = { file: string; sha256: string };

export const ARTIFACTS: { prover: Pinned; blob: Record<Circuit, Pinned>; witness: Record<Circuit, Pinned> } = {
  prover: { file: "pq/stellar_prover.wasm", sha256: "9596ae837f037a89a25594c6b71ffd68525d71143f18cdd6f7a3ea2e3c754e66" },
  blob: {
    shield: { file: "pq/shield.pqc", sha256: "65f5a3c55fe865f412f05a0eddd418906b7b59c790dc913b6f3548d6b75a9518" },
    transfer_memo: { file: "pq/transfer_memo.pqc", sha256: "408be08e9b4b8fac7b27fe1aa9c055b57bce4151ad1450d297809b27820aed39" },
    unshield: { file: "pq/unshield.pqc", sha256: "995b295f4bbecd38732b2bf106cc09ee0764c0f111bbff2a8ec0900c70c4f1ba" },
  },
  witness: {
    shield: { file: "shield.wasm", sha256: "58157ec90f8af891acfa998bd599511b4d5cd06803cea32ab28a6eea8a9b2336" },
    transfer_memo: { file: "transfer_memo.wasm", sha256: "6e366bf29f22789a3b4283bbb992b640edf9fb640254ef053f953ee7d8ba566a" },
    unshield: { file: "unshield.wasm", sha256: "84ac0942b1618c6112a10bfe82ff0a62a80b7a14881565781eb513e9e581c480" },
  },
};

export const ARTIFACTS_URL = "https://www.gloam.trade/circuits";

export type ProverFiles = { prover: Uint8Array; blob: Record<Circuit, Uint8Array>; witness: Record<Circuit, Uint8Array> };

const HERE = dirname(fileURLToPath(import.meta.url));
export const DEFAULT_CACHE = join(HERE, "..", "artifacts");
/** The files circuits/build.py made, kept in the repository. */
export const BUNDLED = join(HERE, "..", "..", "..", "circuits", "artifacts");

function sha256(b: Uint8Array): string {
  return createHash("sha256").update(b).digest("hex");
}

async function tryRead(path: string): Promise<Uint8Array | null> {
  try {
    return new Uint8Array(await readFile(path));
  } catch {
    return null;
  }
}

async function one(p: Pinned, opts: { cacheDir: string; localDir?: string; bundledDir: string; baseUrl: string }): Promise<Uint8Array> {
  const cached = join(opts.cacheDir, p.file);
  let bytes = await tryRead(cached);
  if (bytes && sha256(bytes) === p.sha256) return bytes;
  bytes = opts.localDir ? await tryRead(join(opts.localDir, p.file)) : null;
  bytes ??= await tryRead(join(opts.bundledDir, p.file));
  if (!bytes) {
    const res = await fetch(`${opts.baseUrl.replace(/\/+$/, "")}/${p.file}`);
    if (!res.ok) throw new Error(`Could not download ${p.file} (${res.status}).`);
    bytes = new Uint8Array(await res.arrayBuffer());
  }
  if (sha256(bytes) !== p.sha256) throw new Error(`${p.file} is not the pinned file.`);
  await mkdir(dirname(cached), { recursive: true });
  await writeFile(cached, bytes);
  return bytes;
}

export async function loadProverFiles(
  opts: { cacheDir?: string; localDir?: string; bundledDir?: string; baseUrl?: string } = {}
): Promise<ProverFiles> {
  const o = {
    cacheDir: opts.cacheDir ?? DEFAULT_CACHE,
    localDir: opts.localDir ?? process.env.GLOAM_ARTIFACTS_DIR,
    bundledDir: opts.bundledDir ?? BUNDLED,
    baseUrl: opts.baseUrl ?? ARTIFACTS_URL,
  };
  const prover = await one(ARTIFACTS.prover, o);
  const blob = {} as Record<Circuit, Uint8Array>;
  const witness = {} as Record<Circuit, Uint8Array>;
  for (const c of CIRCUITS) {
    blob[c] = await one(ARTIFACTS.blob[c], o);
    witness[c] = await one(ARTIFACTS.witness[c], o);
  }
  return { prover, blob, witness };
}
