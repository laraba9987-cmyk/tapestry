# Conversion Rules & Obligation Math

This document explains the exact arithmetic and accounting invariants enforced
by the `settlement` contract for cross-merchant redemption.

## Rate model

Each directed pair `(from → to)` has an optional `Rational { num, den }`
stored on-chain. A redemption:

```
amount_out = floor(amount_in * num / den)
```

- Both `num` and `den` are `u32`; `den` must be non-zero.
- **Supply-inflation bound:** `num <= den` (rate at most 1:1). A rate above 1:1
  is rejected with `InvalidRate`, because it would let `credit` mint more
  receiving-merchant points than were locked at redemption time — settlement
  stays value-conserving.
- Truncation toward zero (floor for positive amounts) — no rounding up.
- If `amount_out == 0`, the redemption is rejected with
  `ZeroConversion` to avoid no-op / dust transactions.
- A rate is directional: `A → B` and `B → A` are stored independently, so a
  merchant pair can express an asymmetric exchange rate.
- Only the contract admin (governance key, not any merchant) can call
  `set_rate`.

## Dust, rounding, and minimum redemption amounts

`amount_out` is **floor-truncated toward zero**, so every redemption that is
not an exact multiple of `den` loses the fractional remainder — always in the
redeeming merchant's favor (the customer receives slightly less than the exact
fractional value).

Because truncation applies per-redemption, splitting a redemption into smaller
transactions loses more value than a single large one. Example at rate `4:5`:

```
redeem(2) + redeem(2) -> 1 + 1 = 2
redeem(4)             -> 3        (one truncation instead of two)
```

This is accepted and documented behavior: the contract does **not** batch or
round up. To bound the relative loss for customers, the protocol recommends a
**minimum redemption amount of `amount >= den`** so that the truncated fraction
is at most a small share of the converted value. Implementers may enforce such
a floor at the dashboard level without changing on-chain semantics.

`converted == 0` redemptions (e.g. `amount < den` at an asymmetric rate) are
rejected with `ZeroConversion` **before any state change**: the customer's and
vault's balances, the history ring, and the obligation ledger are all left
untouched (see `redeem_zero_conversion_reverts_without_state_mutation`).

## Vault accounting

On `redeem(customer, from, to, amount)` the contract:

1. Requires the customer's prior `approve` of the settlement vault as a
   spender on the `from` token (SEP-41 `allowance`).
2. Calls `from_token.transfer_from(spender=vault, from=customer, to=vault,
   amount)` — the `from` points are locked into the vault, **not burned yet**.
3. Calls `issuance.credit(merchant=to, customer, amount_out)` — the to-merchant
   token mints `amount_out` to the customer.
4. Records `SettlementEvent` in the customer's bounded history (latest 25).
5. Accumulates the obligation:
   `net_obligation(from, to) += amount_out`.

## Obligation ledger

`net_obligation(from, to)` is the net amount (in `to` tokens) that merchant
`from` owes merchant `to`:

```rust
net_obligation(from, to) += floor(amount_in * rate(from,to).num / rate(from,to).den)
```

Because redeeming `A → B` mints B-points while locking A-points, an obligation
stored as `NetObligation(from, to)` answers *"how many `to` tokens does `from`
need to deliver to settle?"*.

### Reconciliation (`settle`)

`settle(from, to, paid_amount)` by the admin decreases the obligation:

```rust
recorded = net_obligation(from, to)
if paid_amount > recorded { panic Oversettlement }
net_obligation(from, to) = recorded - paid_amount
```

The `Reconciled` event carries `(from, to) = (paid_amount, remaining)`.

### Merkle of who owes whom

Note the directionality again:
- Redeeming `A → B` creates an obligation recorded under `(A, B)`.
- Redeeming `B → A` is tracked under `(B, A)` (a different key, and
  potentially a different rate), so opposite flows can coexist and net
  naturally only within the same key.

## Burning

Points locked in the vault are burned only by explicit `burn_vault(merchant,
amount)`, called by the admin. This:

1. `from_token.burn(vault, amount)` on the token itself (real supply decrease),
2. `issuance.burn(merchant, vault, amount)` for accounting + events.

The token burned is the one **pinned when the merchant's points were first
locked into the vault** (`VaultToken(merchant)`), never a token re-resolved at
burn time. Combined with the points-issuance guard that a merchant's token
becomes immutable once it has issuance activity, an admin reassigning a
merchant's token can never make `burn_vault` target a token the vault does not
hold.

Burning settles the "future obligation" the issuing merchant implicitly holds
by having its spent points parked in the vault — the points are retired rather
than re-redeemable.

## Worked example

Rate `Cafe A → Bookshop B = 4:5`, customer redeems `500` Cafe-A points:

```
amount_out = floor(500 * 4 / 5) = 400
balances:
  customer Cafe-A  : 500 → 0
  vault     Cafe-A :  0 → 500      (locked)
  customer Bookshop-B :  0 → 400   (minted)
obligation A→B : 400
history: { in:500, out:400, seq:… }
```

A later `settle(A, B, 150)` sets `net_obligation(A,B)` to `250`; `burn_vault(A,
100)` retires 100 of the locked points.