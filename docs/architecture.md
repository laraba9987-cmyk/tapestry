# Tapestry — Architecture

> **Status:** Milestone 1 (Testnet). Interfaces defined before implementation; see
> `conversion-rules.md` for the redemption rate model.

Tapestry is a composable coalition loyalty protocol on Stellar/Soroban. Merchants
issue loyalty points as SEP-41 tokens; points are interoperable across the coalition
(earn at Merchant A, redeem at Merchant B) through on-chain conversion rules and
anti-abuse issuance caps.

## System diagram

```
                       ┌──────────────────────────────────────────────┐
                       │                    Dashboard (React/TS)       │
                       │  issue · balances · rates · redeem · history │
                       └───────┬──────────────┬──────────────┬────────┘
                               │              │              │
              Soroban RPC (Testnet Horizon + RPC)
                               │              │              │
              ┌────────────────▼──┐   ┌───────▼───────┐   ┌──▼────────────────────┐
              │ Points-Issuance  │   │ Settlement     │   │ LoyaltyToken (x N)    │
              │ contract         │   │ contract       │   │ SEP-41 tokens,        │
              │                  │   │                │   │ one per merchant,     │
              │ · membership     │──▶│ · conversion    │   │ admin = Points-Issuance│
              │ · 24h cap        │   │   rates         │   │ contract              │
              │ · mint authority │   │ · cross-merchant│   └──────────────────────┘
              │ · totals         │   │   redemption    │
              └──────────────────┘   │ · settlement    │
                                     │   ledger        │
                                     └─────────────────┘
```

**Flow summary**

1. `register_merchant(merchant, token, cap, window)` — points-issuance contract stores
   the merchant's SEP-41 loyalty token address + anti-abuse policy.
2. `issue(merchant, customer, amount)` — merchant (or protocol admin) mints points to a
   customer; the rolling (bucketed) 24h cap is enforced **on-chain** before the token
   contract is called.3. `redeem(customer, from_merchant, to_merchant, amount)` — settlement contract pulls
   `amount` of `from` points from the customer (customer-signed), applies the stored
   conversion rate, then asks points-issuance to credit `to` points to the customer.
4. `settle(from, to, amount)` — a governance/admin call records net settlement of the
   inter-merchant obligation and emits a `Reconciled` event.

## Component responsibilities

### Points-Issuance contract (`contracts/points-issuance`)

Owner of merchant membership, issuance policy, and the **only** mint authority over the
merchant tokens (each `LoyaltyToken` is deployed with `admin = points-issuance`).

| Method | Auth (required signer) | Effect |
|---|---|---|
| `initialize(admin)` | – | bootstrap; sets protocol admin |
| `register_merchant(merchant, token, cap, cap_window_secs)` | protocol `admin` | registers/updates a coalition member + token + cap policy; `token` is immutable once the merchant has issuance activity |
| `set_cap(merchant, cap, cap_window_secs)` | protocol `admin` | adjusts anti-abuse policy |
| `issue(merchant, customer, amount)` | `merchant` address *or* protocol `admin` | mint customer points subject to the window cap |
| `credit(merchant, customer, amount)` | settlement contract address | used by settlement during cross-merchant redemption to mint the *receiving* merchant's points |
| `burn(merchant, holder, amount)` | settlement contract address, or protocol `admin` when no settlement is configured | burnout accounting during redemption; admin maintenance lever for retiring stale/erroneous balances (bootstrap/rotation) |
| `token_addr(merchant)` / `cap(merchant)` / `totals(merchant)` | any (view) | dashboards read balances here |
| `issued_this_window(merchant, customer)` | any (view) | remaining spendable under the cap |

### Settlement contract (`contracts/settlement`)

Owns conversion rules and the inter-merchant net-obligation ledger.

