//! One cash out to another chain: an address whose USDC can only leave by a Circle CCTP burn to
//! the destination it was made for.
//!
//! The vault's cash-out proof fixes the recipient address and nothing else, so what happens to
//! the money next has to be fixed by that address. This contract is that address. Its terms (the
//! destination chain and recipient, the most Circle may take, the hook) are set once by its
//! constructor, and `gloam-exit-factory` derives its address from exactly those terms. It has no
//! owner, no upgrade, no transfer and no refund: `burn` is the only way anything leaves, anyone
//! may call it, and it takes no arguments.
//!
//! That also means there is no way back. If Circle stops burns (a pause, a denied address, a
//! minimum fee above `max_fee`), the money waits here until a burn is possible again.
//!
//! It never extends its own TTL: a burn must not come with a rent bill. If the entry is archived,
//! the next call restores it, and the USDC balance with it.
#![no_std]

use soroban_sdk::{contract, contractclient, contracterror, contractimpl, contracttype, panic_with_error, token, Address, Bytes, BytesN, Env};

/// Stellar USDC has 7 decimals and CCTP messages 6. Circle burns whole CCTP units only.
pub const UNIT: i128 = 10;
/// Circle's "standard" finality. Its faster one is not offered from Stellar.
pub const FINALITY: u32 = 2000;

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Terms {
    /// Circle's TokenMessengerMinter.
    pub messenger: Address,
    pub usdc: Address,
    /// CCTP domain of the destination chain.
    pub domain: u32,
    /// Who the USDC is minted to there, as CCTP's 32 bytes.
    pub recipient: BytesN<32>,
    /// The most Circle may keep of each burn, in Stellar USDC units (7 decimals).
    pub max_fee: i128,
    /// CCTP hook data, e.g. the request that Circle's forwarder makes the mint. May be empty.
    pub hook: Bytes,
}

#[contracttype]
enum Key {
    Terms,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    /// Less than one CCTP unit (0.000001 USDC) is here.
    NothingToSend = 1,
    /// Circle could take all of it: what one burn would send is not more than `max_fee`.
    NotAboveFee = 2,
}

/// The calls this contract makes to Circle's TokenMessengerMinter.
#[contractclient(name = "MessengerClient")]
pub trait Messenger {
    fn get_max_burn_amount_per_message(env: Env, local_token: Address) -> i128;
    #[allow(clippy::too_many_arguments)]
    fn deposit_for_burn(
        env: Env,
        caller: Address,
        amount: i128,
        destination_domain: u32,
        mint_recipient: BytesN<32>,
        burn_token: Address,
        destination_caller: BytesN<32>,
        max_fee: i128,
        min_finality_threshold: u32,
    );
    #[allow(clippy::too_many_arguments)]
    fn deposit_for_burn_with_hook(
        env: Env,
        caller: Address,
        amount: i128,
        destination_domain: u32,
        mint_recipient: BytesN<32>,
        burn_token: Address,
        destination_caller: BytesN<32>,
        max_fee: i128,
        min_finality_threshold: u32,
        hook_data: Bytes,
    );
}

#[contract]
pub struct GloamExit;

#[contractimpl]
impl GloamExit {
    pub fn __constructor(env: Env, terms: Terms) {
        env.storage().instance().set(&Key::Terms, &terms);
    }

    pub fn terms(env: Env) -> Terms {
        env.storage().instance().get(&Key::Terms).unwrap()
    }

    /// Burn the USDC here, in whole CCTP units, to the one destination in the terms. Anyone may
    /// call it, as often as money arrives. Returns the amount burned (7 decimals); a seventh
    /// decimal stays until more arrives.
    ///
    /// Circle refuses a burn over its limit for one message, and can lower that limit at any time.
    /// More than that is here: burn as much as it takes, and call again for the rest. Circle may
    /// charge `max_fee` for each burn.
    pub fn burn(env: Env) -> i128 {
        let t = Self::terms(env.clone());
        let here = env.current_contract_address();
        let usdc = token::TokenClient::new(&env, &t.usdc);
        let messenger = MessengerClient::new(&env, &t.messenger);
        let mut amount = usdc.balance(&here);
        // No answer, or no limit set: ask for all of it and let Circle decide.
        if let Ok(Ok(limit)) = messenger.try_get_max_burn_amount_per_message(&t.usdc) {
            if limit > 0 {
                amount = amount.min(limit);
            }
        }
        amount -= amount % UNIT;
        if amount <= 0 {
            panic_with_error!(&env, Error::NothingToSend);
        }
        if t.max_fee >= amount {
            panic_with_error!(&env, Error::NotAboveFee);
        }
        // Exactly this burn, and gone after this ledger whatever Circle does with it.
        usdc.approve(&here, &t.messenger, &amount, &env.ledger().sequence());
        // No destination caller: anyone may finish the mint over there.
        let anyone = BytesN::from_array(&env, &[0; 32]);
        if t.hook.is_empty() {
            messenger.deposit_for_burn(&here, &amount, &t.domain, &t.recipient, &t.usdc, &anyone, &t.max_fee, &FINALITY);
        } else {
            messenger.deposit_for_burn_with_hook(&here, &amount, &t.domain, &t.recipient, &t.usdc, &anyone, &t.max_fee, &FINALITY, &t.hook);
        }
        amount
    }
}
