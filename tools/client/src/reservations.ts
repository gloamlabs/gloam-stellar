import { createHash } from "node:crypto";
import { closeSync, constants, fchmodSync, openSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import type { History } from "./history.ts";
import { planPayment } from "./payment.ts";
import { TESTNET } from "./stellar.ts";

type Request = Omit<Parameters<typeof planPayment>[0], "unavailable" | "tree">;

/** Node testnet wallet. Reuse one private file per wallet, even across processes.
 * A missing transaction result must never cause an automatic unlock. Keep spent
 * markers too, so an old snapshot cannot undo a locally observed spend.
 */
export function reservePayment(file: string, history: History, request: Request) {
  if (history.passphrase !== TESTNET.passphrase || !file.endsWith(".local.sqlite"))
    throw new Error("Expected testnet history and a private .local.sqlite file.");
  const tag = (n: bigint) => createHash("sha256")
    .update(JSON.stringify([history.passphrase, history.vault, n.toString()])).digest("hex");
  const fd = openSync(file, constants.O_CREAT | constants.O_RDWR | constants.O_NOFOLLOW, 0o600);
  try { fchmodSync(fd, 0o600); } finally { closeSync(fd); }
  const db = new DatabaseSync(file);
  try {
    db.exec(`
      PRAGMA busy_timeout = 5000;
      PRAGMA synchronous = FULL;
      BEGIN IMMEDIATE;
      CREATE TABLE IF NOT EXISTS inputs (tag TEXT PRIMARY KEY, state TEXT NOT NULL);
    `);
    const observe = db.prepare("INSERT OR REPLACE INTO inputs VALUES (?, 'spent')");
    const lookup = db.prepare("SELECT state FROM inputs WHERE tag = ?");
    const unavailable = new Set(history.spent);
    for (const { nullifier } of request.notes) {
      const key = tag(nullifier);
      if (history.spent.has(nullifier)) observe.run(key);
      if (lookup.get(key)) unavailable.add(nullifier);
    }
    // Commit observed spends even when no new payment is possible.
    db.exec("SAVEPOINT selection");
    try {
      const plan = planPayment({ ...request, tree: history.tree, unavailable });
      const reserve = db.prepare("INSERT INTO inputs VALUES (?, 'reserved')");
      for (const { note } of plan.inputs) reserve.run(tag(note.nullifier));
      db.exec("COMMIT");
      return plan;
    } catch (error) {
      db.exec("ROLLBACK TO selection; COMMIT");
      throw error;
    }
  } finally {
    db.close();
  }
}