| Method | Auth | Effect |
|---|---|---|
| `initialize(issuance_addr, admin)` | – | bootstrap |
| `set_rate(from, to, num, den)` | `admin` | set/update the conversion rate (see conversion-rules.md); `num <= den` enforced so credit can never inflate supply |
| `disable_rate(from, to)` | `admin` | explicitly disable a conversion route; `rate` reports `Disabled` and `redeem` reverts with `NoRate` |
| `redeem(customer, from, to, amount)` | `customer` | cross-merchant redemption (pull→convert→credit); both merchants must be registered; the from-merchant token is pinned on first redemption |
| `burn_vault(merchant, amount)` | `admin` | destroy locked vault points backing redemptions against the merchant's pinned token |
| `settle(from, to, paid_amount)` | `admin` | mark a pair's obligation partially/fully settled |
| `rate(from, to)` | view | returns `RateView::{Unset, Disabled, Active(Rational)}` so callers can distinguish never-set from explicitly disabled |
| `net_obligation(from, to)` | view | running inter-merchant debt |

### LoyaltyToken (`contracts/token`) — SEP-41

Minimal, clean SEP-41 implementation: `name/symbol/decimals/balance/transfer/transfer_from/
approve/allowance/mint/burn/set_admin`. `admin` is the points-issuance contract, so minting
is *always* routed through issuance (where the cap lives) — never callable by merchants
directly.

**Decimals:** every loyalty token is deployed with `decimals = 2`
(`POINTS_DECIMALS`, see `scripts/deploy_testnet.sh` and `dashboard/src/config.ts`),
so "points" are integer units and on-chain balances are raw units × 10². The
dashboard scales inputs/display around this; the deploy script verifies the
on-chain `decimals()` after deploying.

## Data model (storage keys)

```text
// points-issuance
IssuanceAdmin            -> Address                      // protocol admin
Settlement               -> Address                      // trusted cross-caller
(Merchant, Address)      -> MerchantConfig { token, cap, cap_window_secs }
(Totals, Address)        -> Totals { total_issued, total_burned, customer_count }
(Window, Address merchant, Address customer, u64 window_id) -> i128   // issued so far in this bucket
```

`window_id = ledger_timestamp_secs / cap_window_secs` — a rolling-but-bucketed window
(document decisions in README "Design Decisions").

