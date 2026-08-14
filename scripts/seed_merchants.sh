#!/usr/bin/env bash
# Registers the coalition merchants and seeds conversion rates. Idempotent and
# additive: re-running is a no-op (register/cap/rate are only written when they
# differ), so stale or wrong artifacts/ids.env cannot silently overwrite config.
#
# Requires: scripts/deploy_testnet.sh to have been run (artifacts/ids.env).
#
# Usage: seed_merchants.sh [--network NAME] [--dry-run]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

STELLAR=${STELLAR_BIN:-stellar}
ADMIN_KEY=${PROTOCOL_ADMIN_KEY:-protocol_admin}
CAFE_A_KEY=${CAFE_A_KEY:-cafe_a}
CAFE_B_KEY=${CAFE_B_KEY:-cafe_b}
CAP=${CAP:-1000}
WINDOW=${WINDOW:-86400}
RATE_NUM=${RATE_NUM:-4}
RATE_DEN=${RATE_DEN:-5}

NETWORK=${STELLAR_NETWORK:-testnet}
DRY_RUN=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --network)
      NETWORK="$2"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    *)
      echo "usage: $0 [--network NAME] [--dry-run]" >&2
      exit 2
      ;;
  esac
done

if [[ ! -f artifacts/ids.env ]]; then
  echo "error: artifacts/ids.env not found — run scripts/deploy_testnet.sh first"
  exit 1
fi
source artifacts/ids.env
for v in POINTS_ISSUANCE SETTLEMENT TOKEN_A TOKEN_B; do
  if [[ -z "${!v:-}" ]]; then
    echo "error: artifacts/ids.env is missing $v= — re-run scripts/deploy_testnet.sh" >&2
    exit 1
  fi
done

# State-changing invocation, gated by --dry-run.
invoke() {
  if ((DRY_RUN)); then
    echo "[dry-run] stellar contract invoke $*"
    return 0
  fi
  "$STELLAR" contract invoke "$@"
}

# Read-only view (errors swallowed; callers decide how to interpret the output).
view() {
  local id="$1"
  shift
  "$STELLAR" contract invoke \
    --network "$NETWORK" --source-account "$ADMIN_KEY" --id "$id" -- "$@" 2>/dev/null || true
}

# Network guard: every contract ID must answer a read-only view on the target
# network before anything is seeded, so a testnet IDs file pointed at mainnet
# (or vice versa) fails fast instead of producing cryptic RPC errors.
for id in "$POINTS_ISSUANCE" "$SETTLEMENT"; do
  if ! "$STELLAR" contract invoke \
      --network "$NETWORK" --source-account "$ADMIN_KEY" \
      --id "$id" -- admin >/dev/null 2>&1; then
    echo "error: contract $id does not answer on network '$NETWORK' — are you seeding the right network?" >&2
    exit 1
  fi
done
echo "==> Verified contracts respond on network '$NETWORK'"

CAFE_A="$($STELLAR keys address "$CAFE_A_KEY")"
CAFE_B="$($STELLAR keys address "$CAFE_B_KEY")"

# Extract the first stellar address (G…/C…) from an invocation result.
first_addr() {
  grep -oE '[GAC][A-Z2-7]{55}' <<<"$1" | head -1 || true
}

# Idempotently register a merchant: skip when already registered with the same
# token; refuse (and warn) when registered with a *different* token, since a
# merchant's token is immutable once it has activity.
seed_merchant() {
  local merchant="$1" token="$2" cap="$3" window="$4" out existing
  out="$(view "$POINTS_ISSUANCE" merchant_config --merchant "$merchant")"
  existing="$(first_addr "$out")"
  if [[ -n "$existing" && "$existing" == "$token" ]]; then
    echo "==> $merchant already registered with token $token — no change"
  elif [[ -n "$existing" && "$existing" != "$token" ]]; then
    echo "warning: $merchant registered with token $existing (wanted $token) — skipping (token is immutable)" >&2
  else
    echo "==> Registering $merchant (token=$token, cap=$cap, window=${window}s) [was: not registered]"
    invoke --network "$NETWORK" --source-account "$ADMIN_KEY" --id "$POINTS_ISSUANCE" \
      -- register_merchant --merchant "$merchant" --token "$token" --cap "$cap" --cap_window_secs "$window"
  fi
}

# Idempotently set a conversion rate: only write when num/den differ.
seed_rate() {
  local from="$1" to="$2" num="$3" den="$4" out cur_num cur_den
  out="$(view "$SETTLEMENT" rate --from "$from" --to "$to")"
  cur_num="$(grep -oE '"num": ?[0-9]+' <<<"$out" | grep -oE '[0-9]+' | head -1 || true)"
  cur_den="$(grep -oE '"den": ?[0-9]+' <<<"$out" | grep -oE '[0-9]+' | head -1 || true)"
  if [[ "$cur_num" == "$num" && "$cur_den" == "$den" ]]; then
    echo "==> Rate $from -> $to already $num/$den — no change"
  else
    echo "==> Setting rate $from -> $to: ${cur_num:-unset}/${cur_den:-unset} -> $num/$den"
    invoke --network "$NETWORK" --source-account "$ADMIN_KEY" --id "$SETTLEMENT" \
      -- set_rate --from "$from" --to "$to" --num "$num" --den "$den"
  fi
}

# Parameterized: adding another merchant only requires another seed_merchant
# (+ seed_rate) call here — no other script changes.
seed_merchant "$CAFE_A" "$TOKEN_A" "$CAP" "$WINDOW"
seed_merchant "$CAFE_B" "$TOKEN_B" "$CAP" "$WINDOW"

# Conversion: 1 Cafe-A point = 0.8 Bookshop-B point (num=4, den=5).
seed_rate "$CAFE_A" "$CAFE_B" "$RATE_NUM" "$RATE_DEN"

echo "==> Seeding done${DRY_RUN:+" (dry run — nothing was submitted)"}."
echo "   Cafe A points token : $TOKEN_A"
echo "   Bookshop B points token: $TOKEN_B"
echo "   rate A->B: $RATE_NUM/$RATE_DEN"
