// Sending Soroban transactions: simulate, assemble, sign, send, wait, and record what each one
// cost (size, declared resources, fee charged). Every call here is signed by the transaction's
// source account, which also authorizes the call (no separate auth entries to sign).
import {
  Address,
  Keypair,
  Operation,
  rpc,
  scValToNative,
  TransactionBuilder,
  xdr,
  type Transaction,
} from "@stellar/stellar-sdk";
import { busy } from "./busy.ts";

export type NetworkConfig = { name: string; rpcUrl: string; passphrase: string; friendbot?: string };

export const TESTNET: NetworkConfig = {
  name: "testnet",
  rpcUrl: "https://soroban-testnet.stellar.org",
  passphrase: "Test SDF Network ; September 2015",
  friendbot: "https://friendbot.stellar.org",
};

/** One sent transaction, as recorded in testnet/vault/summary.json. */
export type TxRecord = {
  step: string;
  hash: string;
  ledger: number;
  /** The signed envelope's size in bytes (the network's limit is 132,096). */
  tx_bytes: number;
  /** Resources declared from simulation; the network's limit is 400,000,000 instructions. */
  instructions: number;
  disk_read_bytes: number;
  write_bytes: number;
  read_entries: number;
  write_entries: number;
  /** Stroops (1 XLM = 10,000,000). */
  fee_charged: number;
  non_refundable_resource_fee: number;
  refundable_resource_fee: number;
  rent_fee: number;
};

type InvokeOptions = {
  extraInstructions?: number;
  /** Save this hash durably before sending. A rejected write aborts broadcast. */
  beforeBroadcast?: (hash: string) => Promise<void>;
  /**
   * If the transaction fails on chain because the ledger moved between its simulation and its
   * inclusion (it touched an entry outside its declared footprint, or needed more resources
   * than it declared), simulate it again against the new state and send it once more. Only
   * for a call whose failure undoes everything it did, such as the vault's final spending
   * call: its staged proof parts are still in place, so only that call is repeated. A
   * contract error (a spent note, an unknown root) is never retried.
   */
  resendIfStale?: boolean;
};

export type Sent = { record: TxRecord; returnValue?: xdr.ScVal };

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The transaction's result code and each operation's host-function result code. */
export function resultCodes(result: xdr.TransactionResult | undefined): string[] {
  const codes: string[] = [];
  const r = result?.result;
  if (!r) return codes;
  codes.push(r.type);
  for (const op of "results" in r ? r.results : []) {
    if (op.type === "opInner" && op.tr.type === "invokeHostFunction") codes.push(op.tr.invokeHostFunctionResult.type);
  }
  return codes;
}

/** Every diagnostic event's topics and data as text, for classifying a failure. */
export function diagnosticText(events: xdr.DiagnosticEvent[] | undefined): string {
  const text = (v: xdr.ScVal) => {
    try {
      return JSON.stringify(scValToNative(v), (_, x) => (typeof x === "bigint" ? x.toString() : x));
    } catch {
      return v.type;
    }
  };
  return (events ?? [])
    .map((e) => {
      try {
        const body = e.event.body.v0;
        return [...body.topics.map(text), text(body.data)].join(" ");
      } catch {
        return "";
      }
    })
    .join("\n");
}

/**
 * Whether a transaction that failed on chain may have failed only because the ledger moved
 * after it was simulated, so that a fresh simulation can succeed: it needed more than its
 * declared resources, touched a ledger entry outside its declared footprint, or found an entry
 * archived that a new simulation would restore. Without diagnostic events a trap cannot be
 * told apart, so it counts too. A contract's own error (a spent note, an unknown root) never
 * does. Nothing is resent unless the new simulation succeeds against the new state.
 */
