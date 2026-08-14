//! End-to-end tests that run the *real* compiled WASM artifacts on the host.
//!
//! Where the unit tests in each contract register the contract code directly,
//! this harness deploys the artifacts produced by `scripts/build.sh` (or CI)
//! via `Env::deployer().upload_contract_wasm` + `deploy_v2`, so constructor
//! logic, decimals, and behavior match what actually gets deployed on-chain.
//!
//! It also exercises explicit authentication instead of blanket
//! `mock_all_auths`: setup runs under mocking, then `set_auths(&[])` disables
//! it and every state-changing call authorizes exactly the entries it needs.
//!
//! Run `scripts/build.sh` before `cargo test` so the WASM exists; these tests
//! skip with a message otherwise. CI builds the WASM before running tests.

use std::path::Path;

use soroban_sdk::testutils::Address as _;
use soroban_sdk::{
    testutils::{MockAuth, MockAuthInvoke},
    Address, BytesN, Env, Error, IntoVal, String,
};
use tapestry_points_issuance::PointsIssuanceClient;
use tapestry_settlement::{RateView, SettlementClient};
use tapestry_token::LoyaltyTokenClient;

const WASM_DIR: &str = "../../target/wasm32v1-none/release";

fn read_wasm(file: &str) -> Option<Vec<u8>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(WASM_DIR)
        .join(file);
    match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            eprintln!(
                "skipping integration tests: missing {path:?} ({err})\n  run `scripts/build.sh` first"
            );
            None
        }
    }
}

struct Ctx {
    env: Env,
    cafe_a: Address,
    cafe_b: Address,
    customer: Address,
    issuance: Address,
    settlement: Address,
    token_a: Address,
    token_b: Address,
    issuance_client: PointsIssuanceClient<'static>,
    settlement_client: SettlementClient<'static>,
    token_a_client: LoyaltyTokenClient<'static>,
    token_b_client: LoyaltyTokenClient<'static>,
}

/// Deploy issuance, two loyalty tokens, and settlement from the real WASM,
/// wire them together, and seed merchants/rate/points. Runs under
/// `mock_all_auths` (deployment + setup only).
fn deploy(token_wasm: &[u8], points_wasm: &[u8], settlement_wasm: &[u8]) -> Ctx {
    let env = Env::default();
    env.mock_all_auths();

    let protocol_admin = Address::generate(&env);
    let settlement_admin = Address::generate(&env);
    let cafe_a = Address::generate(&env);
    let cafe_b = Address::generate(&env);
    let customer = Address::generate(&env);

    let token_hash = env.deployer().upload_contract_wasm(token_wasm);
    let points_hash = env.deployer().upload_contract_wasm(points_wasm);
    let settlement_hash = env.deployer().upload_contract_wasm(settlement_wasm);

    // Issuance first: it becomes the token admin.
    let issuance = env
        .deployer()
        .with_address(protocol_admin.clone(), BytesN::from_array(&env, &[1u8; 32]))
        .deploy_v2(points_hash, (protocol_admin.clone(),));
    let issuance_client = PointsIssuanceClient::new(&env, &issuance);

    let token_a = env
        .deployer()
        .with_address(protocol_admin.clone(), BytesN::from_array(&env, &[2u8; 32]))
        .deploy_v2(
            token_hash.clone(),
            (
                issuance.clone(),
                String::from_str(&env, "Cafe A Points"),
                String::from_str(&env, "CAFEA"),
                2u32,
            ),
        );
    let token_b = env
        .deployer()
        .with_address(protocol_admin.clone(), BytesN::from_array(&env, &[3u8; 32]))
        .deploy_v2(
            token_hash,
            (
                issuance.clone(),
                String::from_str(&env, "Bookshop B Points"),
                String::from_str(&env, "BOOKB"),
                2u32,
            ),
        );

    let settlement = env
        .deployer()
        .with_address(protocol_admin.clone(), BytesN::from_array(&env, &[4u8; 32]))
        .deploy_v2(settlement_hash, (issuance.clone(), settlement_admin));
    let settlement_client = SettlementClient::new(&env, &settlement);

    let token_a_client = LoyaltyTokenClient::new(&env, &token_a);
    let token_b_client = LoyaltyTokenClient::new(&env, &token_b);

    issuance_client.set_settlement(&settlement);
    issuance_client.register_merchant(&cafe_a, &token_a, &10000, &86400);
    issuance_client.register_merchant(&cafe_b, &token_b, &10000, &86400);
    settlement_client.set_rate(&cafe_a, &cafe_b, &4, &5);

    Ctx {
        env,
        cafe_a,
        cafe_b,
        customer,
        issuance,
        settlement,
        token_a,
        token_b,
        issuance_client,
        settlement_client,
        token_a_client,
        token_b_client,
    }
}

/// Grant `customer` an allowance of `amount` on token A to the settlement
/// vault, authorizing exactly that approve call.
fn approve_settlement(ctx: &Ctx, amount: i128) {
    ctx.token_a_client
        .mock_auths(&[MockAuth {
            address: &ctx.customer,
            invoke: &MockAuthInvoke {
                contract: &ctx.token_a,
                fn_name: "approve",
                args: (&ctx.customer, &ctx.settlement, &amount, &0u32).into_val(&ctx.env),
                sub_invokes: &[],
            },
        }])
        .approve(&ctx.customer, &ctx.settlement, &amount, &0u32);
}

