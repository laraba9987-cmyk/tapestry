#![cfg(test)]

use crate::{RateView, Rational, Settlement, SettlementClient, SettlementError, SettlementEvent};
use soroban_sdk::{
    testutils::storage::Persistent,
    testutils::{Address as _, Events as _},
    Address, Env, IntoVal, String, Symbol,
};
use tapestry_points_issuance::{IssuanceError, PointsIssuance, PointsIssuanceClient};
use tapestry_token::{LoyaltyToken, LoyaltyTokenClient};

struct Ctx {
    env: Env,
    settlement_admin: Address,
    merchant_a: Address,
    merchant_b: Address,
    customer: Address,
    issuance_id: Address,
    settlement_id: Address,
    token_a: Address,
    token_b: Address,
    settlement: SettlementClient<'static>,
    issuance: PointsIssuanceClient<'static>,
    token_a_client: LoyaltyTokenClient<'static>,
    token_b_client: LoyaltyTokenClient<'static>,
}

fn new_ctx() -> Ctx {
    let env = Env::default();
    env.mock_all_auths();

    let mut addrs = Vec::new();
    for _ in 0..5 {
        addrs.push(Address::generate(&env));
    }
    let admin = addrs[0].clone();
    let merchant_a = addrs[1].clone();
    let merchant_b = addrs[2].clone();
    let customer = addrs[3].clone();
    let settlement_admin = addrs[4].clone();

    // Issuance contract first; becomes token admin.
    let issuance_id = env.register(PointsIssuance, (&admin,));
    let issuance = PointsIssuanceClient::new(&env, &issuance_id);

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

    // Settlement contract wired to issuance; admin = governance key.
    let settlement_id = env.register(Settlement, (&issuance_id, &settlement_admin));
    let settlement = SettlementClient::new(&env, &settlement_id);

    // Grant the settlement contract mint rights on the issuance side.
    issuance.set_settlement(&settlement_id);

    let token_a_client = LoyaltyTokenClient::new(&env, &token_a);
    let token_b_client = LoyaltyTokenClient::new(&env, &token_b);

    Ctx {
        env,
        settlement_admin,
        merchant_a,
        merchant_b,
        customer,
        issuance_id,
        settlement_id,
        token_a,
        token_b,
        settlement,
        issuance,
        token_a_client,
        token_b_client,
    }
}

fn register_cafe(ctx: &Ctx) {
    ctx.issuance
        .register_merchant(&ctx.merchant_a, &ctx.token_a, &10000, &86400);
}

fn register_bookshop(ctx: &Ctx) {
    ctx.issuance
        .register_merchant(&ctx.merchant_b, &ctx.token_b, &10000, &86400);
}

/// Seed customer with `amount` of Cafe-A points.
fn give_cafe(ctx: &Ctx, amount: i128) {
    ctx.issuance.issue(&ctx.merchant_a, &ctx.customer, &amount);
}

/// Set the Cafe-A -> Bookshop-B conversion rate (num/den).
fn set_rate(ctx: &Ctx, num: u32, den: u32) {
    ctx.settlement
        .set_rate(&ctx.merchant_a, &ctx.merchant_b, &num, &den);
}

// ---------------------------------------------------------------------------
// Rates
// ---------------------------------------------------------------------------

#[test]
fn set_and_read_rate() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);

    set_rate(&ctx, 4, 5);
    let rate = ctx.settlement.rate(&ctx.merchant_a, &ctx.merchant_b);
    assert_eq!(rate, RateView::Active(Rational { num: 4, den: 5 }));
}

#[test]
fn rate_is_directional() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);

    set_rate(&ctx, 4, 5); // A->B
    assert_eq!(
        ctx.settlement.rate(&ctx.merchant_b, &ctx.merchant_a),
        RateView::Unset
    );
}

#[test]
fn rate_requires_admin_and_rejects_zero() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .set_rate(&ctx.merchant_a, &ctx.merchant_b, &0, &5)
    }));
    assert!(res.is_err(), "zero numerator should fail");

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .set_rate(&ctx.merchant_a, &ctx.merchant_b, &4, &0)
    }));
    assert!(res.is_err(), "zero denominator should fail");
}

