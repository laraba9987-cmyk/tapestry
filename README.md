# Tapestry — Coalition Loyalty on Stellar Soroban

Composable loyalty points protocol: independent merchants issue SEP-41 loyalty
tokens, customers collect points, and redeem them **cross-merchant** at
on-chain conversion rates with anti-abuse issuance caps.

Live on **Stellar Testnet**. Contracts, SDK integration, and a dashboard.

## Architecture

Three Soroban contracts work together:

```
                    ┌────────────────────────────┐
                    │  points-issuance           │  admin of every token;
                    │  - register_merchant       │  caps abuse via per-window cap
                    │  - issue/credit/burn       │
                    └────────────────────────────┘
                        │ mints                    │ grant(tok, spender)=settlement
                        ▼                          ▼
   ┌──────────────┐   ┌────────────────────────────┐
   │ LoyaltyToken │   │  settlement                │  conversion rules + obligations
   │ (SEP-41,     │   │  - set_rate / redeem       │
   │  per-merchant)│  │  - net_obligation / history│
   └──────────────┘   └────────────────────────────┘
```

- **points-issuance**: the only mint authority. Registers merchants, sets a
  rolling per-window issuance cap per merchant/customer. The `credit`/`burn`
  entry points (mint/burn on behalf of a merchant's token) are restricted to
  the settlement contract.
- **settlement**: owns conversion rules (`num/den` rationals) and the net
  obligation ledger. `redeem(customer, from, to, amount)`:
  1. locks `amount` of the *from* token into the settlement vault via
     `transfer_from` (customer pre-approves the vault as spender),
  2. mints `floor(amount * num / den)` of the *to* token to the customer,
  3. records the redemption and bumps the net obligation `from → to`.
- **LoyaltyToken**: minimal SEP-41 (transfer, approve, transfer_from,
  mint/burn/burn_from), admin owns mint/burn. Deployed per merchant with the
  issuance contract as admin so no key can mint outside the protocol.

## Docs

- `docs/architecture.md` — data model, storage keys, auth model, event schema.
- `docs/conversion-rules.md` — rate semantics, rounding, obligation math.

## Repository layout

```
contracts/token           SEP-41 LoyaltyToken (admin = issuance)
contracts/points-issuance issuance caps + mint authority
contracts/settlement      rates, redemption, obligation + history
scripts/                  build, deploy, seed (testnet)
artifacts/                built wasm + deployed contract IDs
dashboard/                React dashboard (testnet)
.github/workflows/ci.yml  cargo fmt/clippy/test/wasm + dashboard build
```

## Deployed on Testnet

Contract IDs and addresses live in `artifacts/ids.env`. Current deployment:

| Contract | ID |
|---|---|
| points-issuance | `CBCHQ2IJSKEGOJ4AADKN2RRAX77TR7S47D4HCGWOLVRSBO4UOJWJMOFT` |
| settlement | `CAWR4X2KRP43MF54P44YRYGV4PY5SVWGKHLOYDSSBYJUNC3DUGHSL2HU` |
| token (Cafe A) | `CBTZJYUM4BFAOI2O7HY7J6RBU4J2UT7NJRDE3T5VTFLLZKLV6QRLQ2SD` |
| token (Bookshop B) | `CBPUIQ2GHJBXRWQY6IIUKUPJSCDSDPYETQAFFK5NRQCW52T2AVI7OZUB` |

Rate set: **Cafe A → Bookshop B = 4:5** (redeeming 500 Cafe-A points converts
to 400 Bookshop-B points). Cap: 1000 points / 24h rolling window per
merchant/customer pair.

Verified end-to-end on testnet: issue → approve → redeem → balances, vault
lock-in, net obligation, reconciliation, capping, and history queries.

## Running

```sh
# contracts
cargo build --release --target wasm32v1-none   # needs Rust with wasm32v1-none
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check

# deploy (testnet) — see scripts/deploy_testnet.sh
./scripts/deploy_testnet.sh

# dashboard
cd dashboard && npm install && npm run dev
```

The dashboard needs the testnet signing keys in `dashboard/.env.local`
(copy `dashboard/.env.local.example`, gitignored).

## WASM artifacts and reproducibility

`artifacts/*.wasm` are the canonical release binaries used by the deploy
scripts and by `contracts/integration-tests`. **They must always be kept in
sync with the contract source**:

- Rebuild with `scripts/build.sh` (uses the toolchain pinned in
  `rust-toolchain.toml`) and commit the refreshed artifacts whenever contract
  code changes.
- CI enforces this: it rebuilds the WASM, compares the `sha256` of each rebuilt
  binary against the committed artifact, and fails the build on mismatch. A
  rebuilt binary over 64 KiB also fails the build.
- `rust-toolchain.toml` pins the exact stable release the committed artifacts
  were built with, so CI output is byte-identical to `scripts/build.sh`.

## Status / Roadmap

- [x] Contracts + 62 unit tests (caps, rounding, over-cap, allowance &
      allowance-expiry, multi-merchant isolation, rate directionality,
      oversettlement, rate bound, TTL/storage budgeting, error codes)
- [x] Integration harness (`contracts/integration-tests`) deploying the real
      WASM with explicit auth entries (issue → approve → redeem → obligation)
- [x] Deployed + seeded on testnet, verified live redemption flow
- [x] Dashboard (Redeem / Issue / Admin tabs) wired to testnet; approve + redeem
      submitted atomically in a single transaction; RPC auth/restore handled
      with unit tests
- [x] CI (fmt, clippy, tests, wasm build + reproducibility/size gate, dashboard
      build + tests)
- [ ] gas-gated revocation of stale allowances
- [ ] batch reconciliation triggers, cross-platform settlement (USDC)
- [ ] permissionless merchant onboarding via governance vote
- [ ] SDK package + tests for the settle/burn_vault flows