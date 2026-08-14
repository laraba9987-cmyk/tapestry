#![cfg(test)]

use crate::{IssuanceTotals, PointsIssuance, PointsIssuanceClient};
use soroban_sdk::{
    testutils::storage::Persistent,
    testutils::{Address as _, Events as _, Ledger as _},
    Address, Env, IntoVal, String,
};
use tapestry_token::{LoyaltyToken, LoyaltyTokenClient};

/// Bounded helper context.
struct Ctx {
    env: Env,
    admin: Address,
    merchant_a: Address,
    merchant_b: Address,
    customer: Address,
    issuance_id: Address,
    token_a: Address,
    token_b: Address,
    issuance: PointsIssuanceClient<'static>,
    token_a_client: LoyaltyTokenClient<'static>,
    token_b_client: LoyaltyTokenClient<'static>,
}

fn generate_addresses(env: &Env, n: usize) -> Vec<Address> {
    (0..n).map(|_| Address::generate(env)).collect()
}

fn new_ctx() -> Ctx {
    let env = Env::default();
    env.mock_all_auths();

    let addrs = generate_addresses(&env, 4);
    let admin = addrs[0].clone();
    let merchant_a = addrs[1].clone();
    let merchant_b = addrs[2].clone();
    let customer = addrs[3].clone();

    // Register issuance contract first; its address becomes the tokens' admin.
    let issuance_id = env.register(PointsIssuance, (&admin,));
    let issuance = PointsIssuanceClient::new(&env, &issuance_id);

    // Deploy two loyalty tokens whose admin is the issuance contract.
    let token_a = env.register(
        LoyaltyToken,
        (
            &issuance_id,
            String::from_str(&env, "Cafe A Points"),
            String::from_str(&env, "CAFE_A"),
            2u32,
        ),
    );
    let token_b = env.register(
        LoyaltyToken,
        (
            &issuance_id,
            String::from_str(&env, "Bookshop B Points"),
            String::from_str(&env, "BOOK_B"),
            2u32,
        ),
    );

    let token_a_client = LoyaltyTokenClient::new(&env, &token_a);
    let token_b_client = LoyaltyTokenClient::new(&env, &token_b);

    Ctx {
        env,
        admin,
        merchant_a,
        merchant_b,
        customer,
        issuance_id,
        token_a,
        token_b,
        issuance,
        token_a_client,
        token_b_client,
    }
}

fn register_cafe(ctx: &Ctx, cap: i128, window: u64) {
    ctx.issuance
        .register_merchant(&ctx.merchant_a, &ctx.token_a, &cap, &window);
}

fn register_bookshop(ctx: &Ctx, cap: i128, window: u64) {
    ctx.issuance
        .register_merchant(&ctx.merchant_b, &ctx.token_b, &cap, &window);
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

#[test]
fn register_merchant_stores_config_and_emits_event() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);

    // Verify event from the register call (last invocation).
    let events = ctx.env.events().all();
    let published = events.events();
    assert!(!published.is_empty(), "MemberRegistered event expected");

    let cfg = ctx.issuance.merchant_config(&ctx.merchant_a).unwrap();
    assert_eq!(cfg.token, ctx.token_a);
    assert_eq!(cfg.cap, 100);
    assert_eq!(cfg.cap_window_secs, 86400);
}

#[test]
fn register_merchant_requires_admin() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let issuance_id = env.register(PointsIssuance, (&admin,));
    let client = PointsIssuanceClient::new(&env, &issuance_id);
    let token = env.register(
        LoyaltyToken,
        (
            &issuance_id,
            String::from_str(&env, "T"),
            String::from_str(&env, "T"),
            2u32,
        ),
    );

    env.set_auths(&[]);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        client.register_merchant(&Address::generate(&env), &token, &50, &86400)
    }));
    assert!(res.is_err(), "register without admin auth should fail");
}

#[test]
fn set_cap_updates_config() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);
    ctx.issuance.set_cap(&ctx.merchant_a, &250, &43200);

    let cfg = ctx.issuance.merchant_config(&ctx.merchant_a).unwrap();
    assert_eq!(cfg.cap, 250);
    assert_eq!(cfg.cap_window_secs, 43200);
}