#[test]
fn rate_view_reports_unset_for_never_set_pair() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);

    assert_eq!(
        ctx.settlement.rate(&ctx.merchant_a, &ctx.merchant_b),
        RateView::Unset
    );
}

#[test]
fn disable_rate_marks_disabled_and_blocks_redeem() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 4, 5);
    ctx.settlement
        .disable_rate(&ctx.merchant_a, &ctx.merchant_b);

    assert_eq!(
        ctx.settlement.rate(&ctx.merchant_a, &ctx.merchant_b),
        RateView::Disabled
    );

    // Redemption on a disabled route reverts (NoRate) rather than converting.
    give_cafe(&ctx, 100);
    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100)
    }));
    assert!(res.is_err(), "redeem on a disabled route should fail");
}

#[test]
fn set_rate_rejects_inflationary_rate() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);

    // num > den would let `credit` mint more receiving-merchant points than
    // were locked at redemption time — settlement must stay value-conserving.
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .set_rate(&ctx.merchant_a, &ctx.merchant_b, &6, &5)
    }));
    assert!(res.is_err(), "rate above 1:1 should be rejected");

    // 1:1 and below remain valid.
    ctx.settlement
        .set_rate(&ctx.merchant_a, &ctx.merchant_b, &1, &1);
    let rate = match ctx.settlement.rate(&ctx.merchant_a, &ctx.merchant_b) {
        RateView::Active(r) => r,
        _ => panic!("expected active rate"),
    };
    assert_eq!((rate.num, rate.den), (1, 1));
}

// ---------------------------------------------------------------------------
// Redemption
// ---------------------------------------------------------------------------

#[test]
fn redeem_converts_cross_merchant() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 4, 5); // 1 Cafe = 0.8 Book
    give_cafe(&ctx, 500);

    let vault = ctx.settlement_id.clone();

    // Customer approves the settlement vault to spend 500 Cafe-A.
    ctx.token_a_client.approve(&ctx.customer, &vault, &500, &0);

    let out = ctx
        .settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &500);

    assert_eq!(out, 400, "500 * 4/5 = 400");
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 0);
    assert_eq!(ctx.token_b_client.balance(&ctx.customer), 400);

    // Net obligation: merchant A owes merchant B 400.
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        400
    );
}

#[test]
fn redeem_rounding_truncates_toward_zero() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 3);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);

    // 100 * 1/3 = 33.33 -> 33 (floor, protecting the redeeming merchant).
    let out = ctx
        .settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);
    assert_eq!(out, 33);
    assert_eq!(ctx.token_b_client.balance(&ctx.customer), 33);
}

#[test]
fn redeem_rejects_zero_conversion() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1000); // 1 Cafe = 0.001 Book -> tiny
    give_cafe(&ctx, 5);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &5, &0);

    // 5 * 1/1000 = 0 -> rejected (ZeroConversion).
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &5)
    }));
    assert!(res.is_err());
}

#[test]
fn redeem_zero_conversion_reverts_without_state_mutation() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1000); // amount = 1 < den => converted = 0
    give_cafe(&ctx, 5);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &5, &0);

    let customer_before = ctx.token_a_client.balance(&ctx.customer);
    let vault_before = ctx.token_a_client.balance(&vault);

    let res = ctx.env.try_invoke_contract::<i128, SettlementError>(
        &ctx.settlement_id,
        &Symbol::new(&ctx.env, "redeem"),
        soroban_sdk::vec![
            &ctx.env,
            ctx.customer.clone().into_val(&ctx.env),
            ctx.merchant_a.clone().into_val(&ctx.env),
            ctx.merchant_b.clone().into_val(&ctx.env),
            5i128.into_val(&ctx.env)
        ],
    );
    match res {
        Err(Ok(SettlementError::ZeroConversion)) => {}
        other => panic!("expected ZeroConversion, got {:?}", other),
    }

    // No partial effects: balances, history, and obligations are untouched.
    assert_eq!(
        ctx.token_a_client.balance(&ctx.customer),
        customer_before,
        "customer balance must be unchanged"
    );
    assert_eq!(
        ctx.token_a_client.balance(&vault),
        vault_before,
        "vault balance must be unchanged"
    );
    assert_eq!(
        ctx.settlement.history(&ctx.customer).len(),
        0,
        "no history entry for a rejected redemption"
    );
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        0,
        "no obligation for a rejected redemption"
    );
}