export function isStaleSimulation(codes: string[], diagnostics: string): boolean {
  if (diagnostics.includes('"type":"contract"')) return false;
  if (codes.includes("invokeHostFunctionResourceLimitExceeded") || codes.includes("invokeHostFunctionEntryArchived")) return true;
  return codes.includes("invokeHostFunctionTrapped") && (diagnostics.trim() === "" || diagnostics.includes("outside of the footprint"));
}

function diagnostics(events: xdr.DiagnosticEvent[] | undefined): string {
  if (!events?.length) return "";
  return events
    .slice(-6)
    .map((e) => {
      try {
        const body = e.event.body.v0;
        const topics = body.topics.map((t) => JSON.stringify(scValToNative(t), (_, v) => (typeof v === "bigint" ? v.toString() : v)));
        let data = "";
        try {
          data = JSON.stringify(scValToNative(body.data), (_, v) => (typeof v === "bigint" ? v.toString() : v));
        } catch {
          data = body.data.type;
        }
        return `  ${topics.join(" ")} ${data.slice(0, 300)}`;
      } catch {
        return "  (event)";
      }
    })
    .join("\n");
}

/** The most instructions a transaction may declare (tx_max_instructions, both networks). */
export const MAX_INSTRUCTIONS = 400_000_000;
/**
 * The node declares about 4% more than the simulation used. A payroll's check uses 380M, so with
 * that margin some would ask for more than the network allows and be refused, though they fit:
 * declare the network's limit instead. The simulation itself already ran within that limit.
 */
export function capInstructions(sim: rpc.Api.SimulateTransactionSuccessResponse): void {
  const { resources } = sim.transactionData.build();
  if (resources.instructions > MAX_INSTRUCTIONS)
    sim.transactionData.setResources(MAX_INSTRUCTIONS, resources.diskReadBytes, resources.writeBytes);
}

export class Chain {
  readonly net: NetworkConfig;
  readonly server: rpc.Server;
  readonly records: TxRecord[] = [];
  /** Called after each transaction lands (e.g. to save the records as they come). */
  onRecord?: (r: TxRecord) => void | Promise<void>;

  constructor(net: NetworkConfig = TESTNET) {
    this.net = net;
    this.server = new rpc.Server(net.rpcUrl);
  }

  /** Fund a new account from the network's friendbot (testnet only). */
  async fund(publicKey: string): Promise<void> {
    if (!this.net.friendbot) throw new Error(`${this.net.name} has no friendbot.`);
    try {
      await this.server.getAccount(publicKey);
      return;
    } catch {
      // not yet created
    }
    await this.server.fundAddress(publicKey, this.net.friendbot);
  }

  async send(step: string, signer: Keypair, op: xdr.Operation, opts: InvokeOptions & { classic?: boolean } = {}): Promise<Sent> {
    try {
      return await this.sendOnce(step, signer, op, opts);
    } catch (e) {
      if (!(e instanceof StaleSimulation) || !opts.resendIfStale) throw e instanceof StaleSimulation ? e.cause : e;
      console.log(`${step}: the ledger moved after simulation (${e.hash} failed); simulating and sending again`);
      try {
        return await this.sendOnce(`${step}-resent`, signer, op, opts);
      } catch (again) {
        throw again instanceof StaleSimulation ? again.cause : again;
      }
    }
  }

