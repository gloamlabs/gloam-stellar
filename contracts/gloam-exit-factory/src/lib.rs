//! Cash outs from the vault to another chain, over Circle's CCTP.
//!
//! `address` gives the Stellar address of a `gloam-exit` for one set of terms: the destination
//! chain, the recipient there, the most Circle may take, the hook, and a salt the payer picked.
//! The address is derived from the hash of all of them, so it can be computed, proven to and paid
//! before anything exists there. `send` makes the contract at that address if it is not there yet
//! and burns whatever USDC it holds.
//!
//! Anyone may call `send`. Different terms give a different address, where the money is not, so a
//! caller can only make the payment happen as its address already fixes it. Calling it again
//! burns anything that arrived later under the same terms, or fails if there is nothing.
//!
//! There is no owner and no upgrade: Circle's contract, USDC and the exit's code are fixed by the
//! constructor.
//!
//! `send` does not extend any TTL, so its cost never jumps. The keeper (tools/client/src/keeper.ts)
//! renews the factory and the two codes; anyone may do the same.
#![no_std]

use soroban_sdk::{contract, contractclient, contractevent, contractimpl, contracttype, xdr::ToXdr, Address, Bytes, BytesN, ContractExecutable, Env};

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    /// Circle's TokenMessengerMinter.
    pub messenger: Address,
    pub usdc: Address,
    /// SHA-256 of the `gloam-exit` wasm.
    pub exit_code: BytesN<32>,
}

/// The constructor argument of `gloam-exit`, field for field (contracts/gloam-exit).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Terms {
    pub messenger: Address,
    pub usdc: Address,
    pub domain: u32,
    pub recipient: BytesN<32>,
    pub max_fee: i128,
    pub hook: Bytes,
}

#[contracttype]
enum Key {
    Config,
}

/// USDC left `exit` for another chain. `amount` and `max_fee` have 7 decimals.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sent {
    #[topic]
    pub exit: Address,
    pub domain: u32,
    pub recipient: BytesN<32>,
    pub amount: i128,
    pub max_fee: i128,
}

#[contractclient(name = "ExitClient")]
pub trait Exit {
    fn burn(env: Env) -> i128;
}

#[contract]
pub struct GloamExitFactory;

/// The salt of the exit's address: the hash of everything that decides where its money goes, how
/// much Circle may take, and the payer's own salt. XDR marks every value's type and length, so
/// two different sets of terms never encode the same.
fn id(env: &Env, domain: u32, recipient: &BytesN<32>, max_fee: i128, hook: &Bytes, salt: &BytesN<32>) -> BytesN<32> {
    let terms = (domain, recipient.clone(), max_fee, hook.clone(), salt.clone());
    env.crypto().sha256(&terms.to_xdr(env)).to_bytes()
}

#[contractimpl]
impl GloamExitFactory {
    pub fn __constructor(env: Env, messenger: Address, usdc: Address, exit_code: BytesN<32>) {
        env.storage().instance().set(&Key::Config, &Config { messenger, usdc, exit_code });
    }

    pub fn config(env: Env) -> Config {
        env.storage().instance().get(&Key::Config).unwrap()
    }

    /// The address whose USDC can only go to `recipient` on `domain`, less at most `max_fee`.
    pub fn address(env: Env, domain: u32, recipient: BytesN<32>, max_fee: i128, hook: Bytes, salt: BytesN<32>) -> Address {
        env.deployer().with_current_contract(id(&env, domain, &recipient, max_fee, &hook, &salt)).deployed_address()
    }

    /// Send what is at `address(..)` for the same terms. Returns the amount burned (7 decimals).
    pub fn send(env: Env, domain: u32, recipient: BytesN<32>, max_fee: i128, hook: Bytes, salt: BytesN<32>) -> i128 {
        let deployer = env.deployer().with_current_contract(id(&env, domain, &recipient, max_fee, &hook, &salt));
        let exit = deployer.deployed_address();
        if !exit.exists() {
            let c = Self::config(env.clone());
            let terms = Terms { messenger: c.messenger, usdc: c.usdc, domain, recipient: recipient.clone(), max_fee, hook };
            deployer.deploy_contract(ContractExecutable::Wasm(c.exit_code), (terms,));
        }
        let amount = ExitClient::new(&env, &exit).burn();
        Sent { exit, domain, recipient, amount, max_fee }.publish(&env);
        amount
    }
}