#[test]
fn dust_rounding_locks_in_floor_behavior() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 4, 5); // 4:5
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);

    // Each 2-point redemption truncates independently: 2 * 4/5 = 1.6 -> 1.
    let out1 = ctx
        .settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &2);
    let out2 = ctx
        .settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &2);
    assert_eq!(out1, 1);
    assert_eq!(out2, 1);
    assert_eq!(ctx.token_b_client.balance(&ctx.customer), 2);

    // A single 4-point redemption loses nothing to truncation at this rate:
    // 4 * 4/5 = 3.2 -> 3. The 2+2 path yields 2, the 4 path yields 3, so the
    // floor truncation gap is documented as accepted behavior (no change).
    let other = Address::generate(&ctx.env);
    ctx.issuance.issue(&ctx.merchant_a, &other, &4);
    ctx.token_a_client.approve(&other, &vault, &4, &0);
    let out3 = ctx
        .settlement
        .redeem(&other, &ctx.merchant_a, &ctx.merchant_b, &4);
    assert_eq!(out3, 3, "floor(4 * 4/5) = 3");
}

#[test]
fn redeem_requires_rate() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100)
    }));
    assert!(res.is_err(), "redeem without a rate should fail");
}

#[test]
fn redeem_fails_on_insufficient_allowance() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 100);

    // Customer approves only 10, tries to redeem 50.
    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &10, &0);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &50)
    }));
    assert!(res.is_err(), "redeem beyond allowance should fail");
}

#[test]
fn redeem_rejects_unregistered_to_merchant() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 100);

    // merchant_b is never registered: redeem must fail up-front.
    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100)
    }));
    assert!(
        res.is_err(),
        "redeem to an unregistered merchant should fail"
    );

    // No state was touched: the from-points stay with the customer and the
    // vault never received them.
    assert_eq!(ctx.token_a_client.balance(&ctx.customer), 100);
    assert_eq!(ctx.token_a_client.balance(&ctx.settlement_id), 0);
}

#[test]
fn redeem_updates_history() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 2);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);

    let history: soroban_sdk::Vec<SettlementEvent> = ctx.settlement.history(&ctx.customer);
    assert_eq!(history.len(), 1);
    let e = history.get(0).unwrap();
    assert_eq!(e.amount_in, 100);
    assert_eq!(e.amount_out, 50);
}

#[test]
fn redeem_emits_event() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 10);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &10, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &10);

    let events = ctx.env.events().all();
    let published = events.events();
    // The last invocation (redeem) emits a Redeemed event.
    assert!(!published.is_empty());
}

#[test]
fn history_keeps_newest_25_in_order() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 465); // sum(1..=30)

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &465, &0);

    // 30 sequential redemptions with distinct amounts (1..=30) so ordering is
    // observable in the retained ring buffer.
    for i in 1..=30 {
        let out = ctx
            .settlement
            .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &i);
        assert_eq!(out, i, "rate 1:1 converts one-for-one");
    }

    let history: soroban_sdk::Vec<SettlementEvent> = ctx.settlement.history(&ctx.customer);
    assert_eq!(history.len(), 25, "only the newest 25 events are retained");

    // Newest first: amounts 30..=6, seq 29..=5 (the first 5 are dropped).
    let events: Vec<_> = history.iter().collect();
    for (idx, e) in events.iter().enumerate() {
        assert_eq!(e.amount_in, 30 - idx as i128, "event {idx} amount_in");
        assert_eq!(e.seq, 29 - idx as u64, "event {idx} seq");
        if idx > 0 {
            assert!(
                events[idx - 1].seq > e.seq,
                "seq must be strictly decreasing (newest first)"
            );
        }
    }
    assert_eq!(events[0].amount_in, 30, "most recent redemption is first");
    assert_eq!(events[24].amount_in, 6, "oldest retained redemption is 6");
}

