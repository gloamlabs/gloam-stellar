// node --test src/*.test.ts
import { test } from "node:test";
import assert from "node:assert/strict";
import { SorobanDataBuilder, rpc, xdr } from "@stellar/stellar-sdk";
import { capInstructions, diagnosticText, isStaleSimulation, resultCodes } from "./stellar.ts";

function failed(code: "invokeHostFunctionTrapped" | "invokeHostFunctionResourceLimitExceeded" | "invokeHostFunctionEntryArchived") {
  const op = xdr.OperationResult.opInner(xdr.OperationResultTr.invokeHostFunction(xdr.InvokeHostFunctionResult[code]()));
  return new xdr.TransactionResult({ feeCharged: 1234n, result: xdr.TransactionResultResult.txFailed([op]), ext: xdr.TransactionResultExt.v0() });
}

function event(topics: xdr.ScVal[], data: xdr.ScVal): xdr.DiagnosticEvent {
  return new xdr.DiagnosticEvent({
    inSuccessfulContractCall: false,
    event: new xdr.ContractEvent({
      ext: xdr.ExtensionPoint.v0(),
      contractId: null,
      type: xdr.ContractEventType.diagnostic,
      body: xdr.ContractEventBody.v0(new xdr.ContractEventV0({ topics, data })),
    }),
  });
}

const sym = (s: string) => xdr.ScVal.scvSymbol(s);
const storageError = xdr.ScVal.scvError(xdr.ScError.sceStorage(xdr.ScErrorCode.scecExceededLimit));
const outside = event([sym("error"), storageError], xdr.ScVal.scvVec([xdr.ScVal.scvString("trying to access contract data key outside of the footprint")]));
const contractError = event([sym("error"), xdr.ScVal.scvError(xdr.ScError.sceContract(6))], xdr.ScVal.scvString("escalating error to panic"));

test("result codes read the transaction and host function results", () => {
  assert.deepEqual(resultCodes(failed("invokeHostFunctionTrapped")), ["txFailed", "invokeHostFunctionTrapped"]);
  assert.deepEqual(resultCodes(xdr.TransactionResult.fromXDR(failed("invokeHostFunctionResourceLimitExceeded").toXDR())), ["txFailed", "invokeHostFunctionResourceLimitExceeded"]);
  assert.deepEqual(resultCodes(undefined), []);
});

test("a call that lost a race with another insert is resent; a contract's refusal is not", () => {
  const text = diagnosticText([outside]);
  assert.match(text, /outside of the footprint/);
  assert.ok(isStaleSimulation(resultCodes(failed("invokeHostFunctionTrapped")), text));
  assert.ok(isStaleSimulation(resultCodes(failed("invokeHostFunctionResourceLimitExceeded")), ""));
  assert.ok(isStaleSimulation(resultCodes(failed("invokeHostFunctionEntryArchived")), ""));
  // a trap with no diagnostics is simulated again (the new simulation decides)
  assert.ok(isStaleSimulation(resultCodes(failed("invokeHostFunctionTrapped")), ""));
  // a trap for any other reason, or the vault's own error (here UnknownRoot, #6), is final
  const budget = diagnosticText([event([sym("error"), xdr.ScVal.scvError(xdr.ScError.sceBudget(xdr.ScErrorCode.scecExceededLimit))], xdr.ScVal.scvString("budget"))]);
  assert.ok(!isStaleSimulation(resultCodes(failed("invokeHostFunctionTrapped")), budget));
  const refused = diagnosticText([contractError]);
  assert.match(refused, /"type":"contract","code":6/);
  assert.ok(!isStaleSimulation(resultCodes(failed("invokeHostFunctionTrapped")), refused));
  assert.ok(!isStaleSimulation(resultCodes(failed("invokeHostFunctionResourceLimitExceeded")), refused));
  assert.ok(!isStaleSimulation(["txBadSeq"], text));
});

test("a declared cost over the network's limit is brought down to it, and nothing else changes", () => {
  const sim = (cpu: number) => ({ transactionData: new SorobanDataBuilder().setResources(cpu, 11, 22) }) as unknown as rpc.Api.SimulateTransactionSuccessResponse;
  for (const [cpu, declared] of [[395_000_000, 395_000_000], [400_000_000, 400_000_000], [404_123_456, 400_000_000]] as const) {
    const s = sim(cpu);
    capInstructions(s);
    const { instructions, diskReadBytes, writeBytes } = s.transactionData.build().resources;
    assert.deepEqual([instructions, diskReadBytes, writeBytes], [declared, 11, 22]);
  }
});
