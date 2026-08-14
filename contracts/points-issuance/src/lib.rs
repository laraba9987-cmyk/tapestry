#![cfg_attr(target_family = "wasm", no_std)]
#![allow(deprecated)]

//! Tapestry Points-Issuance contract.
//!
//! Registers coalition merchants, configures anti-abuse issuance caps, and is
//! the only authority that can mint any coalition member's points token.
//! Cross-merchant redemption credits are routed here by the settlement
//! contract, so no party can mint outside the protocol.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, vec, Address, Env,
    IntoVal, Symbol,
};

// ---------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------

#[contract]
pub struct PointsIssuance;

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataKey {
    Admin,
    Settlement,
    MerchantConfig(Address),             // merchant profile
    Totals(Address),                     // per-merchant issuance totals
    WindowIssued(Address, Address, u64), // merchant, customer, window_id -> amount
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerchantConfig {
    pub token: Address,
    pub cap: i128,
    pub cap_window_secs: u64,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuanceTotals {
    pub total_issued: i128,
    pub total_burned: i128,
    pub purchase_count: u64,
    pub granted_count: u64,
}

#[contracterror]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssuanceError {
    NotAuthorized = 1,
    NotRegistered = 2,
    ZeroAmount = 3,
    NegativeAmount = 4,
    CapExceeded = 5,
    InvalidCap = 6,
    InvalidWindow = 7,
    InvalidRate = 8,
    Overflow = 9,
    TokenImmutable = 10,
}

/// Number of ledgers `MerchantConfig`/`Totals` are kept alive after their last
/// write. Persistent entries are never deleted on expiry (restored at the
/// protocol minimum TTL), so refreshing to a bounded lifetime keeps in-use keys
/// alive while stopping abandoned keys from accruing rent at the maximum rate.
const STORAGE_TTL: u32 = 1_000_000;

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

#[contractimpl]
impl PointsIssuance {
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
    }

    // ------------------------------------------------------------------
    // Admin / governance
    // ------------------------------------------------------------------

    /// Set the settlement contract that is allowed to perform cross-merchant
    /// redemptions (mint/burn) on behalf of coalition customers.
    pub fn set_settlement(env: Env, settlement: Address) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();
        env.storage()
            .instance()
            .set(&DataKey::Settlement, &settlement);
    }

    /// Register (or update) a coalition merchant and its points token.
    ///
    /// `cap` is the maximum points a single customer may receive per rolling
    /// `cap_window_secs` window. `token` must be a SEP-41 token whose admin is
    /// this contract, so the coalition controls supply.
    ///
    /// Once a merchant has issuance activity (any mint/burn recorded), its
    /// `token` is immutable: reassigning it would strand existing points and
    /// break the settlement vault's token pinning. Cap/window may still be
    /// updated.
    pub fn register_merchant(
        env: Env,
        merchant: Address,
        token: Address,
        cap: i128,
        cap_window_secs: u64,
    ) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();

        if cap < 0 {
            panic_with_error!(&env, IssuanceError::InvalidCap);
        }
        if cap_window_secs == 0 {
            panic_with_error!(&env, IssuanceError::InvalidWindow);
        }

        let existing: Option<MerchantConfig> = env
            .storage()
            .persistent()
            .get(&DataKey::MerchantConfig(merchant.clone()));
        if let Some(prev) = &existing {
            if prev.token != token && has_merchant_activity(&env, &merchant) {
                panic_with_error!(&env, IssuanceError::TokenImmutable);
            }
        }

        let cfg = MerchantConfig {
            token,
            cap,
            cap_window_secs,
        };
        let key = DataKey::MerchantConfig(merchant.clone());
        env.storage().persistent().set(&key, &cfg);
        refresh_ttl(&env, &key);

        env.events()
            .publish((Symbol::new(&env, "MemberRegistered"), merchant), (&cfg,));
    }

    /// Update the anti-abuse cap for a merchant.
    pub fn set_cap(env: Env, merchant: Address, cap: i128, cap_window_secs: u64) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();

        if cap < 0 {
            panic_with_error!(&env, IssuanceError::InvalidCap);
        }
        if cap_window_secs == 0 {
            panic_with_error!(&env, IssuanceError::InvalidWindow);
        }

        let mut cfg: MerchantConfig = env
            .storage()
            .persistent()
            .get(&DataKey::MerchantConfig(merchant.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, IssuanceError::NotRegistered));

        cfg.cap = cap;
        cfg.cap_window_secs = cap_window_secs;
        let key = DataKey::MerchantConfig(merchant.clone());
        env.storage().persistent().set(&key, &cfg);
        refresh_ttl(&env, &key);
        env.events()
            .publish((Symbol::new(&env, "CapUpdated"), merchant), (&cfg,));
    }

    // ------------------------------------------------------------------
    // Issuance
    // ------------------------------------------------------------------

    /// Issue `amount` points to `customer` from `merchant`.
    ///
    /// Authorization: `merchant` (the merchant key) or the protocol admin.
    /// Cap enforcement: the rolling (bucketed) `cap_window_secs` window is
    /// checked on-chain before the token is minted.
    pub fn issue(env: Env, merchant: Address, customer: Address, amount: i128) {
        if amount <= 0 {
            panic_with_error!(&env, IssuanceError::ZeroAmount);
        }

        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        if merchant == admin {
            admin.require_auth();
        } else {
            merchant.require_auth();
        }

        let cfg: MerchantConfig = env
            .storage()
            .persistent()
            .get(&DataKey::MerchantConfig(merchant.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, IssuanceError::NotRegistered));

        let (window, issued_in_window) =
            read_window_state(&env, &merchant, &customer, cfg.cap_window_secs);

        // Checked arithmetic: `issued_in_window + amount` must not overflow
        // i128 even when the admin configured an extreme cap.
        let projected = issued_in_window
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, IssuanceError::CapExceeded));
        if projected > cfg.cap {
            env.events().publish(
                (Symbol::new(&env, "CapReject"), merchant, customer),
                (amount,),
            );
            panic_with_error!(&env, IssuanceError::CapExceeded);
        }

        mint_points(&env, &cfg.token, &customer, amount);

        write_window_state(
            &env,
            &merchant,
            &customer,
            window,
            issued_in_window + amount,
            cfg.cap_window_secs,
        );

        update_totals(&env, &merchant, |t| {
            t.total_issued = checked_add_i128(&env, t.total_issued, amount);
            t.purchase_count += 1;
        });

        env.events()
            .publish((Symbol::new(&env, "Issued"), merchant, customer), (amount,));
    }

    /// Credit `amount` points to `customer` for `merchant`.
    ///
    /// Authorization: the settlement contract only. This is how a
    /// cross-merchant redemption pays out in the *receiving* merchant's
    /// points. Caps deliberately do **not** apply here: a redemption is an
    /// exchange of value, not a purchase, and is bounded by the points locked
    /// at redemption time.
    pub fn credit(env: Env, merchant: Address, customer: Address, amount: i128) {
        require_settlement(&env);
        if amount <= 0 {
            panic_with_error!(&env, IssuanceError::ZeroAmount);
        }

        let cfg: MerchantConfig = env
            .storage()
            .persistent()
            .get(&DataKey::MerchantConfig(merchant.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, IssuanceError::NotRegistered));

        mint_points(&env, &cfg.token, &customer, amount);

        update_totals(&env, &merchant, |t| {
            t.total_issued = checked_add_i128(&env, t.total_issued, amount);
            t.granted_count += 1;
        });

        env.events().publish(
            (Symbol::new(&env, "Credited"), merchant, customer),
            (amount,),
        );
    }

    /// Record a burn event + accounting for `merchant`.
    ///
    /// Authorization: the settlement contract (during cross-merchant
    /// redemption) or the protocol admin (maintenance: retiring stale or
    /// erroneous balances). The settlement contract physically burns the locked
    /// points from **its own vault balance** via the token contract; this
    /// function keeps per-merchant burn accounting and emits the canonical
    /// `Burned` event for the dashboard. When a settlement contract is
    /// configured it is the sole authorized caller; the admin gains a direct
    /// burn lever while no settlement is configured (bootstrap / rotation).
    pub fn burn(env: Env, merchant: Address, holder: Address, amount: i128) {
        if amount <= 0 {
            panic_with_error!(&env, IssuanceError::ZeroAmount);
        }

        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        let settlement: Option<Address> = env.storage().instance().get(&DataKey::Settlement);
        match settlement {
            Some(s) => s.require_auth(),
            None => admin.require_auth(),
        }

        let _: MerchantConfig = env
            .storage()
            .persistent()
            .get(&DataKey::MerchantConfig(merchant.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, IssuanceError::NotRegistered));

        update_totals(&env, &merchant, |t| {
            t.total_burned = checked_add_i128(&env, t.total_burned, amount);
        });
        env.events()
            .publish((Symbol::new(&env, "Burned"), merchant, holder), (amount,));
    }

    // ------------------------------------------------------------------
    // Views
    // ------------------------------------------------------------------

    pub fn admin(env: Env) -> Address {
        env.storage().instance().get(&DataKey::Admin).unwrap()
    }

    pub fn settlement(env: Env) -> Option<Address> {
        env.storage().instance().get(&DataKey::Settlement)
    }

    pub fn merchant_config(env: Env, merchant: Address) -> Option<MerchantConfig> {
        env.storage()
            .persistent()
            .get(&DataKey::MerchantConfig(merchant))
    }

    pub fn token_addr(env: Env, merchant: Address) -> Option<Address> {
        env.storage()
            .persistent()
            .get::<_, MerchantConfig>(&DataKey::MerchantConfig(merchant))
            .map(|c| c.token)
    }

    pub fn totals(env: Env, merchant: Address) -> Option<IssuanceTotals> {
        env.storage().persistent().get(&DataKey::Totals(merchant))
    }

    /// Amount of `merchant` points already issued to `customer` in the current
    /// window. The dashboard uses this to show remaining cap headroom.
    pub fn issued_this_window(env: Env, merchant: Address, customer: Address) -> i128 {
        let cfg: Option<MerchantConfig> = env
            .storage()
            .persistent()
            .get(&DataKey::MerchantConfig(merchant.clone()));
        match cfg {
            Some(c) => read_window_state(&env, &merchant, &customer, c.cap_window_secs).1,
            None => 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn require_settlement(env: &Env) {
    let settlement: Address = env
        .storage()
        .instance()
        .get(&DataKey::Settlement)
        .unwrap_or_else(|| panic_with_error!(env, IssuanceError::NotAuthorized));
    settlement.require_auth();
}

fn mint_points(env: &Env, token: &Address, customer: &Address, amount: i128) {
    env.invoke_contract::<()>(
        token,
        &Symbol::new(env, "mint"),
        vec![env, customer.clone().into_val(env), amount.into_val(env)],
    );
}

/// Read the points already issued to `customer` by `merchant` in the current
/// time bucket.
///
/// Window keys live in **temporary** storage and carry a TTL (see
/// `write_window_state`), so a bucket that has expired stops counting toward
/// the cap — the ledger drops the entry and `get` returns `None` (0).
fn read_window_state(
    env: &Env,
    merchant: &Address,
    customer: &Address,
    window_secs: u64,
) -> (u64, i128) {
    let window = env.ledger().timestamp() / window_secs;
    let key = DataKey::WindowIssued(merchant.clone(), customer.clone(), window);
    let issued: i128 = env.storage().temporary().get(&key).unwrap_or(0);
    (window, issued)
}

fn write_window_state(
    env: &Env,
    merchant: &Address,
    customer: &Address,
    window: u64,
    issued: i128,
    window_secs: u64,
) {
    let key = DataKey::WindowIssued(merchant.clone(), customer.clone(), window);
    env.storage().temporary().set(&key, &issued);
    // Opportunistic cleanup on the hot path: drop the previous bucket for this
    // pair, so a rolling window leaves at most the current bucket (any older
    // stragglers are expired by their own TTL below).
    sweep_previous_bucket(env, merchant, customer, window);
    // Bound the storage footprint: each (merchant, customer, bucket) key is a
    // temporary entry that expires a few window periods after its last write.
    let ttl = window_key_ttl(env, window_secs);
    env.storage().temporary().extend_ttl(&key, ttl, ttl);
}

/// Remove the `window - 1` bucket key for `(merchant, customer)` if present, so
/// stale bucket keys stop counting toward the cap and stop accruing rent.
fn sweep_previous_bucket(env: &Env, merchant: &Address, customer: &Address, window: u64) {
    if window == 0 {
        return;
    }
    let prev = DataKey::WindowIssued(merchant.clone(), customer.clone(), window - 1);
    if env.storage().temporary().has(&prev) {
        env.storage().temporary().remove(&prev);
    }
}

/// Number of ledgers a `WindowIssued` bucket key is kept alive after its last
/// write.
///
/// Approximately three window periods at the ~5s-per-ledger network cadence
/// (`window_secs / 5 * 3`), floored at the temporary-entry minimum TTL (16) and
/// capped at the protocol maximum. This guarantees the current bucket survives
/// its entire window and then expires, so stale buckets stop counting toward
/// the cap and stop accruing rent.
fn window_key_ttl(env: &Env, window_secs: u64) -> u32 {
    let max = env.ledger().max_live_until_ledger();
    let estimate = ((window_secs / 5) * 3).max(16) as u32;
    estimate.min(max)
}

fn update_totals(env: &Env, merchant: &Address, f: impl FnOnce(&mut IssuanceTotals)) {
    let mut t: IssuanceTotals = env
        .storage()
        .persistent()
        .get(&DataKey::Totals(merchant.clone()))
        .unwrap_or(IssuanceTotals {
            total_issued: 0,
            total_burned: 0,
            purchase_count: 0,
            granted_count: 0,
        });
    f(&mut t);
    let key = DataKey::Totals(merchant.clone());
    env.storage().persistent().set(&key, &t);
    refresh_ttl(env, &key);
}

/// Whether a merchant has any recorded issuance activity (mint/burn history),
/// which makes its token immutable.
fn has_merchant_activity(env: &Env, merchant: &Address) -> bool {
    env.storage()
        .persistent()
        .get::<_, IssuanceTotals>(&DataKey::Totals(merchant.clone()))
        .map(|t| {
            t.total_issued != 0
                || t.total_burned != 0
                || t.purchase_count != 0
                || t.granted_count != 0
        })
        .unwrap_or(false)
}

/// Refresh the TTL of a persistent key after a write (see `STORAGE_TTL`).
fn refresh_ttl(env: &Env, key: &DataKey) {
    env.storage()
        .persistent()
        .extend_ttl(key, STORAGE_TTL, STORAGE_TTL);
}

fn checked_add_i128(env: &Env, a: i128, b: i128) -> i128 {
    a.checked_add(b)
        .unwrap_or_else(|| panic_with_error!(env, IssuanceError::Overflow))
}
#[cfg(test)]
mod test;