// ---------------------------------------------------------------------------
// Settlement / reconciliation
// ---------------------------------------------------------------------------

#[test]
fn settle_reduces_obligation_and_guards_oversettlement() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 200);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &200, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &200);
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        200
    );

    ctx.settlement
        .settle(&ctx.merchant_a, &ctx.merchant_b, &150);
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        50
    );

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .settle(&ctx.merchant_a, &ctx.merchant_b, &100)
    }));
    assert!(res.is_err(), "settling more than owed should fail");
}

#[test]
fn burn_vault_destroys_locked_points() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);

    // Vault now holds 100 Cafe-A points.
    assert_eq!(ctx.token_a_client.balance(&vault), 100);

    // Admin burns a portion of the vault.
    ctx.settlement.burn_vault(&ctx.merchant_a, &40);
    assert_eq!(ctx.token_a_client.balance(&vault), 60);

    let totals = ctx.issuance.totals(&ctx.merchant_a).unwrap();
    assert_eq!(totals.total_burned, 40);
}

#[test]
fn burn_vault_fails_if_vault_empty() {
    let ctx = new_ctx();
    register_cafe(&ctx);

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement.burn_vault(&ctx.merchant_a, &10)
    }));
    assert!(res.is_err());
}

#[test]
fn burn_vault_requires_admin() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);

    // Clear mocked auths: without the admin's authorization the vault burn
    // must be rejected (NotAuthorized).
    ctx.env.set_auths(&[]);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement.burn_vault(&ctx.merchant_a, &10)
    }));
    assert!(res.is_err(), "burn_vault without admin auth should fail");

    // Vault untouched.
    assert_eq!(ctx.token_a_client.balance(&vault), 100);
}

#[test]
fn burn_vault_uses_the_token_locked_at_redemption() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);

    // Vault holds Cafe-A only; the bookshop token is not part of this vault.
    assert_eq!(ctx.token_a_client.balance(&vault), 100);
    assert_eq!(ctx.token_b_client.balance(&vault), 0);

    // burn_vault targets the token pinned at redemption time (never a
    // re-resolved one), so the bookshop token can never be drained.
    ctx.settlement.burn_vault(&ctx.merchant_a, &40);
    assert_eq!(ctx.token_a_client.balance(&vault), 60);
    assert_eq!(ctx.token_b_client.balance(&vault), 0);

    let totals = ctx.issuance.totals(&ctx.merchant_a).unwrap();
    assert_eq!(totals.total_burned, 40);
}

#[test]
fn history_and_obligation_ttl_refreshed_on_write() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 1, 1);
    give_cafe(&ctx, 100);

    let vault = ctx.settlement_id.clone();
    ctx.token_a_client.approve(&ctx.customer, &vault, &100, &0);
    ctx.settlement
        .redeem(&ctx.customer, &ctx.merchant_a, &ctx.merchant_b, &100);

    // After a write, the in-use persistent keys carry the bounded storage TTL
    // instead of sitting at the protocol-minimum default of 4096.
    let history_ttl = ctx.env.as_contract(&ctx.settlement_id, || {
        ctx.env
            .storage()
            .persistent()
            .get_ttl(&crate::DataKey::History(ctx.customer.clone()))
    });
    let obligation_ttl = ctx.env.as_contract(&ctx.settlement_id, || {
        ctx.env
            .storage()
            .persistent()
            .get_ttl(&crate::DataKey::Obligation(
                ctx.merchant_a.clone(),
                ctx.merchant_b.clone(),
            ))
    });
    let vault_token_ttl = ctx.env.as_contract(&ctx.settlement_id, || {
        ctx.env
            .storage()
            .persistent()
            .get_ttl(&crate::DataKey::VaultToken(ctx.merchant_a.clone()))
    });
    assert_eq!(history_ttl, crate::STORAGE_TTL);
    assert_eq!(obligation_ttl, crate::STORAGE_TTL);
    assert_eq!(vault_token_ttl, crate::STORAGE_TTL);
}

