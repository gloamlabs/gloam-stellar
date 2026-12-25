// Circle's testnet USDC for the demo runs.
import { Asset, Operation, type Keypair } from "@stellar/stellar-sdk";
import type { Chain } from "./stellar.ts";

/** Circle's documented Stellar testnet issuer; never a configurable mainnet asset. */
export const TESTNET_USDC = new Asset("USDC", "GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5");

/**
 * Let each named account hold USDC, then buy the payer 1 USDC with at most 10 Friendbot XLM on
 * the testnet DEX. An empty market fails rather than substituting a locally issued imitation.
 */
export async function fundTestnetUsdc(chain: Chain, payer: Keypair, holders: readonly (readonly [string, Keypair])[]): Promise<void> {
  for (const [name, k] of holders) {
    await chain.send(`trustline-${name}`, k, Operation.changeTrust({ asset: TESTNET_USDC, limit: "10" }), { classic: true });
  }
  await chain.send("fund-testnet-usdc", payer, Operation.pathPaymentStrictReceive({
    sendAsset: Asset.native(), sendMax: "10", destination: payer.publicKey(),
    destAsset: TESTNET_USDC, destAmount: "1", path: [],
  }), { classic: true });
}
