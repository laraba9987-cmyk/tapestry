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
```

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

The SDK integration (simulate → prepareTransaction → sign → send → poll) was
validated end-to-end against testnet: issue 100 → approve → redeem 100
produces exactly the expected balances, net obligation, and history.