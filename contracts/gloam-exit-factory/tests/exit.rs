//! The compiled factory and exit (target/wasm32v1-none/release) against a stand-in for Circle's
//! TokenMessengerMinter that follows the real one's rules (its interface and errors are the ones
//! `stellar contract info interface` gives for the live contract) and writes down every burn.
//! The live contract itself is exercised by tools/client/src/experiment-exit.ts.
//!
//! Build both contracts first (`make build`), then
//! `cargo test --release -p gloam-exit-factory -- --nocapture`.

use soroban_sdk::testutils::{Address as _, Events, Ledger};
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, Address, Bytes, BytesN, Env, Event, Symbol, Vec};

mod exit {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_exit.wasm");
}
mod factory {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/gloam_exit_factory.wasm");
}

const BASE: u32 = 6;
const NOTHING_TO_SEND: u32 = 1;
const NOT_ABOVE_FEE: u32 = 2;
/// "cctp-forward", which asks Circle's forwarder to make the mint on the destination.
const FORWARD: [u8; 32] = *b"cctp-forward\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

// ───────────────────────────────────────────────────────────── Circle's stand-in

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
struct Burn {
    caller: Address,
    amount: i128,
    domain: u32,
    recipient: BytesN<32>,
    token: Address,
    destination_caller: BytesN<32>,
    max_fee: i128,
    finality: u32,
    hook: Option<Bytes>,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
enum CircleError {
    EnforcedPause = 1000,
    MaxFeeMustBeLessThanAmount = 7104,
    InsufficientMaxFee = 7105,
    NoTokenMessengerForDomain = 7106,
    HookDataEmpty = 7107,
    BurnAmountExceedsLimit = 6304,
    BurnAmountTooSmall = 7118,
    MaxFeeMustBeNonNegative = 7124,
}

const BURNS: Symbol = symbol_short!("burns");
const PAUSED: Symbol = symbol_short!("paused");
const MIN_FEE: Symbol = symbol_short!("minfee");
/// The most one message burns, once a test sets one.
const LIMIT: Symbol = symbol_short!("limit");
/// Take none of the approved USDC, as a changed Circle contract might.
const IDLE: Symbol = symbol_short!("idle");

#[contract]
struct Circle;

#[contractimpl]
impl Circle {
    pub fn set(env: Env, key: Symbol, value: i128) {
        env.storage().instance().set(&key, &value);
    }

    pub fn burns(env: Env) -> Vec<Burn> {
        env.storage().instance().get(&BURNS).unwrap_or(Vec::new(&env))
    }

