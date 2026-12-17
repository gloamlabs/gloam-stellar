// Read-only testnet reconciliation. Requires no signing keys or proof files.
import { Chain } from "./stellar.ts";
import { inspectReceipt, loadReceipt } from "./receipt.ts";

const dir = process.argv[2];
if (!dir || process.argv.length !== 3) throw new Error("Usage: node src/check-receipt.ts <experiment-run-directory>");
const receipt = await loadReceipt(dir);
const result = await inspectReceipt(new Chain().server, receipt);
console.log(JSON.stringify(result, null, 2));
if (result.state !== "settled") {
  console.error("No confirmed matching settlement. Keep the notes reserved and check vault events before taking any action.");
  process.exitCode = 2;
}