#[test]
fn merchant_token_is_immutable_after_activity() {
    let ctx = new_ctx();
    register_cafe(&ctx, 1000, 86400);

    // No activity yet: token may still be swapped before any points exist.
    ctx.issuance
        .register_merchant(&ctx.merchant_a, &ctx.token_b, &1000, &86400);
    assert_eq!(
        ctx.issuance.merchant_config(&ctx.merchant_a).unwrap().token,
        ctx.token_b
    );

    // Issuing creates activity; the token becomes immutable from now on.
    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &10);

    // Re-registering with a *different* token is rejected.
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance
            .register_merchant(&ctx.merchant_a, &ctx.token_a, &1000, &86400)
    }));
    assert!(res.is_err(), "token change after activity should fail");

    // Re-registering with the *same* token (e.g. cap update) stays allowed.
    ctx.issuance
        .register_merchant(&ctx.merchant_a, &ctx.token_b, &2000, &86400);
    let cfg = ctx.issuance.merchant_config(&ctx.merchant_a).unwrap();
    assert_eq!(cfg.cap, 2000);
    assert_eq!(cfg.token, ctx.token_b);
}

#[test]
fn totals_and_config_ttl_refreshed_on_write() {
    let ctx = new_ctx();
    register_cafe(&ctx, 1000, 86400);
    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &100);

    // In-use persistent keys carry the bounded storage TTL after a write,
    // rather than sitting at the protocol-minimum default of 4096.
    let totals_ttl = ctx.env.as_contract(&ctx.issuance_id, || {
        ctx.env
            .storage()
            .persistent()
            .get_ttl(&crate::DataKey::Totals(ctx.merchant_a.clone()))
    });
    let cfg_ttl = ctx.env.as_contract(&ctx.issuance_id, || {
        ctx.env
            .storage()
            .persistent()
            .get_ttl(&crate::DataKey::MerchantConfig(ctx.merchant_a.clone()))
    });
    assert_eq!(totals_ttl, crate::STORAGE_TTL);
    assert_eq!(cfg_ttl, crate::STORAGE_TTL);
}

// ---------------------------------------------------------------------------
// Issue + cap
// ---------------------------------------------------------------------------

#[test]
fn issue_mints_and_tracks_totals() {
    let ctx = new_ctx();
    register_cafe(&ctx, 1000, 86400);

    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &300);

    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 300);
    assert_eq!(
        ctx.issuance
            .issued_this_window(&ctx.merchant_a, &ctx.customer),
        300
    );

    let totals: IssuanceTotals = ctx.issuance.totals(&ctx.merchant_a).unwrap();
    assert_eq!(totals.total_issued, 300);
    assert_eq!(totals.purchase_count, 1);
}

#[test]
fn issue_across_merchants_is_isolated() {
    let ctx = new_ctx();
    register_cafe(&ctx, 1000, 86400);
    register_bookshop(&ctx, 1000, 86400);

    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &500);
    ctx.issuance.issue(&ctx.merchant_b, &ctx.customer, &700);

    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 500);
    assert_eq!(ctx.token_b_client.balance(&ctx.customer), 700);
    assert_eq!(
        ctx.issuance.totals(&ctx.merchant_a).unwrap().total_issued,
        500
    );
    assert_eq!(
        ctx.issuance.totals(&ctx.merchant_b).unwrap().total_issued,
        700
    );
}

#[test]
fn issue_rejects_when_cap_exceeded() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);

    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &60);

    // Rejected: 60 + 60 > 100
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &60)
    }));
    assert!(res.is_err(), "second issuance over cap should fail");

    // Customer received only the first grant.
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 60);

    // Sanity: another customer is unaffected.
    let other = Address::generate(&ctx.env);
    ctx.issuance.issue(&ctx.merchant_a, &other, &40);
    assert_eq!(ctx.token_a_client.balance(&other), 40);
}

#[test]
fn issue_rejects_zero_and_negative() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &0)
    }));
    assert!(res.is_err());

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &(-5))
    }));
    assert!(res.is_err());
}

#[test]
fn issue_requires_merchant_auth() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);

    ctx.env.set_auths(&[]);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &10)
    }));
    assert!(res.is_err(), "issue without merchant auth should fail");
}

#[test]
fn cap_resets_in_new_window() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let issuance_id = env.register(PointsIssuance, (&admin,));
    let client = PointsIssuanceClient::new(&env, &issuance_id);
    let merchant = generate_addresses(&env, 1)[0].clone();
    let customer = generate_addresses(&env, 1)[0].clone();
    let token = env.register(
        LoyaltyToken,
        (
            &issuance_id,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            2u32,
        ),
    );

    // 1-second window => every new second is a fresh bucket.
    client.register_merchant(&merchant, &token, &10, &1u64);
    client.issue(&merchant, &customer, &10);
    assert_eq!(LoyaltyTokenClient::new(&env, &token).balance(&customer), 10);

    // Advance the ledger 2 seconds => bucket rolls over, cap applies again.
    env.ledger().set_timestamp(env.ledger().timestamp() + 2);
    client.issue(&merchant, &customer, &5);
    assert_eq!(LoyaltyTokenClient::new(&env, &token).balance(&customer), 15);
}

