#![cfg_attr(target_family = "wasm", no_std)]
#![allow(deprecated)]

//! Tapestry Settlement contract.
//!
//! Owns cross-merchant conversion rules and the net-obligation ledger. A
//! redemption locks the *issuing* merchant's points into the settlement vault
//! (`token.transfer_from` with the customer's prior allowance), converts them
//! at the stored rate, and asks the points-issuance contract to credit the
//! *receiving* merchant's points to the customer.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, vec, Address, Env,
    IntoVal, Symbol, Vec,
};

// ---------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------

#[contract]
pub struct Settlement;

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataKey {
    Admin,
    Issuance,
    Rate(Address, Address),       // from_merchant -> to_merchant
    Obligation(Address, Address), // from_merchant -> to_merchant
    EventIndex,
    /// Bounded ring buffer of `SettlementEvent`, newest first.
    History(Address), // keyed by customer for per-customer history
    /// The token `merchant`'s points were locked into the vault with, pinned on
    /// the first redemption. `burn_vault` must burn against this token (never
    /// a re-resolved one) so a later admin reassignment cannot target the
    /// wrong token.
    VaultToken(Address), // merchant -> token address
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rational {
    pub num: u32,
    pub den: u32,
}

/// Result of a rate lookup. Distinguishes a route that was never configured
/// (`Unset`) from one that was explicitly disabled (`Disabled`) so off-chain
/// consumers can render each state precisely.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RateView {
    Unset,
    Disabled,
    Active(Rational),
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettlementEvent {
    pub seq: u64,
    pub customer: Address,
    pub from_merchant: Address,
    pub to_merchant: Address,
    pub amount_in: i128,
    pub amount_out: i128,
}

#[contracterror]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettlementError {
    NotAuthorized = 1,
    NoRate = 2,
    ZeroRate = 3,
    NegativeAmount = 4,
    ZeroAmount = 5,
    ZeroConversion = 6,
    UnknownMerchant = 7,
    NotInitialized = 8,
    Oversettlement = 9,
    Overflow = 10,
    InvalidRate = 11,
    NoVaultToken = 12,
}

const HISTORY_LIMIT: usize = 25;

/// Number of ledgers each persistent key (`History`, `Obligation`,
/// `VaultToken`) is kept alive after its last write. Persistent entries are
/// never deleted on expiry (they are restored at the protocol minimum TTL), so
/// refreshing to a bounded lifetime stops stale keys from accruing rent at the
/// maximum rate while they remain in use.
const STORAGE_TTL: u32 = 1_000_000;

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

#[contractimpl]
impl Settlement {
    pub fn __constructor(env: Env, issuance: Address, admin: Address) {
        env.storage().instance().set(&DataKey::Issuance, &issuance);
        env.storage().instance().set(&DataKey::Admin, &admin);
    }

    // ------------------------------------------------------------------
    // Governance
    // ------------------------------------------------------------------

    /// Set/update the conversion rate so that 1 point of `from_merchant`
    /// converts to `num / den` points of `to_merchant`.
    ///
    /// Example: Café-A -> Bookshop-B at 0.8 means num=4, den=5.
    ///
    /// Supply-inflation bound: `num <= den` (rate at most 1:1) is enforced so
    /// that `credit` can never mint more receiving-merchant points than were
    /// locked at redemption time — the settlement path stays value-conserving.
    pub fn set_rate(env: Env, from: Address, to: Address, num: u32, den: u32) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();

        if from == to {
            panic_with_error!(&env, SettlementError::ZeroRate);
        }
        if num == 0 || den == 0 {
            panic_with_error!(&env, SettlementError::ZeroRate);
        }
        if num > den {
            panic_with_error!(&env, SettlementError::InvalidRate);
        }