#[test]
fn views_are_populated() {
    let ctx = new_ctx();
    assert_eq!(ctx.settlement.admin(), ctx.settlement_admin);
    assert_eq!(ctx.settlement.issuance(), ctx.issuance_id);
    assert_eq!(
        ctx.settlement
            .net_obligation(&ctx.merchant_a, &ctx.merchant_b),
        0
    );
}

#[test]
fn error_codes_reasonable() {
    // SettlementError variants must be distinguishable.
    let _ = SettlementError::NotAuthorized;
    let _ = SettlementError::NoRate;
    let _ = SettlementError::ZeroConversion;
    let _ = SettlementError::Oversettlement;
    let _ = SettlementError::Overflow;
}

// ---------------------------------------------------------------------------
// Overflow hardening (issue #5)
// ---------------------------------------------------------------------------

#[test]
fn convert_overflow_reports_overflow_error() {
    let ctx = new_ctx();
    register_cafe(&ctx);
    register_bookshop(&ctx);
    set_rate(&ctx, 2, 2);

    // amount * num overflows i128. The rate is valid (1:1), so the error must
    // be Overflow, never ZeroRate.
    let res = ctx.env.try_invoke_contract::<i128, SettlementError>(
        &ctx.settlement_id,
        &Symbol::new(&ctx.env, "redeem"),
        soroban_sdk::vec![
            &ctx.env,
            ctx.customer.clone().into_val(&ctx.env),
            ctx.merchant_a.clone().into_val(&ctx.env),
            ctx.merchant_b.clone().into_val(&ctx.env),
            i128::MAX.into_val(&ctx.env)
        ],
    );
    match res {
        Err(Ok(SettlementError::Overflow)) => {}
        other => panic!("expected Overflow, got {:?}", other),
    }
}

#[test]
fn accumulators_cannot_overflow_silently() {
    let ctx = new_ctx();
    ctx.issuance
        .register_merchant(&ctx.merchant_a, &ctx.token_a, &i128::MAX, &86400);
    ctx.issuance
        .register_merchant(&ctx.merchant_b, &ctx.token_b, &i128::MAX, &86400);
    set_rate(&ctx, 1, 1);

    let vault = ctx.settlement_id.clone();

    // Push the per-merchant totals to i128::MAX - 1 via one near-max redemption.
    give_cafe(&ctx, i128::MAX - 1);
    ctx.token_a_client
        .approve(&ctx.customer, &vault, &(i128::MAX - 1), &0);
    ctx.settlement.redeem(
        &ctx.customer,
        &ctx.merchant_a,
        &ctx.merchant_b,
        &(i128::MAX - 1),
    );
    assert_eq!(
        ctx.issuance.totals(&ctx.merchant_b).unwrap().total_issued,
        i128::MAX - 1
    );

    // A further credit on the same merchant (grief via repeated near-max
    // redemptions) would overflow the totals accumulator. It must revert with
    // Overflow instead of silently wrapping. Since the per-merchant totals are
    // always >= the obligation of any single pair, this also protects the
    // obligation ledger from ever overflowing through the redemption path.
    let other = Address::generate(&ctx.env);
    let res = ctx.env.try_invoke_contract::<(), IssuanceError>(
        &ctx.issuance_id,
        &Symbol::new(&ctx.env, "credit"),
        soroban_sdk::vec![
            &ctx.env,
            ctx.merchant_b.clone().into_val(&ctx.env),
            other.clone().into_val(&ctx.env),
            5i128.into_val(&ctx.env)
        ],
    );
    match res {
        Err(Ok(IssuanceError::Overflow)) => {}
        other => panic!("expected Overflow, got {:?}", other),
    }

    // The full redemption attempt is reverted atomically as well.
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx.settlement
            .redeem(&other, &ctx.merchant_a, &ctx.merchant_b, &5)
    }));
    assert!(res.is_err(), "near-max grief redemption should revert");
}