#[test]
fn expired_window_buckets_stop_counting() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let issuance_id = env.register(PointsIssuance, (&admin,));
    let client = PointsIssuanceClient::new(&env, &issuance_id);
    let merchant = generate_addresses(&env, 1)[0].clone();
    let customer = generate_addresses(&env, 1)[0].clone();
    let token = env.register(
        LoyaltyToken,
        (
            &issuance_id,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            2u32,
        ),
    );

    // A huge window so the bucket never rolls over during the test; we expire
    // the bucket key via the ledger sequence instead of a timestamp boundary.
    client.register_merchant(&merchant, &token, &100, &2_000_000u64);
    client.issue(&merchant, &customer, &60);
    assert_eq!(client.issued_this_window(&merchant, &customer), 60);

    // TTL for a 2_000_000s window is (2_000_000 / 5) * 3 = 1_200_000 ledgers,
    // so live_until = 1_200_000. Advancing past that expires the entry.
    env.ledger().set_sequence_number(1_200_001);
    assert_eq!(
        client.issued_this_window(&merchant, &customer),
        0,
        "an expired window bucket must stop counting toward the cap"
    );

    // Cap enforcement resets: a further issuance up to the full cap succeeds.
    client.issue(&merchant, &customer, &60);
    assert_eq!(
        LoyaltyTokenClient::new(&env, &token).balance(&customer),
        120
    );
}

#[test]
fn stale_window_bucket_swept_when_new_bucket_opens() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let issuance_id = env.register(PointsIssuance, (&admin,));
    let client = PointsIssuanceClient::new(&env, &issuance_id);
    let merchant = generate_addresses(&env, 1)[0].clone();
    let customer = generate_addresses(&env, 1)[0].clone();
    let token = env.register(
        LoyaltyToken,
        (
            &issuance_id,
            String::from_str(&env, "Cafe"),
            String::from_str(&env, "CAFE"),
            2u32,
        ),
    );

    // 1-second window => every new second is a fresh bucket.
    client.register_merchant(&merchant, &token, &10, &1u64);
    client.issue(&merchant, &customer, &5);

    let w0 = env.ledger().timestamp();
    let key0 = crate::DataKey::WindowIssued(merchant.clone(), customer.clone(), w0);
    let has0 = env.as_contract(&issuance_id, || env.storage().temporary().has(&key0));
    assert!(has0, "current bucket should exist");

    // Advance exactly one window: writing the new bucket must drop the old one
    // opportunistically instead of leaving it to expire on its own.
    env.ledger().set_timestamp(env.ledger().timestamp() + 1);
    client.issue(&merchant, &customer, &3);

    let w1 = w0 + 1;
    let key1 = crate::DataKey::WindowIssued(merchant.clone(), customer.clone(), w1);
    let has1 = env.as_contract(&issuance_id, || env.storage().temporary().has(&key1));
    let has0_after = env.as_contract(&issuance_id, || env.storage().temporary().has(&key0));
    assert!(has1, "new bucket should exist");
    assert!(!has0_after, "stale previous bucket should be swept");
}

// ---------------------------------------------------------------------------
// Credit / burn (settlement-facing)
// ---------------------------------------------------------------------------

#[test]
fn credit_requires_settlement() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);

    ctx.env.set_auths(&[]);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance.credit(&ctx.merchant_a, &ctx.customer, &10)
    }));
    assert!(res.is_err(), "credit without settlement should fail");
}

#[test]
fn credit_mints_when_settlement_set_and_authorized() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);

    let settlement = Address::generate(&ctx.env);
    ctx.issuance.set_settlement(&settlement);

    // Auth check: only the settlement address may trigger credit. We mock that
    // address's authorization and verify minting happens.
    let mock = soroban_sdk::testutils::MockAuth {
        address: &settlement,
        invoke: &soroban_sdk::testutils::MockAuthInvoke {
            contract: &ctx.issuance_id,
            fn_name: "credit",
            args: (ctx.merchant_a.clone(), ctx.customer.clone(), 40i128).into_val(&ctx.env),
            sub_invokes: &[],
        },
    };
    ctx.env.mock_auths(&[mock]);
    ctx.issuance.credit(&ctx.merchant_a, &ctx.customer, &40);
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 40);
}

