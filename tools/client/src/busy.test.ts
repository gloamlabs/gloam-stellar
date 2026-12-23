import assert from "node:assert/strict";
import { test } from "node:test";
import { busy } from "./busy.ts";

const failing = (errors: unknown[]) => {
  let asked = 0;
  return { ask: async () => { const e = errors[asked++]; if (e) throw e; return asked; }, get asked() { return asked; } };
};
const missing = new Error("Account not found: GABC");

test("a busy node is asked again", async () => {
  const f = failing([{ code: -32004, message: "preflight queue full; retry later" }, { code: 429 }]);
  assert.equal(await busy(f.ask, { wait: 0 }), 3);
});

test("an account that must exist is looked for again, only when asked to", async () => {
  assert.equal(await busy(failing([missing]).ask, { missing: true, wait: 0 }), 2);
  await assert.rejects(busy(failing([missing]).ask, { wait: 0 }), /not found/);
});

test("any other error, and a node busy five times over, is passed on", async () => {
  const other = failing([new Error("simulation failed")]);
  await assert.rejects(busy(other.ask, { missing: true, wait: 0 }), /simulation failed/);
  assert.equal(other.asked, 1);
  const full = failing(Array(9).fill({ code: -32004 }));
  await assert.rejects(busy(full.ask, { wait: 0 }));
  assert.equal(full.asked, 5);
});
