import { invokeContract, invokeMulti, readContract } from './contract';
import {
  POINTS_ISSUANCE,
  SETTLEMENT,
  TOKEN_A,
  TOKEN_B,
  SECRETS,
} from '../config';

export interface BalanceInfo {
  tokenA: string;
  tokenB: string;
}

export async function getBalances(address: string): Promise<BalanceInfo> {
  const [a, b] = await Promise.all([
    readContract<string>(TOKEN_A, 'balance', [{ type: 'address', value: address }], SECRETS.customer),
    readContract<string>(TOKEN_B, 'balance', [{ type: 'address', value: address }], SECRETS.customer),
  ]);
  return { tokenA: a, tokenB: b };
}

export async function getDecimals(tokenId: string): Promise<number> {
  return Number(await readContract<number>(tokenId, 'decimals', [], SECRETS.customer));
}

export async function issuePoints(merchant: string, customer: string, amount: number) {
  return invokeContract({
    contractId: POINTS_ISSUANCE,
    method: 'issue',
    args: [
      { type: 'address', value: merchant },
      { type: 'address', value: customer },
      { type: 'i128', value: amount },
    ],
    signerSecret: SECRETS.cafeA,
  });
}

export async function redeem(
  customer: string,
  fromMerchant: string,
  toMerchant: string,
  amount: number
) {
  return invokeContract({
    contractId: SETTLEMENT,
    method: 'redeem',
    args: [
      { type: 'address', value: customer },
      { type: 'address', value: fromMerchant },
      { type: 'address', value: toMerchant },
      { type: 'i128', value: amount },
    ],
    signerSecret: SECRETS.customer,
  });
}

export async function approve(
  from: string,
  spender: string,
  amount: number,
  liveUntilLedger = 0
) {
  return invokeContract({
    contractId: TOKEN_A,
    method: 'approve',
    args: [
      { type: 'address', value: from },
      { type: 'address', value: spender },
      { type: 'i128', value: amount },
      { type: 'u32', value: liveUntilLedger },
    ],
    signerSecret: SECRETS.customer,
  });
}

export async function setRate(from: string, to: string, num: number, den: number) {
  return invokeContract({
    contractId: SETTLEMENT,
    method: 'set_rate',
    args: [
      { type: 'address', value: from },
      { type: 'address', value: to },
      { type: 'u32', value: num },
      { type: 'u32', value: den },
    ],
    signerSecret: SECRETS.protocolAdmin,
  });
}

export type RateView =
  | { kind: 'unset' }
  | { kind: 'disabled' }
  | { kind: 'active'; num: number; den: number };

export async function tokenAddrFor(merchant: string): Promise<string> {
  const addr = await readContract<string>(
    POINTS_ISSUANCE,
    'token_addr',
    [{ type: 'address', value: merchant }],
    SECRETS.customer
  );
  if (!addr) {
    throw new Error(`No token registered for merchant ${merchant}`);
  }
  return addr;
}

// Approve + redeem in a single transaction. If the redeem leg fails, the whole
// transaction reverts and the allowance is never left dangling (no stray
// allowance with `amount > 0`). On success the allowance is consumed to 0
// naturally, so no post-revoke is required.
export async function approveAndRedeem(
  customer: string,
  fromMerchant: string,
  toMerchant: string,
  amount: number
) {
  const token = await tokenAddrFor(fromMerchant);
  return invokeMulti(
    [
      {
        contractId: token,
        method: 'approve',
        args: [
          { type: 'address', value: customer },
          { type: 'address', value: SETTLEMENT },
          { type: 'i128', value: amount },
          { type: 'u32', value: 0 },
        ],
      },
      {
        contractId: SETTLEMENT,
        method: 'redeem',
        args: [
          { type: 'address', value: customer },
          { type: 'address', value: fromMerchant },
          { type: 'address', value: toMerchant },
          { type: 'i128', value: amount },
        ],
      },
    ],
    SECRETS.customer
  );
}

export async function getRate(from: string, to: string): Promise<RateView> {
  const rate = await readContract<any>(
    SETTLEMENT,
    'get_rate',
    [
      { type: 'address', value: from },
      { type: 'address', value: to },
    ],
    SECRETS.customer
  );
  if (!rate) return { kind: 'unset' };
  if (typeof rate.num === 'number' && typeof rate.den === 'number') {
    return { kind: 'active', num: Number(rate.num), den: Number(rate.den) };
  }
  // RateView union serialized by scValToNative as { Unset | Disabled | Active: {...} }.
  const key = Object.keys(rate)[0];
  if (key === 'Active') {
    return { kind: 'active', num: Number(rate.Active.num), den: Number(rate.Active.den) };
  }
  if (key === 'Disabled') return { kind: 'disabled' };
  return { kind: 'unset' };
}

export async function getHistory(customer: string): Promise<any[]> {
  const hist = await readContract<any[]>(
    SETTLEMENT,
    'history',
    [{ type: 'address', value: customer }],
    SECRETS.customer
  );
  return Array.isArray(hist) ? hist : [];
}

export async function getNetObligation(from: string, to: string): Promise<string> {
  const val = await readContract<string>(
    SETTLEMENT,
    'net_obligation',
    [
      { type: 'address', value: from },
      { type: 'address', value: to },
    ],
    SECRETS.customer
  );
  return val;
}

export async function getCap(merchant: string): Promise<string> {
  const val = await readContract<string>(
    POINTS_ISSUANCE,
    'get_cap',
    [{ type: 'address', value: merchant }],
    SECRETS.customer
  );
  return val;
}