> **Cap semantic (issue #10).** The cap is deliberately **bucketed**, not a true
> rolling window: bucket boundaries are epoch-aligned, so a customer can collect
> up to `2×cap` across a boundary. This is a documented approximation. Bucket
> keys (`WindowIssued`) live in **temporary** storage and are given a TTL of
> roughly three window periods (~5s/ledger heuristic, floored at the
> temporary-entry minimum). Expired buckets are dropped by the ledger, so they
> stop counting toward the cap and stop accruing rent. See
> `expired_window_buckets_stop_counting`.

## Storage budgeting & TTL

Storage is bounded so abandoned keys stop accruing rent:

- **`WindowIssued` buckets are temporary.** Each `(merchant, customer, window)`
  bucket is written to temporary storage with a TTL of roughly three window
  periods (`window_secs / 5 * 3` ledgers at the ~5s cadence, floored at the
  temporary minimum and capped at the protocol maximum). A bucket therefore
  survives its own window and then expires — expired temporary entries are
  removed from the ledger, so stale buckets stop counting toward the cap and
  stop accruing rent. Additionally, when a new bucket opens, the *previous*
  bucket for the pair is swept opportunistically on the hot path, so a rolling
  window leaves at most the current bucket.
- **Persistent keys refresh their TTL on write.** `Totals`, `MerchantConfig`
  (points-issuance) and `History`, `Obligation`, `VaultToken` (settlement) are
  refreshed to a bounded 1M-ledger TTL after every write. Persistent entries are
  never deleted (expired ones are restored at the protocol minimum TTL), so
  without the refresh an in-use key would keep the default minimum forever and
  accrue rent at the maximum rate; with it, a key that is written regularly
  stays alive while an abandoned key stops accruing at that rate.

```text
// settlement
SettlementAdmin          -> Address
Issuance                 -> Address
(Rate, from, to)         -> Rational { num: u32, den: u32 }
(Ledger, from, to)       -> NetObligation { net_amount, settle_count }   // running tally
EventIndex               -> u64                                    // monotonic id for history
(History, customer)      -> Vec<SettlementEvent>                   // bounded ring buffer (25)
(VaultToken, merchant)   -> Address    // token pinned at first redemption; burn_vault uses it
```

## Event schema

Events are published via `env.events().publish` and are queryable from the dashboard
via RPC `getEvents`.

| Contract | Name | Topics |
|---|---|---|
| points-issuance | `Issued` | `(merchant, customer)` | amount |
| points-issuance | `Burned` | `(merchant, customer)` | amount |
| points-issuance | `MemberRegistered` | `(merchant)` | token, cap, window |
| points-issuance | `CapReject` | `(merchant, customer)` | amount (rejected) |
| settlement | `RateUpdated` | `(from, to)` | num, den |
| settlement | `Redeemed` | `(event_id, customer, from, to)` | amount_in, amount_out |
| settlement | `Reconciled` | `(from, to)` | paid_amount, new_net |

## Cross-contract authorization model

Soroban requires every `require_auth` call to be surfaced during simulation; the client
SDK collects the signatures (including **sub-invocation** auth entries) so a single
transaction can chain customer → settlement → issuance → token. Because `issue` is
restricted to the `merchant` key and `credit/burn` to the settlement address, no other
party can mint or destroy coalition points.

## Failure & edge handling

- Over-cap issuance → transaction fails with dedicated error codes, `CapReject` event.
- Unknown merchant / unregistered pair → errors (see per-contract `PanicError` enums). `redeem`
  validates **both** `from_merchant` and `to_merchant` up-front (`UnknownMerchant`).
- Insufficient balance → underlying SEP-41 `transfer` fails.
- Rounding: conversion truncates toward zero (`amount * num / den`), always favoring the
  redeeming merchant; converted = 0 is rejected to avoid no-op redemptions. A rejected
  `ZeroConversion` redemption performs **no state mutation** — customer/vault balances,
  history, and obligations are untouched. Because truncation is per-redemption, splitting
  a redemption loses more value than a single large one (see `conversion-rules.md` for the
  documented rounding policy and the recommended `amount >= den` minimum).
- Arithmetic overflow: all amount accumulation uses checked arithmetic and reverts with an
  `Overflow` error rather than silently wrapping — `convert()`'s `amount * num` product, the
  net-obligation ledger, per-merchant issuance totals, and the window cap projection.
  `convert()` therefore never reports `ZeroRate` for an overflow.
- Conversion routes can be explicitly disabled via `disable_rate`; a disabled or never-set
  route is indistinguishable at redemption time (both revert with `NoRate`) but the `rate`
  view distinguishes them via `RateView`.

### Error codes

| Contract | Code | Variant |
|---|---|---|
| points-issuance | 1 | `NotAuthorized` |
| points-issuance | 2 | `NotRegistered` |
| points-issuance | 3 | `ZeroAmount` |
| points-issuance | 4 | `NegativeAmount` |
| points-issuance | 5 | `CapExceeded` |
| points-issuance | 6 | `InvalidCap` |
| points-issuance | 7 | `InvalidWindow` |
| points-issuance | 8 | `InvalidRate` |
| points-issuance | 9 | `Overflow` |
| settlement | 1 | `NotAuthorized` |
| settlement | 2 | `NoRate` |
| settlement | 3 | `ZeroRate` |
| settlement | 4 | `NegativeAmount` |
| settlement | 5 | `ZeroAmount` |
| settlement | 6 | `ZeroConversion` |
| settlement | 7 | `UnknownMerchant` |
| settlement | 8 | `NotInitialized` |
| settlement | 9 | `Oversettlement` |
| settlement | 10 | `Overflow` |