  private async sendOnce(step: string, signer: Keypair, op: xdr.Operation, opts: InvokeOptions & { classic?: boolean }): Promise<Sent> {
    const account = await busy(() => this.server.getAccount(signer.publicKey()), { missing: true });
    const raw = new TransactionBuilder(account, { fee: "1000", networkPassphrase: this.net.passphrase })
      .addOperation(op)
      .setTimeout(300)
      .build();
    const leeway = opts.extraInstructions ? { cpuInstructions: opts.extraInstructions } : undefined;
    const sim = opts.classic ? null : await busy(() => this.server.simulateTransaction(raw, leeway));
    if (sim && rpc.Api.isSimulationError(sim)) {
      throw new Error(`${step}: simulation failed: ${sim.error}\n${diagnostics(sim.events)}`);
    }
    if (sim && rpc.Api.isSimulationRestore(sim)) {
      throw new Error(`${step}: archived entries need restoring first (restore preamble returned).`);
    }
    if (sim && rpc.Api.isSimulationSuccess(sim)) capInstructions(sim);
    const tx = sim ? rpc.assembleTransaction(raw, sim).build() as Transaction : raw;
    tx.sign(signer);
    const tx_bytes = tx.toEnvelope().toXDR().length;
    const envelope = tx.toEnvelope();
    if (envelope.type !== "envelopeTypeTx") throw new Error("Expected a v1 transaction.");
    const resources = envelope.v1.tx.ext.type === "sorobanData" ? envelope.v1.tx.ext.sorobanData.resources : null;
    if (tx_bytes > 132_096 || (resources?.instructions ?? 0) > MAX_INSTRUCTIONS) {
      throw new Error(`${step}: exceeds the measured testnet transaction limits; nothing sent.`);
    }
    const expectedHash = Buffer.from(tx.hash()).toString("hex");
    await opts.beforeBroadcast?.(expectedHash);
    const res = await this.server.sendTransaction(tx);
    if (res.status === "ERROR") {
      throw new Error(`${step}: rejected: ${res.errorResult?.result.type ?? "unknown"}\n${diagnostics(res.diagnosticEvents)}`);
    }
    if (res.hash !== expectedHash) throw new Error(`${step}: unexpected RPC transaction hash. Check ${expectedHash} before retrying.`);
    let got: rpc.Api.GetTransactionResponse | undefined;
    for (let i = 0; i < 90; i++) {
      got = await busy(() => this.server.getTransaction(res.hash));
      if (got.status !== rpc.Api.GetTransactionStatus.NOT_FOUND) break;
      await sleep(1000);
    }
    if (!got || got.status === rpc.Api.GetTransactionStatus.NOT_FOUND) {
      throw new Error(`${step}: outcome unknown for ${expectedHash}. Check before retrying.`);
    }
    if (got.status !== rpc.Api.GetTransactionStatus.SUCCESS) {
      const result = "resultXdr" in got ? got.resultXdr : undefined;
      const events = "diagnosticEventsXdr" in got ? got.diagnosticEventsXdr : undefined;
      const codes = resultCodes(result);
      const failure = new Error(`${step}: failed (${codes.join(", ") || got.status}) ${res.hash}\n${diagnostics(events)}`);
      if (isStaleSimulation(codes, diagnosticText(events))) {
        const fee = result ? Number(result.feeCharged) : 0;
        const record: TxRecord = {
          step: `${step} (failed: ledger moved after simulation)`,
          hash: res.hash,
          ledger: "ledger" in got ? got.ledger : 0,
          tx_bytes,
          instructions: resources?.instructions ?? 0,
          disk_read_bytes: resources?.diskReadBytes ?? 0,
          write_bytes: resources?.writeBytes ?? 0,
          read_entries: resources?.footprint.readOnly.length ?? 0,
          write_entries: resources?.footprint.readWrite.length ?? 0,
          fee_charged: fee,
          non_refundable_resource_fee: 0,
          refundable_resource_fee: 0,
          rent_fee: 0,
        };
        this.records.push(record);
        await this.onRecord?.(record);
        throw new StaleSimulation(res.hash, failure);
      }
      throw failure;
    }
    const record: TxRecord = {
      step,
      hash: res.hash,
      ledger: got.ledger,
      tx_bytes,
      instructions: resources?.instructions ?? 0,
      disk_read_bytes: resources?.diskReadBytes ?? 0,
      write_bytes: resources?.writeBytes ?? 0,
      read_entries: resources?.footprint.readOnly.length ?? 0,
      write_entries: resources?.footprint.readWrite.length ?? 0,
      fee_charged: Number(got.resultXdr.feeCharged),
      ...resourceFees(got.resultMetaXdr),
    };
    this.records.push(record);
    await this.onRecord?.(record);
    return { record, returnValue: got.returnValue };
  }

