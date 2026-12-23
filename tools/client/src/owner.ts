// The owner's rule from tools/deploy.sh, on the account's own ledger entry.
import type { xdr } from "@stellar/stellar-sdk";

/** Why one key could act for this account or take it over, or why it could never sign; null if
 *  neither. A contract checks the medium threshold; changing the signers takes the high one. */
export function ownerRisk(a: Pick<xdr.AccountEntry, "thresholds" | "signers">): string | null {
  const [master = 0, , medium = 0, high = 0] = a.thresholds.value;
  const weights = [master, ...a.signers.map((s) => s.weight)].filter((w) => w > 0);
  const total = weights.reduce((x, y) => x + y, 0);
  if (total < Math.max(medium, high)) return "its signers together cannot reach its thresholds, so it can never sign";
  const top = Math.max(0, ...weights);
  if (top >= medium) return "one of its keys alone can act for it";
  if (top >= high) return "one of its keys alone can change its signers";
  return null;
}
