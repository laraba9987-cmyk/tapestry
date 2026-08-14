#![cfg_attr(target_family = "wasm", no_std)]
#![allow(deprecated)]

//! Tapestry LoyaltyToken — a minimal SEP-41-compatible Soroban token.
//!
//! Each coalition merchant gets its own instance. The `admin` of the token is
//! always the Tapestry points-issuance contract, so minting is only ever
//! reachable through the protocol (where the anti-abuse cap lives).
//!
//! Strictly a SEP-41 store of value: no business logic lives here.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, Address, Env, String,
};

#[contract]
pub struct LoyaltyToken;

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataKey {
    Admin,
    Name,
    Symbol,
    Decimals,
    Balance(Address),
    Allowance(Address, Address), // from -> spender
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowanceData {
    pub amount: i128,
    pub live_until_ledger: u32,
}

#[contracterror]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenError {
    NegativeAmount = 1,
    InsufficientBalance = 2,
    InsufficientAllowance = 3,
    AllowanceExpired = 4,
    InvalidLiveUntilLedger = 5,
}

#[contractimpl]
impl LoyaltyToken {
    pub fn __constructor(env: Env, admin: Address, name: String, symbol: String, decimals: u32) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Name, &name);
        env.storage().instance().set(&DataKey::Symbol, &symbol);
        env.storage().instance().set(&DataKey::Decimals, &decimals);
    }

    // ---- SEP-41 meta -------------------------------------------------------

    pub fn name(env: Env) -> String {
        env.storage().instance().get(&DataKey::Name).unwrap()
    }

    pub fn symbol(env: Env) -> String {
        env.storage().instance().get(&DataKey::Symbol).unwrap()
    }

    pub fn decimals(env: Env) -> u32 {
        env.storage().instance().get(&DataKey::Decimals).unwrap()
    }

    pub fn admin(env: Env) -> Address {
        env.storage().instance().get(&DataKey::Admin).unwrap()
    }

    pub fn set_admin(env: Env, new_admin: Address) {
        let admin = env
            .storage()
            .instance()
            .get::<_, Address>(&DataKey::Admin)
            .unwrap();
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &new_admin);
    }

    // ---- SEP-41 balances & transfers ---------------------------------------

    pub fn balance(env: Env, id: Address) -> i128 {
        if id == env.current_contract_address() {
            // no self-balance concept
        }
        env.storage()
            .persistent()
            .get(&DataKey::Balance(id))
            .unwrap_or(0)
    }

    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        from.require_auth();
        if amount < 0 {
            panic_with_error!(&env, TokenError::NegativeAmount);
        }
        Self::do_transfer(&env, from.clone(), to, amount);
    }

    // ---- SEP-41 allowances --------------------------------------------------

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        live_until_ledger: u32,
    ) {
        from.require_auth();
        if amount < 0 {
            panic_with_error!(&env, TokenError::NegativeAmount);
        }
        let ledger = env.ledger().sequence();
        if live_until_ledger != 0 && live_until_ledger < ledger {
            panic_with_error!(&env, TokenError::InvalidLiveUntilLedger);
        }
        env.storage().persistent().set(
            &DataKey::Allowance(from.clone(), spender.clone()),
            &AllowanceData {
                amount,
                live_until_ledger,
            },
        );
        env.events()
            .publish(("approve", from.clone(), spender.clone()), (amount, ledger));
    }

    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        let data: Option<AllowanceData> = env
            .storage()
            .persistent()
            .get(&DataKey::Allowance(from, spender));
        match data {
            Some(a)
                if a.live_until_ledger != 0 && a.live_until_ledger < env.ledger().sequence() =>
            {
                0
            }
            Some(a) => a.amount,
            None => 0,
        }
    }

    pub fn transfer_from(env: Env, spender: Address, from: Address, to: Address, amount: i128) {
        spender.require_auth();
        if amount < 0 {
            panic_with_error!(&env, TokenError::NegativeAmount);
        }
        Self::require_allowance(&env, from.clone(), spender.clone(), amount);
        Self::spend_allowance(&env, from.clone(), spender.clone(), amount);
        Self::do_transfer(&env, from.clone(), to, amount);
    }

    // ---- SEP-41 mint / burn -------------------------------------------------

    pub fn mint(env: Env, to: Address, amount: i128) {
        let admin = env
            .storage()
            .instance()
            .get::<_, Address>(&DataKey::Admin)
            .unwrap();
        admin.require_auth();
        if amount < 0 {
            panic_with_error!(&env, TokenError::NegativeAmount);
        }
        Self::add_balance(&env, to.clone(), amount);
        env.events().publish(("mint", to), (amount,));
    }

    pub fn burn(env: Env, from: Address, amount: i128) {
        from.require_auth();
        if amount < 0 {
            panic_with_error!(&env, TokenError::NegativeAmount);
        }
        Self::subtract_balance(&env, from.clone(), amount);
        env.events().publish(("burn", from), (amount,));
    }

    pub fn burn_from(env: Env, spender: Address, from: Address, amount: i128) {
        spender.require_auth();
        if amount < 0 {
            panic_with_error!(&env, TokenError::NegativeAmount);
        }
        Self::require_allowance(&env, from.clone(), spender.clone(), amount);
        Self::spend_allowance(&env, from.clone(), spender.clone(), amount);
        Self::subtract_balance(&env, from, amount);
    }

    // ---- internal helpers ----------------------------------------------------

    pub(crate) fn add_balance(env: &Env, id: Address, amount: i128) {
        let bal = Self::balance(env.clone(), id.clone());
        env.storage()
            .persistent()
            .set(&DataKey::Balance(id), &(bal + amount));
    }

    pub(crate) fn subtract_balance(env: &Env, id: Address, amount: i128) {
        let bal = Self::balance(env.clone(), id.clone());
        if bal < amount {
            panic_with_error!(env, TokenError::InsufficientBalance);
        }
        env.storage()
            .persistent()
            .set(&DataKey::Balance(id), &(bal - amount));
    }

    pub(crate) fn do_transfer(env: &Env, from: Address, to: Address, amount: i128) {
        Self::subtract_balance(env, from.clone(), amount);
        Self::add_balance(env, to.clone(), amount);
        env.events().publish(("transfer", from, to), (amount,));
    }

    /// Assert `spender` holds a live allowance of at least `amount` from
    /// `from`. Expiry is reported distinctly from insufficiency so callers (and
    /// users) can tell a stale approval apart from an exhausted one.
    pub(crate) fn require_allowance(env: &Env, from: Address, spender: Address, amount: i128) {
        let data: Option<AllowanceData> = env
            .storage()
            .persistent()
            .get(&DataKey::Allowance(from.clone(), spender.clone()));
        match data {
            Some(a)
                if a.live_until_ledger != 0 && a.live_until_ledger < env.ledger().sequence() =>
            {
                panic_with_error!(env, TokenError::AllowanceExpired);
            }
            Some(a) if a.amount < amount => {
                panic_with_error!(env, TokenError::InsufficientAllowance);
            }
            None => panic_with_error!(env, TokenError::InsufficientAllowance),
            _ => {}
        }
    }

    pub(crate) fn spend_allowance(env: &Env, from: Address, spender: Address, amount: i128) {
        let key = DataKey::Allowance(from.clone(), spender.clone());
        let data: AllowanceData = env.storage().persistent().get(&key).unwrap();
        let remaining = data.amount - amount;
        env.storage().persistent().set(
            &key,
            &AllowanceData {
                amount: remaining,
                live_until_ledger: data.live_until_ledger,
            },
        );
    }
}
#[cfg(test)]
mod test;