  invoke(step: string, signer: Keypair, contract: string, method: string, args: xdr.ScVal[], opts?: InvokeOptions): Promise<Sent> {
    return this.send(step, signer, Operation.invokeContractFunction({ contract, function: method, args }), opts);
  }

  /** Upload contract code; returns its hash. */
  async upload(step: string, signer: Keypair, wasm: Uint8Array): Promise<Buffer> {
    const { returnValue } = await this.send(step, signer, Operation.uploadContractWasm({ wasm: Buffer.from(wasm) }));
    return Buffer.from(scValToNative(returnValue!));
  }

  /** Create a contract from uploaded code, running its constructor; returns its address. */
  async create(step: string, signer: Keypair, wasmHash: Buffer, constructorArgs: xdr.ScVal[]): Promise<{ id: string; record: TxRecord }> {
    const salt = new Uint8Array(32);
    globalThis.crypto.getRandomValues(salt);
    const op = Operation.createCustomContract({
      address: Address.fromString(signer.publicKey()),
      wasmHash,
      constructorArgs,
      salt: Buffer.from(salt),
    });
    const { record, returnValue } = await this.send(step, signer, op);
    return { id: Address.fromScVal(returnValue!).toString(), record };
  }

  /** Run a read-only call through simulation (nothing is sent). */
  async read(source: string, contract: string, method: string, args: xdr.ScVal[] = []): Promise<xdr.ScVal> {
    const account = await busy(() => this.server.getAccount(source), { missing: true });
    const tx = new TransactionBuilder(account, { fee: "100", networkPassphrase: this.net.passphrase })
      .addOperation(Operation.invokeContractFunction({ contract, function: method, args }))
      .setTimeout(60)
      .build();
    const sim = await busy(() => this.server.simulateTransaction(tx));
    if (rpc.Api.isSimulationError(sim)) throw new Error(`${method}: ${sim.error}`);
    return (sim as rpc.Api.SimulateTransactionSuccessResponse).result!.retval;
  }

  /** Simulate a call that is expected to fail; returns the error text (or null if it would succeed). */
  async simulateError(source: string, contract: string, method: string, args: xdr.ScVal[]): Promise<string | null> {
    const account = await busy(() => this.server.getAccount(source), { missing: true });
    const tx = new TransactionBuilder(account, { fee: "100", networkPassphrase: this.net.passphrase })
      .addOperation(Operation.invokeContractFunction({ contract, function: method, args }))
      .setTimeout(60)
      .build();
    const sim = await busy(() => this.server.simulateTransaction(tx));
    return rpc.Api.isSimulationError(sim) ? sim.error : null;
  }
}

/** A transaction that failed on chain only because the ledger moved after its simulation. */
class StaleSimulation extends Error {
  readonly hash: string;
  override readonly cause: Error;
  constructor(hash: string, cause: Error) {
    super(cause.message);
    this.hash = hash;
    this.cause = cause;
  }
}

function resourceFees(meta: xdr.TransactionMeta): Pick<TxRecord, "non_refundable_resource_fee" | "refundable_resource_fee" | "rent_fee"> {
  const zero = { non_refundable_resource_fee: 0, refundable_resource_fee: 0, rent_fee: 0 };
  try {
    const m = meta.type === "v4" ? meta.v4 : meta.type === "v3" ? meta.v3 : null;
    const ext = m?.sorobanMeta?.ext;
    if (!ext || ext.type !== "v1") return zero;
    const v1 = ext.v1;
    return {
      non_refundable_resource_fee: Number(v1.totalNonRefundableResourceFeeCharged),
      refundable_resource_fee: Number(v1.totalRefundableResourceFeeCharged),
      rent_fee: Number(v1.rentFeeCharged),
    };
  } catch {
    return zero;
  }
}
