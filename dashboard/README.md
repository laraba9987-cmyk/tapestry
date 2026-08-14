# Tapestry Dashboard

Browser UI for the Tapestry coalition-loyalty protocol on Stellar Testnet.

## Setup

Install dependencies and copy the local secrets file:

```sh
npm install
cp ../artifacts/ids.env.example .env.local   # or have the deploy script generate .env.local
```

The dashboard reads VITE-prefixed secrets from `.env.local`:

```
VITE_PROTOCOL_ADMIN_SECRET=
VITE_CAFE_A_SECRET=
VITE_CAFE_B_SECRET=
VITE_CUSTOMER_SECRET=
```

These are the testnet signing keys used to invoke contracts from the browser.

## Run

```sh
npm run dev      # dev server on http://localhost:5173
npm run build    # type-check + production build → dist/
npm test         # unit tests (vitest) for the RPC/auth layer
```

## Decimals

Loyalty-point tokens are deployed with 2 decimal places (`POINTS_DECIMALS` in
`src/config.ts`, matched by `scripts/deploy_testnet.sh`). All dashboard inputs
are integer "points" (1 point = 100 raw units); raw on-chain balances are
scaled down by `10^POINTS_DECIMALS` for display and amounts are scaled up
before invoking a contract.

## What it does

- **Redeem** tab: pick a source/target merchant pair, enter an amount, and the
  customer flow runs `approve → settlement.redeem` **atomically in a single
  transaction** against the deployed testnet contracts. If the redeem leg
  reverts, the whole transaction reverts — no dangling allowance is left behind
  (on success the allowance is consumed to 0 naturally). Shows live balances and
  the customer's redemption history.
- **Issue** tab: a merchant mints loyalty points to a customer (subject to the
  per-window issuance cap).
- **Admin** tab: set the conversion rate between two merchants (only the
  protocol admin can do this).

Contract addresses, merchant addresses, and the customer address are in
`src/config.ts`; deployed contract IDs come from `artifacts/ids.env`.

## Testing

The SDK integration (simulate → assemble/prepareTransaction → sign → send →
poll) is covered by `src/lib/contract.test.ts`, which fakes the RPC server and
asserts that simulated auth entries are merged into the transaction before
signing, restore preambles are surfaced, and `authMode` is honored. The flow
was additionally validated end-to-end against testnet: issue 100 → approve →
redeem 100 produces exactly the expected balances, net obligation, and history.