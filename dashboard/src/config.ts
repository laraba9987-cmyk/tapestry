export const RPC_URL = 'https://soroban-testnet.stellar.org';
export const NETWORK_PASSPHRASE = 'Test SDF Network ; September 2015';

// Canonical number of decimal places for loyalty-point tokens. Must match the
// `--decimals` value used by scripts/deploy_testnet.sh (verified on-chain by
// that script). The dashboard treats all point amounts as integer "points":
// raw on-chain units are scaled by 10^POINTS_DECIMALS on display and when
// invoking contracts.
export const POINTS_DECIMALS = 2;

export interface Merchant {
  name: string;
  address: string;
}

// Deployed contract IDs (see artifacts/ids.env)
export const TOKEN_A = 'CBTZJYUM4BFAOI2O7HY7J6RBU4J2UT7NJRDE3T5VTFLLZKLV6QRLQ2SD';
export const TOKEN_B = 'CBPUIQ2GHJBXRWQY6IIUKUPJSCDSDPYETQAFFK5NRQCW52T2AVI7OZUB';
export const POINTS_ISSUANCE = 'CBCHQ2IJSKEGOJ4AADKN2RRAX77TR7S47D4HCGWOLVRSBO4UOJWJMOFT';
export const SETTLEMENT = 'CAWR4X2KRP43MF54P44YRYGV4PY5SVWGKHLOYDSSBYJUNC3DUGHSL2HU';

// Testnet accounts used by the dashboard (secrets loaded from VITE_* env,
// see .env.dashboard which is gitignored).
export interface Signer {
  name: string;
  secret: () => string;
  address: string;
}

export const SECRETS = {
  protocolAdmin: import.meta.env.VITE_PROTOCOL_ADMIN_SECRET ?? '',
  cafeA: import.meta.env.VITE_CAFE_A_SECRET ?? '',
  cafeB: import.meta.env.VITE_CAFE_B_SECRET ?? '',
  customer: import.meta.env.VITE_CUSTOMER_SECRET ?? '',
};

export const MERCHANTS: Merchant[] = [
  {
    name: 'Cafe A',
    address: 'GCA3G4Y7UCK5KJHDG3HEX7BD7UBCEWYIMTJRJKJW4IRRB3LL4ZBYE7EA',
  },
  {
    name: 'Bookshop B',
    address: 'GCHGCHIEBJG7K5KQNJBRQAH4PP2BVXPBA5PYZNUHZ5HER26AKWR2AKBM',
  },
];

export const CUSTOMER_ADDRESS = 'GBRLCQ63GXP4A4H6Q2VCVY4B3I5CKTEQAYWF2SXJUUPN6PUPBH3EL63R';
