#!/usr/bin/env bash
#
# Requires:
#   - `stellar` CLI (v27+) on PATH or via STELLAR_BIN
#   - funded testnet keys via `stellar keys`: protocol_admin, cafe_a, cafe_b, customer
#   - artifacts/ built by scripts/build.sh
#
# Writes artifact contract IDs to artifacts/ids.env for the dashboard to use.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

STELLAR=${STELLAR_BIN:-stellar}
NETWORK=${STELLAR_NETWORK:-testnet}
ADMIN_KEY=${PROTOCOL_ADMIN_KEY:-protocol_admin}
CAFE_A_KEY=${CAFE_A_KEY:-cafe_a}
CAFE_B_KEY=${CAFE_B_KEY:-cafe_b}
CUSTOMER_KEY=${CUSTOMER_KEY:-customer}
# Canonical number of decimals for loyalty-point tokens. Must stay in sync with
# POINTS_DECIMALS in dashboard/src/config.ts and with the contract unit tests.
DECIMALS=${POINTS_DECIMALS:-2}

echo "==> Deploying Tapestry to Stellar $NETWORK (points decimals: $DECIMALS)"

ADMIN="$($STELLAR keys address "$ADMIN_KEY")"
echo "==> Protocol admin (issuance): $ADMIN"

# Fail fast if a referenced contract ID in artifacts/ids.env is unset.
require_ids() {
  source artifacts/ids.env
  for v in POINTS_ISSUANCE SETTLEMENT TOKEN_A TOKEN_B; do
    if [[ -z "${!v:-}" ]]; then
      echo "error: artifacts/ids.env is missing $v=" >&2
      exit 1
    fi
  done
}

# Verify an on-chain read-only view answers on the target network.
contract_responds() {
  local id="$1" method="$2"
  if ! "$STELLAR" contract invoke \
      --network "$NETWORK" --source-account "$ADMIN_KEY" \
      --id "$id" -- "$method" >/dev/null 2>&1; then
    echo "error: contract $id does not answer '$method' on network '$NETWORK'" >&2
    exit 1
  fi
}

# Verify a token's on-chain decimals() matches the intended value.
verify_decimals() {
  local id="$1" expected="$2"
  local got
  got="$("$STELLAR" contract invoke \
    --network "$NETWORK" --source-account "$ADMIN_KEY" \
    --id "$id" -- decimals 2>/dev/null | tr -d '\r')"
  if [[ "$got" != "$expected" ]]; then
    echo "error: $id decimals()=$got but expected $expected — redeploy with --decimals $expected" >&2
    exit 1
  fi
  echo "==> verified decimals()=$got for $id"
}

# 1. points-issuance
if [[ -f artifacts/ids.env ]] && grep -q POINTS_ISSUANCE= artifacts/ids.env; then
  source artifacts/ids.env
  echo "==> Reusing points-issuance: $POINTS_ISSUANCE"
else
  POINTS_ISSUANCE=$($STELLAR contract deploy \
    --network "$NETWORK" \
    --source-account "$ADMIN_KEY" \
    --wasm artifacts/points_issuance.wasm \
    --alias points_issuance \
    -- --admin "$ADMIN")
  echo "==> points-issuance: $POINTS_ISSUANCE"
fi

# 2. Loyalty tokens (admin = points-issuance so the coalition controls supply)
if [[ -f artifacts/ids.env ]] && grep -q TOKEN_A= artifacts/ids.env; then
  source artifacts/ids.env
else
  TOKEN_A=$($STELLAR contract deploy \
    --network "$NETWORK" \
    --source-account "$ADMIN_KEY" \
    --wasm artifacts/token.wasm \
    --alias token_a \
    -- --admin "$POINTS_ISSUANCE" --name "Cafe A Points" --symbol "CAFEA" --decimals "$DECIMALS")
  echo "==> token (Cafe A): $TOKEN_A"
fi

if [[ -f artifacts/ids.env ]] && grep -q TOKEN_B= artifacts/ids.env; then
  source artifacts/ids.env
else
  TOKEN_B=$($STELLAR contract deploy \
    --network "$NETWORK" \
    --source-account "$ADMIN_KEY" \
    --wasm artifacts/token.wasm \
    --alias token_b \
    -- --admin "$POINTS_ISSUANCE" --name "Bookshop B Points" --symbol "BOOKB" --decimals "$DECIMALS")
  echo "==> token (Bookshop B): $TOKEN_B"
fi

# 3. settlement
if [[ -f artifacts/ids.env ]] && grep -q SETTLEMENT= artifacts/ids.env; then
  source artifacts/ids.env
else
  SETTLEMENT=$($STELLAR contract deploy \
    --network "$NETWORK" \
    --source-account "$ADMIN_KEY" \
    --wasm artifacts/settlement.wasm \
    --alias settlement \
    -- --issuance "$POINTS_ISSUANCE" --admin "$ADMIN")
  echo "==> settlement: $SETTLEMENT"
fi

# 4. Wire issuance -> settlement (mint authority for redemption credits)
echo "==> Wiring issuance -> settlement"
$STELLAR contract invoke \
  --network "$NETWORK" \
  --source-account "$ADMIN_KEY" \
  --id "$POINTS_ISSUANCE" \
  -- set_settlement --settlement "$SETTLEMENT" >/dev/null

echo "==> Verifying deployed contracts on network '$NETWORK'"
require_ids
contract_responds "$POINTS_ISSUANCE" admin
contract_responds "$SETTLEMENT" admin
verify_decimals "$TOKEN_A" "$DECIMALS"
verify_decimals "$TOKEN_B" "$DECIMALS"

echo "==> Saving contract IDs to artifacts/ids.env"
cat > artifacts/ids.env <<EOF
POINTS_ISSUANCE=$POINTS_ISSUANCE
SETTLEMENT=$SETTLEMENT
TOKEN_A=$TOKEN_A
TOKEN_B=$TOKEN_B
EOF

echo ""
echo "Deployed contract IDs:"
grep -E "=" artifacts/ids.env