#[test]
fn burn_records_totals() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);

    let settlement = Address::generate(&ctx.env);
    ctx.issuance.set_settlement(&settlement);

    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &100);
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 100);

    // burn is an accounting call (settlement actually burns tokens directly).
    ctx.issuance.burn(&ctx.merchant_a, &ctx.customer, &40);
    let totals = ctx.issuance.totals(&ctx.merchant_a).unwrap();
    assert_eq!(totals.total_burned, 40);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance.burn(&ctx.merchant_a, &ctx.customer, &(-1))
    }));
    assert!(res.is_err(), "negative burn should fail");
}

#[test]
fn admin_can_burn_when_no_settlement() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);
    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &100);
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 100);

    // No settlement configured: the protocol admin is the sanctioned burner.
    let mock = soroban_sdk::testutils::MockAuth {
        address: &ctx.admin,
        invoke: &soroban_sdk::testutils::MockAuthInvoke {
            contract: &ctx.issuance_id,
            fn_name: "burn",
            args: (ctx.merchant_a.clone(), ctx.customer.clone(), 40i128).into_val(&ctx.env),
            sub_invokes: &[],
        },
    };
    ctx.env.mock_auths(&[mock]);
    ctx.issuance.burn(&ctx.merchant_a, &ctx.customer, &40);
    let totals = ctx.issuance.totals(&ctx.merchant_a).unwrap();
    assert_eq!(totals.total_burned, 40);
}

#[test]
fn settlement_can_still_burn() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);
    let settlement = Address::generate(&ctx.env);
    ctx.issuance.set_settlement(&settlement);
    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &100);

    // The settlement contract remains the authorized burner when configured.
    let mock = soroban_sdk::testutils::MockAuth {
        address: &settlement,
        invoke: &soroban_sdk::testutils::MockAuthInvoke {
            contract: &ctx.issuance_id,
            fn_name: "burn",
            args: (ctx.merchant_a.clone(), ctx.customer.clone(), 40i128).into_val(&ctx.env),
            sub_invokes: &[],
        },
    };
    ctx.env.mock_auths(&[mock]);
    ctx.issuance.burn(&ctx.merchant_a, &ctx.customer, &40);
    let totals = ctx.issuance.totals(&ctx.merchant_a).unwrap();
    assert_eq!(totals.total_burned, 40);
}

#[test]
fn burn_rejects_unauthorized_third_party() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);
    let settlement = Address::generate(&ctx.env);
    ctx.issuance.set_settlement(&settlement);

    // A random address is neither the settlement contract nor the admin.
    let attacker = Address::generate(&ctx.env);
    let mock = soroban_sdk::testutils::MockAuth {
        address: &attacker,
        invoke: &soroban_sdk::testutils::MockAuthInvoke {
            contract: &ctx.issuance_id,
            fn_name: "burn",
            args: (ctx.merchant_a.clone(), ctx.customer.clone(), 40i128).into_val(&ctx.env),
            sub_invokes: &[],
        },
    };
    ctx.env.mock_auths(&[mock]);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance.burn(&ctx.merchant_a, &ctx.customer, &40)
    }));
    assert!(
        res.is_err(),
        "third-party burn should be rejected with NotAuthorized"
    );
}

// ---------------------------------------------------------------------------
// Error codes
// ---------------------------------------------------------------------------

#[test]
fn unregistered_merchant_fails() {
    let ctx = new_ctx();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &10)
    }));
    assert!(res.is_err());
}

#[test]
fn merchant_config_of_unknown_is_none() {
    let ctx = new_ctx();
    assert!(ctx.issuance.merchant_config(&ctx.merchant_a).is_none());
    assert_eq!(
        ctx.issuance
            .issued_this_window(&ctx.merchant_a, &ctx.customer),
        0
    );
}

#[test]
fn event_payloads_exist() {
    let ctx = new_ctx();
    register_cafe(&ctx, 100, 86400);
    ctx.env.ledger().set_timestamp(1_700_000_000);
    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &10);

    let events = ctx.env.events().all();
    let published = events.events();
    // MemberRegistered (register) + Issued (issue) events were emitted.
    assert!(
        published.len() >= 2,
        "expected >=2 events, got {}",
        published.len()
    );
    let last = &published[published.len() - 1];
    let _ = &last.body;
}