    pub fn get_max_burn_amount_per_message(env: Env, _local_token: Address) -> i128 {
        env.storage().instance().get(&LIMIT).unwrap_or(0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn deposit_for_burn(
        env: Env,
        caller: Address,
        amount: i128,
        destination_domain: u32,
        mint_recipient: BytesN<32>,
        burn_token: Address,
        destination_caller: BytesN<32>,
        max_fee: i128,
        min_finality_threshold: u32,
    ) {
        take(&env, Burn { caller, amount, domain: destination_domain, recipient: mint_recipient, token: burn_token, destination_caller, max_fee, finality: min_finality_threshold, hook: None });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn deposit_for_burn_with_hook(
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
    ) {
        if hook_data.is_empty() {
            panic_with_error!(&env, CircleError::HookDataEmpty);
        }
        take(&env, Burn { caller, amount, domain: destination_domain, recipient: mint_recipient, token: burn_token, destination_caller, max_fee, finality: min_finality_threshold, hook: Some(hook_data) });
    }
}

fn take(env: &Env, b: Burn) {
    b.caller.require_auth();
    let get = |k: &Symbol| env.storage().instance().get::<_, i128>(k).unwrap_or(0);
    let check = |ok: bool, e: CircleError| {
        if !ok {
            panic_with_error!(env, e);
        }
    };
    let whole = b.amount / 10 * 10;
    check(get(&PAUSED) == 0, CircleError::EnforcedPause);
    check(b.domain == BASE || b.domain == 5, CircleError::NoTokenMessengerForDomain);
    check(whole > 0, CircleError::BurnAmountTooSmall);
    check(get(&LIMIT) == 0 || b.amount <= get(&LIMIT), CircleError::BurnAmountExceedsLimit);
    check(b.max_fee >= 0, CircleError::MaxFeeMustBeNonNegative);
    check(b.max_fee < b.amount, CircleError::MaxFeeMustBeLessThanAmount);
    check(b.max_fee >= get(&MIN_FEE), CircleError::InsufficientMaxFee);
    if get(&IDLE) == 0 {
        let here = env.current_contract_address();
        TokenClient::new(env, &b.token).transfer_from(&here, &b.caller, &here, &whole);
    }
    let mut all = Circle::burns(env.clone());
    all.push_back(b);
    env.storage().instance().set(&BURNS, &all);
}

// ───────────────────────────────────────────────────────────── the world

#[derive(Clone)]
struct Terms {
    domain: u32,
    recipient: BytesN<32>,
    max_fee: i128,
    hook: Bytes,
    salt: BytesN<32>,
}

struct World {
    env: Env,
    usdc: Address,
    circle: Address,
    factory: Address,
}

fn world() -> World {
    let env = Env::default();
    env.ledger().set_sequence_number(1_000);
    let usdc = env.register_stellar_asset_contract_v2(Address::generate(&env)).address();
    let circle = env.register(Circle, ());
    let code = env.deployer().upload_contract_wasm(exit::WASM);
    let factory = env.register(factory::WASM, (circle.clone(), usdc.clone(), code));
    World { env, usdc, circle, factory }
}

impl World {
    fn f(&self) -> factory::Client<'_> {
        factory::Client::new(&self.env, &self.factory)
    }
    fn exit(&self, a: &Address) -> exit::Client<'_> {
        exit::Client::new(&self.env, a)
    }
    fn circle(&self) -> CircleClient<'_> {
        CircleClient::new(&self.env, &self.circle)
    }
    fn usdc(&self) -> TokenClient<'_> {
        TokenClient::new(&self.env, &self.usdc)
    }
    /// USDC arrives at `to`. Every signature is refused afterwards, so whatever a test calls next
    /// works for a caller nobody has authorized.
    fn pay(&self, to: &Address, amount: i128) {
        self.env.mock_all_auths();
        StellarAssetClient::new(&self.env, &self.usdc).mint(to, &amount);
        self.env.set_auths(&[]);
    }
    fn bytes(&self, b: u8) -> BytesN<32> {
        BytesN::from_array(&self.env, &[b; 32])
    }
    fn terms(&self) -> Terms {
        Terms { domain: BASE, recipient: self.bytes(0xab), max_fee: 600_000, hook: Bytes::from_array(&self.env, &FORWARD), salt: self.bytes(7) }
    }
    fn address(&self, t: &Terms) -> Address {
        self.f().address(&t.domain, &t.recipient, &t.max_fee, &t.hook, &t.salt)
    }
    /// The burned amount, or the contract error code.
    fn send(&self, t: &Terms) -> Result<i128, u32> {
        match self.f().try_send(&t.domain, &t.recipient, &t.max_fee, &t.hook, &t.salt) {
            Ok(Ok(n)) => Ok(n),
            Err(Ok(e)) => Err(code(e)),
            other => panic!("{other:?}"),
        }
    }
}

fn code(e: soroban_sdk::Error) -> u32 {
    assert!(e.is_type(soroban_sdk::xdr::ScErrorType::Contract), "{e:?}");
    e.get_code()
}

// ───────────────────────────────────────────────────────────── tests

#[test]
fn sends_what_is_there_to_the_one_destination() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    assert!(!at.exists(), "the address is payable before anything is there");
    w.pay(&at, 25_000_000);
    assert_eq!(w.send(&t), Ok(25_000_000));
    let sent = factory::Sent { exit: at.clone(), domain: BASE, recipient: t.recipient.clone(), amount: 25_000_000, max_fee: 600_000 };
    assert!(w.env.events().all().filter_by_contract(&w.factory).events().contains(&sent.to_xdr(&w.env, &w.factory)));

    assert!(at.exists());
    assert_eq!(w.usdc().balance(&at), 0);
    assert_eq!(w.usdc().allowance(&at, &w.circle), 0);
    assert_eq!(
        w.circle().burns(),
        Vec::from_array(
            &w.env,
            [Burn {
                caller: at.clone(),
                amount: 25_000_000,
                domain: BASE,
                recipient: t.recipient.clone(),
                token: w.usdc.clone(),
                destination_caller: w.bytes(0),
                max_fee: 600_000,
                finality: 2000,
                hook: Some(t.hook.clone()),
            }]
        )
    );
    // The factory's Terms are the exit's, field for field.
    let kept = w.exit(&at).terms();
    assert_eq!((kept.messenger, kept.usdc, kept.domain), (w.circle.clone(), w.usdc.clone(), BASE));
    assert_eq!((kept.recipient, kept.max_fee, kept.hook), (t.recipient, 600_000, t.hook));
    let c = w.f().config();
    assert_eq!((c.messenger, c.usdc), (w.circle.clone(), w.usdc.clone()));
}