/// Issue `amount` Cafe-A points to the customer under explicit (not blanket)
/// auth.
fn issue_explicit(ctx: &Ctx, amount: i128) {
    ctx.issuance_client
        .mock_auths(&[MockAuth {
            address: &ctx.cafe_a,
            invoke: &MockAuthInvoke {
                contract: &ctx.issuance,
                fn_name: "issue",
                args: (&ctx.cafe_a, &ctx.customer, &amount).into_val(&ctx.env),
                sub_invokes: &[],
            },
        }])
        .issue(&ctx.cafe_a, &ctx.customer, &amount);
}

fn assert_invocation_failed<T: core::fmt::Debug, E: core::fmt::Debug>(
    res: Result<Result<T, E>, Result<Error, soroban_sdk::InvokeError>>,
) {
    assert!(
        res.is_err(),
        "expected the invocation to fail, got success: {res:?}"
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn deploys_real_wasm_and_exposes_on_chain_metadata() {
    let (Some(token_wasm), Some(points_wasm), Some(settlement_wasm)) = (
        read_wasm("tapestry_token.wasm"),
        read_wasm("tapestry_points_issuance.wasm"),
        read_wasm("tapestry_settlement.wasm"),
    ) else {
        return;
    };
    let ctx = deploy(&token_wasm, &points_wasm, &settlement_wasm);

    // Constructor ran from the real WASM: decimals/name/symbol match deploy
    // script conventions (see scripts/deploy_testnet.sh, POINTS_DECIMALS=2).
    assert_eq!(ctx.token_a_client.decimals(), 2);
    assert_eq!(ctx.token_b_client.decimals(), 2);
    assert_eq!(
        ctx.token_a_client.name(),
        String::from_str(&ctx.env, "Cafe A Points")
    );
    assert_eq!(
        ctx.token_b_client.symbol(),
        String::from_str(&ctx.env, "BOOKB")
    );

    let cfg_a = ctx.issuance_client.merchant_config(&ctx.cafe_a).unwrap();
    assert_eq!(cfg_a.token, ctx.token_a);
    assert_eq!(cfg_a.cap, 10000);
    assert_eq!(
        ctx.issuance_client.token_addr(&ctx.cafe_a).unwrap(),
        ctx.token_a
    );

    let cfg_b = ctx.issuance_client.merchant_config(&ctx.cafe_b).unwrap();
    assert_eq!(cfg_b.token, ctx.token_b);

    match ctx.settlement_client.rate(&ctx.cafe_a, &ctx.cafe_b) {
        RateView::Active(r) => {
            assert_eq!(r.num, 4);
            assert_eq!(r.den, 5);
        }
        other => panic!("expected active 4/5 rate, got {other:?}"),
    }
}

#[test]
fn issue_then_redeem_with_explicit_auth() {
    let (Some(token_wasm), Some(points_wasm), Some(settlement_wasm)) = (
        read_wasm("tapestry_token.wasm"),
        read_wasm("tapestry_points_issuance.wasm"),
        read_wasm("tapestry_settlement.wasm"),
    ) else {
        return;
    };
    let ctx = deploy(&token_wasm, &points_wasm, &settlement_wasm);

    // Disable blanket mocking: every authorization below must be explicit.
    ctx.env.set_auths(&[]);

    // Issue 1000 Cafe-A points; the merchant signs this call.
    issue_explicit(&ctx, 1000);
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 1000);

    // Customer approves the settlement vault as spender on token A.
    approve_settlement(&ctx, 100);

    // Customer redeems 100 Cafe-A points -> 80 Bookshop-B points (4/5).
    let converted = ctx
        .settlement_client
        .mock_auths(&[MockAuth {
            address: &ctx.customer,
            invoke: &MockAuthInvoke {
                contract: &ctx.settlement,
                fn_name: "redeem",
                args: (&ctx.customer, &ctx.cafe_a, &ctx.cafe_b, &100i128).into_val(&ctx.env),
                sub_invokes: &[],
            },
        }])
        .redeem(&ctx.customer, &ctx.cafe_a, &ctx.cafe_b, &100i128);

    assert_eq!(converted, 80);
    // From-points moved into the vault; to-points minted to the customer.
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 900);
    assert_eq!(ctx.token_a_client.balance(&ctx.settlement), 100);
    assert_eq!(ctx.token_b_client.balance(&ctx.customer), 80);
    // Obligation ledger + history recorded.
    assert_eq!(
        ctx.settlement_client
            .net_obligation(&ctx.cafe_a, &ctx.cafe_b),
        80
    );
    let history = ctx.settlement_client.history(&ctx.customer);
    assert_eq!(history.len(), 1);
    assert_eq!(history.get(0).unwrap().amount_in, 100);
    assert_eq!(history.get(0).unwrap().amount_out, 80);
}

#[test]
fn redeem_without_auth_is_rejected() {
    let (Some(token_wasm), Some(points_wasm), Some(settlement_wasm)) = (
        read_wasm("tapestry_token.wasm"),
        read_wasm("tapestry_points_issuance.wasm"),
        read_wasm("tapestry_settlement.wasm"),
    ) else {
        return;
    };
    let ctx = deploy(&token_wasm, &points_wasm, &settlement_wasm);
    issue_explicit(&ctx, 100);

    // Disable mocking and try to redeem with NO auth entry for the customer.
    ctx.env.set_auths(&[]);

    let res = ctx.env.try_invoke_contract::<i128, Error>(
        &ctx.settlement,
        &soroban_sdk::Symbol::new(&ctx.env, "redeem"),
        (&ctx.customer, &ctx.cafe_a, &ctx.cafe_b, 100i128).into_val(&ctx.env),
    );
    assert_invocation_failed(res);

    // Nothing moved: the vault still holds nothing and the customer keeps
    // their points.
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 100);
    assert_eq!(ctx.token_a_client.balance(&ctx.settlement), 0);
}
