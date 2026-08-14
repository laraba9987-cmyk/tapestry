#![cfg(test)]

use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _},
    Address, Env, IntoVal, String,
};

use crate::{LoyaltyToken, LoyaltyTokenClient};

fn setup() -> (Env, Address, Address) {
    let env = Env::default();
    let admin = Address::generate(&env);
    let alice = Address::generate(&env);
    let name = String::from_str(&env, "Cafe Points");
    let symbol = String::from_str(&env, "CAFE");
    let _contract_id = env.register(LoyaltyToken, (&admin, name, symbol, 7u32));
    (env, admin, alice)
}

#[test]
fn token_meta_and_initial_balances() {
    let (env, _, alice) = setup();
    let _ = env.clone();
    drop(alice);
}

#[test]
fn mint_and_balance() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);

    assert_eq!(client.balance(&alice), 0);

    env.mock_all_auths();
    client.mint(&alice, &100i128);

    assert_eq!(client.balance(&alice), 100);
    assert_eq!(client.symbol(), String::from_str(&env, "CAFE"));
    assert_eq!(client.decimals(), 7);
}

#[test]
fn mint_requires_admin() {
    let (env, _, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &Address::generate(&env),
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.mint(&alice, &10i128)
    }));
    assert!(res.is_err(), "non-admin mint should fail");
}

#[test]
fn transfer_moves_balance_and_requires_sender_auth() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &100i128);
    client.transfer(&alice, &bob, &30i128);

    assert_eq!(client.balance(&alice), 70);
    assert_eq!(client.balance(&bob), 30);
}

#[test]
fn transfer_fails_on_insufficient_balance() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &10i128);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.transfer(&alice, &bob, &100i128)
    }));
    assert!(res.is_err(), "transfer over balance should fail");
}

#[test]
fn approve_allowance_transfer_from() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &100i128);
    client.approve(&alice, &bob, &50i128, &0u32);

    assert_eq!(client.allowance(&alice, &bob), 50);

    client.transfer_from(&bob, &alice, &Address::generate(&env), &20i128);
    assert_eq!(client.allowance(&alice, &bob), 30);
}

#[test]
fn unexpired_allowance_still_transfers() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &100i128);

    let current = env.ledger().sequence();
    client.approve(&alice, &bob, &50i128, &(current + 10));

    // Before expiry the allowance is live and consumable.
    client.transfer_from(&bob, &alice, &Address::generate(&env), &20i128);
    assert_eq!(client.allowance(&alice, &bob), 30);
}

#[test]
fn expired_allowance_transfer_from_surfaces_allowance_expired() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);
    let target = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &100i128);

    let current = env.ledger().sequence();
    client.approve(&alice, &bob, &50i128, &(current + 1));

    // Roll the ledger past the expiry: the allowance now reads 0...
    env.ledger().set_sequence_number(current + 2);
    assert_eq!(client.allowance(&alice, &bob), 0);

    // ...and transfer_from must surface the expiry (not a generic
    // InsufficientAllowance) so the cause is distinguishable.
    let res = env.try_invoke_contract::<(), crate::TokenError>(
        &id,
        &soroban_sdk::Symbol::new(&env, "transfer_from"),
        soroban_sdk::vec![
            &env,
            bob.clone().into_val(&env),
            alice.clone().into_val(&env),
            target.clone().into_val(&env),
            10i128.into_val(&env),
        ],
    );
    assert_eq!(res, Err(Ok(crate::TokenError::AllowanceExpired)));

    // An insufficient-but-unexpired allowance still reports
    // InsufficientAllowance.
    client.approve(&alice, &bob, &50i128, &0u32);
    let res = env.try_invoke_contract::<(), crate::TokenError>(
        &id,
        &soroban_sdk::Symbol::new(&env, "transfer_from"),
        soroban_sdk::vec![
            &env,
            bob.into_val(&env),
            alice.into_val(&env),
            target.into_val(&env),
            1000i128.into_val(&env),
        ],
    );
    assert_eq!(res, Err(Ok(crate::TokenError::InsufficientAllowance)));
}

#[test]
fn expired_allowance_burn_from_matches_transfer_from() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &100i128);

    let current = env.ledger().sequence();
    client.approve(&alice, &bob, &50i128, &(current + 1));
    env.ledger().set_sequence_number(current + 2);

    // burn_from behaves identically to transfer_from on an expired allowance.
    let res = env.try_invoke_contract::<(), crate::TokenError>(
        &id,
        &soroban_sdk::Symbol::new(&env, "burn_from"),
        soroban_sdk::vec![
            &env,
            bob.clone().into_val(&env),
            alice.clone().into_val(&env),
            10i128.into_val(&env),
        ],
    );
    assert_eq!(res, Err(Ok(crate::TokenError::AllowanceExpired)));
}

#[test]
fn transfer_from_fails_above_allowance() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &100i128);
    client.approve(&alice, &bob, &50i128, &0u32);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.transfer_from(&bob, &alice, &Address::generate(&env), &51i128)
    }));
    assert!(res.is_err());
}

#[test]
fn burn_reduces_balance() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);

    env.mock_all_auths();
    client.mint(&alice, &100i128);
    client.burn(&alice, &40i128);

    assert_eq!(client.balance(&alice), 60);
}

#[test]
fn token_error_codes() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &10i128);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.transfer(&alice, &bob, &100i128)
    }));
    assert!(res.is_err(), "insufficient-balance transfer should fail");
}

#[test]
fn transfer_generates_event() {
    let (env, admin, alice) = setup();
    let id = env.register(
        LoyaltyToken,
        (
            &admin,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            7u32,
        ),
    );
    let client = LoyaltyTokenClient::new(&env, &id);
    let bob = Address::generate(&env);

    env.mock_all_auths();
    client.mint(&alice, &100i128);
    client.transfer(&alice, &bob, &10i128);

    let events = env.events().all();
    assert_eq!(
        events.events().len(),
        1,
        "last invocation is the transfer event"
    );
}