#[test]
fn any_other_terms_are_another_address() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    w.pay(&at, 25_000_000);
    let mut longer = t.hook.clone();
    longer.push_back(0);
    let others = [
        Terms { domain: 5, ..t.clone() },
        Terms { recipient: w.bytes(0xac), ..t.clone() },
        Terms { max_fee: t.max_fee + 1, ..t.clone() },
        Terms { max_fee: 0, ..t.clone() },
        Terms { hook: Bytes::new(&w.env), ..t.clone() },
        Terms { hook: longer, ..t.clone() },
        Terms { salt: w.bytes(8), ..t.clone() },
    ];
    let mut seen = std::vec![at.clone()];
    for o in &others {
        let there = w.address(o);
        assert!(!seen.contains(&there), "every term is in the address");
        assert_eq!(w.send(o), Err(NOTHING_TO_SEND));
        assert!(!there.exists(), "a failed send leaves nothing behind");
        seen.push(there);
    }
    assert_eq!(w.usdc().balance(&at), 25_000_000);
    assert_eq!(w.circle().burns().len(), 0);

    // Another factory (somebody else's Circle contract) gives other addresses too.
    let c = w.f().config();
    let theirs = w.env.register(factory::WASM, (Address::generate(&w.env), w.usdc.clone(), c.exit_code));
    let there = factory::Client::new(&w.env, &theirs).address(&t.domain, &t.recipient, &t.max_fee, &t.hook, &t.salt);
    assert_ne!(there, at);
    assert_eq!(w.send(&t), Ok(25_000_000));
}

#[test]
fn a_second_call_sends_only_what_arrived_since() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    w.pay(&at, 25_000_000);
    assert_eq!(w.send(&t), Ok(25_000_000));
    assert_eq!(w.send(&t), Err(NOTHING_TO_SEND));
    assert_eq!(code(w.exit(&at).try_burn().unwrap_err().unwrap()), NOTHING_TO_SEND);

    // Late money, much later: through the factory, then straight at the exit, by anyone.
    w.env.ledger().set_sequence_number(400_000);
    w.pay(&at, 9_000_000);
    assert_eq!(w.send(&t), Ok(9_000_000));
    w.pay(&at, 8_000_000);
    assert_eq!(w.exit(&at).burn(), 8_000_000);
    let burns = w.circle().burns();
    assert_eq!(burns.len(), 3);
    for b in burns.iter() {
        assert_eq!((b.domain, b.recipient, b.max_fee, b.hook), (t.domain, t.recipient.clone(), t.max_fee, Some(t.hook.clone())));
    }
}

#[test]
fn the_seventh_decimal_stays_until_more_arrives() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    w.pay(&at, 25_000_007);
    assert_eq!(w.send(&t), Ok(25_000_000));
    assert_eq!(w.usdc().balance(&at), 7);
    assert_eq!(w.usdc().allowance(&at, &w.circle), 0);
    assert_eq!(w.send(&t), Err(NOTHING_TO_SEND));
    w.pay(&at, 1_000_003);
    assert_eq!(w.send(&t), Ok(1_000_010));
    assert_eq!(w.usdc().balance(&at), 0);
}

#[test]
fn circle_can_never_take_it_all() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    for (arrives, holds) in [(600_000, 600_000), (9, 600_009)] {
        w.pay(&at, arrives);
        assert_eq!(w.usdc().balance(&at), holds);
        assert_eq!(w.send(&t), Err(NOT_ABOVE_FEE));
        assert!(!at.exists());
    }
    // One more whole unit is enough: the money was never lost, only too little to send.
    w.pay(&at, 1);
    assert_eq!(w.send(&t), Ok(600_010));

}

#[test]
fn terms_circle_always_refuses_have_no_address() {
    let w = world();
    for bad in [Terms { max_fee: -1, ..w.terms() }, Terms { recipient: w.bytes(0), ..w.terms() }] {
        let r = w.f().try_address(&bad.domain, &bad.recipient, &bad.max_fee, &bad.hook, &bad.salt);
        assert_eq!(code(r.unwrap_err().unwrap()), 3, "nothing can be paid to it");
        assert_eq!(w.send(&bad), Err(3));
    }
}

#[test]
fn more_than_circle_burns_at_once_goes_in_parts() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    w.circle().set(&LIMIT, &10_000_005); // not a whole CCTP unit either
    w.pay(&at, 25_000_010);
    assert_eq!(w.send(&t), Ok(10_000_000));
    assert_eq!(w.usdc().allowance(&at, &w.circle), 0);
    assert_eq!(w.send(&t), Ok(10_000_000));
    // Circle lowers it with money on its way.
    w.circle().set(&LIMIT, &4_000_000);
    assert_eq!(w.exit(&at).burn(), 4_000_000);
    assert_eq!(w.send(&t), Ok(1_000_010));
    assert_eq!(w.send(&t), Err(NOTHING_TO_SEND));
    // Exactly the limit and one more unit, which anyone can add: the unit waits, the rest leaves.
    w.pay(&at, 4_000_010);
    assert_eq!(w.send(&t), Ok(4_000_000));
    assert_eq!(w.send(&t), Err(NOT_ABOVE_FEE));
    // Under the fee it can never leave whole, so it waits for a higher limit.
    w.circle().set(&LIMIT, &600_000);
    w.pay(&at, 9_000_000);
    assert_eq!(w.send(&t), Err(NOT_ABOVE_FEE));
    w.circle().set(&LIMIT, &0);
    assert_eq!(w.send(&t), Ok(9_000_010));
    assert_eq!(w.circle().burns().len(), 6);
}