        let rate = Rational { num, den };
        env.storage()
            .persistent()
            .set(&DataKey::Rate(from.clone(), to.clone()), &rate);
        env.events()
            .publish((Symbol::new(&env, "RateUpdated"), from, to), (num, den));
    }

    /// Reduce the net obligation `from_merchant` owes `to_merchant` by
    /// `paid_amount` once the merchants reconcile off-chain (bank transfer,
    /// real cash, etc.). Guards against over-settlement.
    pub fn settle(env: Env, from: Address, to: Address, paid_amount: i128) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();

        if paid_amount <= 0 {
            panic_with_error!(&env, SettlementError::ZeroAmount);
        }

        let key = DataKey::Obligation(from.clone(), to.clone());
        let current: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        if paid_amount > current {
            panic_with_error!(&env, SettlementError::Oversettlement);
        }
        let remaining = current - paid_amount;
        env.storage().persistent().set(&key, &remaining);
        refresh_ttl(&env, &key);

        env.events().publish(
            (Symbol::new(&env, "Reconciled"), from, to),
            (paid_amount, remaining),
        );
    }

    /// Destroy `amount` of `merchant` points held in the settlement vault (the
    /// locked points backing redemptions). The vault is the settlement
    /// contract's own balance, so it can burn them directly; the
    /// points-issuance contract records the accounting and emits `Burned`.
    ///
    /// Authorization: protocol admin only. Burning drains the liability
    /// backing the net-obligation ledger, so it must never be reachable by an
    /// arbitrary caller. The token is the one pinned at first redemption
    /// (`VaultToken`), never a freshly re-resolved address, so an admin
    /// reassigning a merchant's token cannot make `burn_vault` target a token
    /// the vault does not hold.
    pub fn burn_vault(env: Env, merchant: Address, amount: i128) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();

        let issuance: Address = env.storage().instance().get(&DataKey::Issuance).unwrap();
        if amount <= 0 {
            panic_with_error!(&env, SettlementError::ZeroAmount);
        }

        let token: Address = env
            .storage()
            .persistent()
            .get(&DataKey::VaultToken(merchant.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, SettlementError::NoVaultToken));
        let vault = env.current_contract_address();

        env.invoke_contract::<()>(
            &token,
            &Symbol::new(&env, "burn"),
            vec![&env, vault.clone().into_val(&env), amount.into_val(&env)],
        );

        env.invoke_contract::<()>(
            &issuance,
            &Symbol::new(&env, "burn"),
            vec![
                &env,
                merchant.into_val(&env),
                vault.into_val(&env),
                amount.into_val(&env),
            ],
        );
    }

    // ------------------------------------------------------------------
    // Cross-merchant redemption
    // ------------------------------------------------------------------

    /// Redeem `amount` of `from_merchant` points held by `customer`, crediting
    /// `to_merchant` points at the stored conversion rate.
    ///
    /// Auth requirements (dashboard submits these as one transaction):
    /// 1. `customer` signs this call;
    /// 2. `customer` previously approved the settlement vault as a spender on
    ///    the from-merchant token via `approve`.
    ///
    /// On success the from-points are locked in the vault, to-points are
    /// credited, and a `Redeemed` event plus history entry are recorded.
    pub fn redeem(
        env: Env,
        customer: Address,
        from_merchant: Address,
        to_merchant: Address,
        amount: i128,
    ) -> i128 {
        customer.require_auth();

        if amount <= 0 {
            panic_with_error!(&env, SettlementError::ZeroAmount);
        }

        let rate: Rational = match env
            .storage()
            .persistent()
            .get::<_, Rational>(&DataKey::Rate(from_merchant.clone(), to_merchant.clone()))
        {
            Some(r) if r.num == 0 => panic_with_error!(&env, SettlementError::NoRate),
            Some(r) => r,
            None => panic_with_error!(&env, SettlementError::NoRate),
        };

        let converted = convert(&env, amount, &rate);
        if converted == 0 {
            panic_with_error!(&env, SettlementError::ZeroConversion);
        }

        let issuance: Address = env.storage().instance().get(&DataKey::Issuance).unwrap();

        // 1. Resolve BOTH merchant tokens up front. An unregistered merchant
        //    (from or to) must fail consistently with `UnknownMerchant` before
        //    any state is touched, so the error class is symmetric. The
        //    from-merchant token is pinned on the first redemption so the vault
        //    always locks (and later burns) the same token.
        let from_token: Address = match env
            .storage()
            .persistent()
            .get(&DataKey::VaultToken(from_merchant.clone()))
        {
            Some(t) => t,
            None => {
                let t = token_for(&env, &issuance, &from_merchant);
                env.storage()
                    .persistent()
                    .set(&DataKey::VaultToken(from_merchant.clone()), &t);
                refresh_ttl(&env, &DataKey::VaultToken(from_merchant.clone()));
                t
            }
        };
        let _to_token: Address = token_for(&env, &issuance, &to_merchant);

        let vault = env.current_contract_address();
        env.invoke_contract::<()>(
            &from_token,
            &Symbol::new(&env, "transfer_from"),
            vec![
                &env,
                vault.clone().into_val(&env),
                customer.clone().into_val(&env),
                vault.clone().into_val(&env),
                amount.into_val(&env),
            ],
        );

        // 2. Credit the receiving merchant's points to the customer via the
        //    points-issuance contract (only the settlement contract can mint).
        env.invoke_contract::<()>(
            &issuance,
            &Symbol::new(&env, "credit"),
            vec![
                &env,
                to_merchant.clone().into_val(&env),
                customer.clone().into_val(&env),
                converted.into_val(&env),
            ],
        );

        // 3. Net-obligation ledger: from_merchant now owes to_merchant the
        //    converted value.
        let obl_key = DataKey::Obligation(from_merchant.clone(), to_merchant.clone());
        let net: i128 = env.storage().persistent().get(&obl_key).unwrap_or(0);
        let updated = net
            .checked_add(converted)
            .unwrap_or_else(|| panic_with_error!(&env, SettlementError::Overflow));
        env.storage().persistent().set(&obl_key, &updated);
        refresh_ttl(&env, &obl_key);

        // 4. History + event.
        let seq = next_seq(&env);
        let event = SettlementEvent {
            seq,
            customer: customer.clone(),
            from_merchant: from_merchant.clone(),
            to_merchant: to_merchant.clone(),
            amount_in: amount,
            amount_out: converted,
        };
        push_history(&env, &customer, &event);

        env.events().publish(
            (
                Symbol::new(&env, "Redeemed"),
                seq,
                customer,
                from_merchant,
                to_merchant,
            ),
            (amount, converted),
        );

        converted
    }

    // ------------------------------------------------------------------
    // Views
    // ------------------------------------------------------------------

    /// Look up the conversion rate for `from -> to`.
    ///
    /// Returns `RateView::Unset` when no rate was ever configured, `Disabled`
    /// when the route was explicitly disabled via `disable_rate`, and
    /// `Active(rate)` otherwise.
    pub fn rate(env: Env, from: Address, to: Address) -> RateView {
        match env.storage().persistent().get(&DataKey::Rate(from, to)) {
            Some(Rational { num: 0, .. }) => RateView::Disabled,
            Some(r) => RateView::Active(r),
            None => RateView::Unset,
        }
    }

    /// Disable the conversion route `from -> to`. After this, `rate` reports
    /// `Disabled` and any redemption on the route reverts with `NoRate`.
    pub fn disable_rate(env: Env, from: Address, to: Address) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();

        env.storage().persistent().set(
            &DataKey::Rate(from.clone(), to.clone()),
            &Rational { num: 0, den: 1 },
        );
        env.events()
            .publish((Symbol::new(&env, "RateDisabled"), from, to), ());
    }

    pub fn net_obligation(env: Env, from: Address, to: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Obligation(from, to))
            .unwrap_or(0)
    }

    pub fn admin(env: Env) -> Address {
        env.storage().instance().get(&DataKey::Admin).unwrap()
    }

    pub fn issuance(env: Env) -> Address {
        env.storage().instance().get(&DataKey::Issuance).unwrap()
    }

    /// Latest up-to-25 redemption events for a customer, newest first.
    pub fn history(env: Env, customer: Address) -> Vec<SettlementEvent> {
        env.storage()
            .persistent()
            .get(&DataKey::History(customer))
            .unwrap_or_else(|| vec![&env])
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Integer (floor) conversion: `amount * num / den`, rejecting overflow at the
/// numerator via checked arithmetic.
fn convert(env: &Env, amount: i128, rate: &Rational) -> i128 {
    let num = i128::from(rate.num);
    let den = i128::from(rate.den);
    let scaled = amount
        .checked_mul(num)
        .unwrap_or_else(|| panic_with_error!(env, SettlementError::Overflow));
    scaled / den
}

fn token_for(env: &Env, issuance: &Address, merchant: &Address) -> Address {
    let res: Option<Address> = env.invoke_contract(
        issuance,
        &Symbol::new(env, "token_addr"),
        vec![env, merchant.clone().into_val(env)],
    );
    res.unwrap_or_else(|| panic_with_error!(env, SettlementError::UnknownMerchant))
}

fn next_seq(env: &Env) -> u64 {
    let idx: u64 = env
        .storage()
        .instance()
        .get(&DataKey::EventIndex)
        .unwrap_or(0);
    env.storage()
        .instance()
        .set(&DataKey::EventIndex, &(idx + 1));
    idx
}

/// Append a redemption event to the customer's bounded ring buffer.
///
/// Invariant: index 0 is the newest event; entries are never reordered. When
/// the buffer is full (`HISTORY_LIMIT = 25`) the oldest entry (the last
/// position) is dropped, so a customer always sees exactly their most recent
/// 25 redemptions, newest first. Each event carries a strictly increasing
/// `seq` from the instance-level `EventIndex` counter.
fn push_history(env: &Env, customer: &Address, event: &SettlementEvent) {
    let mut history: Vec<SettlementEvent> = env
        .storage()
        .persistent()
        .get(&DataKey::History(customer.clone()))
        .unwrap_or_else(|| vec![env]);
    history.push_front(event.clone());
    if history.len() > HISTORY_LIMIT as u32 {
        history.pop_back();
    }
    let key = DataKey::History(customer.clone());
    env.storage().persistent().set(&key, &history);
    refresh_ttl(env, &key);
}

/// Refresh the TTL of a persistent key to a bounded lifetime after a write, so
/// in-use keys keep a long life while abandoned keys stop accruing rent at the
/// maximum rate.
fn refresh_ttl(env: &Env, key: &DataKey) {
    env.storage()
        .persistent()
        .extend_ttl(key, STORAGE_TTL, STORAGE_TTL);
}
#[cfg(test)]
mod test;