#[test]
fn money_waits_while_circle_refuses() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    w.pay(&at, 25_000_000);
    for (key, value, error) in [(PAUSED, 1, CircleError::EnforcedPause), (MIN_FEE, 600_001, CircleError::InsufficientMaxFee)] {
        w.circle().set(&key, &value);
        assert_eq!(w.send(&t), Err(error as u32));
        assert_eq!(w.usdc().balance(&at), 25_000_000);
        assert!(!at.exists());
        w.circle().set(&key, &0);
    }
    assert_eq!(w.send(&t), Ok(25_000_000));
}

#[test]
fn an_unused_approval_dies_with_its_ledger() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    w.pay(&at, 25_000_007);
    w.circle().set(&IDLE, &1);
    assert_eq!(w.send(&t), Ok(25_000_000));
    assert_eq!(w.usdc().allowance(&at, &w.circle), 25_000_000);
    w.env.ledger().set_sequence_number(w.env.ledger().sequence() + 1);
    assert_eq!(w.usdc().allowance(&at, &w.circle), 0);
    w.circle().set(&IDLE, &0);
    assert_eq!(w.send(&t), Ok(25_000_000));
}

#[test]
fn an_empty_hook_is_a_plain_burn() {
    let w = world();
    let t = Terms { hook: Bytes::new(&w.env), max_fee: 0, ..w.terms() };
    w.pay(&w.address(&t), 10);
    assert_eq!(w.send(&t), Ok(10));
    assert_eq!(w.circle().burns().get(0).unwrap().hook, None);
}

#[test]
fn nobody_can_put_other_terms_at_an_address() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    // The exit's code, made by anyone but the factory with the same salt, lands elsewhere.
    let c = w.f().config();
    let mallory = Address::generate(&w.env);
    let terms = exit::Terms { messenger: w.circle.clone(), usdc: w.usdc.clone(), domain: BASE, recipient: w.bytes(0x66), max_fee: 0, hook: Bytes::new(&w.env) };
    w.env.mock_all_auths();
    let theirs = w.env.deployer().with_address(mallory, t.salt.clone()).deploy_contract(soroban_sdk::ContractExecutable::Wasm(c.exit_code), (terms.clone(),));
    w.env.set_auths(&[]);
    assert_ne!(theirs, at);
    // Nor can a made exit's terms be set again.
    w.pay(&at, 25_000_000);
    assert_eq!(w.send(&t), Ok(25_000_000));
    let again = w.env.try_invoke_contract::<(), soroban_sdk::Error>(&at, &Symbol::new(&w.env, "__constructor"), soroban_sdk::vec![&w.env, soroban_sdk::IntoVal::into_val(&terms, &w.env)]);
    assert!(again.is_err());
    assert_eq!(w.exit(&at).terms().recipient, t.recipient);
}

#[test]
fn a_factory_needs_the_exit_code() {
    let w = world();
    let made = |code: BytesN<32>| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.env.register(factory::WASM, (w.circle.clone(), w.usdc.clone(), code)))).is_ok()
    };
    assert!(made(w.f().config().exit_code));
    assert!(!made(w.bytes(0x11)), "code nobody uploaded");
    let other = w.env.deployer().upload_contract_wasm(factory::WASM);
    assert!(!made(other), "code that is not an exit");
}

/// What each path costs under the network's own metering, with Circle's stand-in in place of
/// Circle (the live figures are in experiments/exit).
#[test]
fn costs() {
    let w = world();
    let t = w.terms();
    let at = w.address(&t);
    let print = |what: &str| {
        let r = w.env.cost_estimate().resources();
        println!("{what}: {} instructions, {} bytes written, {} write entries", r.instructions, r.write_bytes, r.write_entries);
        assert!(r.instructions < 20_000_000, "far under the 400M limit");
    };
    print("address");
    w.pay(&at, 25_000_000);
    w.send(&t).unwrap();
    print("send, making the exit");
    w.pay(&at, 25_000_000);
    w.send(&t).unwrap();
    print("send again, late money");
    w.pay(&at, 25_000_000);
    w.exit(&at).burn();
    print("burn at the exit");
}
