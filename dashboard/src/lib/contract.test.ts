import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import type { rpc as RpcNs } from '@stellar/stellar-sdk';
import { Account, Keypair, nativeToScVal } from '@stellar/stellar-sdk';
import { _setServerForTests, invokeContract, readContract } from './contract';

// Replace only rpc.assembleTransaction with a spy-able stand-in (the real one
// requires raw RPC XDR shapes we don't want to synthesize in a unit test). The
// stub returns the input transaction, so signing/submission still run for real.
vi.mock('@stellar/stellar-sdk', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@stellar/stellar-sdk')>();
  return {
    ...actual,
    rpc: {
      ...actual.rpc,
      assembleTransaction: vi.fn((raw: unknown) => ({ build: () => raw })),
    },
  };
});

import { rpc } from '@stellar/stellar-sdk';

// Random testnet keypair (only used to build a valid transaction; every RPC
// call is faked).
const TEST_SECRET = 'SCRIST2UZ5VOUZAVIIATWNGXREHO4QBAOAISVI4V6QTVFRESVJCVSPFV';

const AUTH_ENTRY = { address: 'GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF', nonce: 1 };

class FakeServer {
  sent: unknown[] = [];
  sim: unknown;
  constructor(sim: unknown) {
    this.sim = sim;
  }
  async getAccount(_pk: string) {
    return new Account(Keypair.fromSecret(TEST_SECRET).publicKey(), '100') as any;
  }
  async simulateTransaction(_tx: unknown) {
    return this.sim;
  }
  async sendTransaction(tx: unknown) {
    this.sent.push(tx);
    return { status: 'PENDING', hash: '0xdeadbeef' };
  }
  async getTransaction(_hash: string) {
    return { status: 'SUCCESS', txHash: '0xdeadbeef', events: [] };
  }
  async prepareTransaction(tx: unknown) {
    return tx;
  }
}

function makeSim(overrides: Record<string, unknown> = {}) {
  return {
    result: { auth: [] as unknown[], retval: undefined },
    ...overrides,
  };
}

const ops = {
  contractId: 'CAWR4X2KRP43MF54P44YRYGV4PY5SVWGKHLOYDSSBYJUNC3DUGHSL2HU',
  method: 'redeem',
  args: [{ type: 'address', value: 'GBRLCQ63GXP4A4H6Q2VCVY4B3I5CKTEQAYWF2SXJUUPN6PUPBH3EL63R' }],
  signerSecret: TEST_SECRET,
};

beforeEach(() => {
  vi.restoreAllMocks();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('invokeContract', () => {
  it('merges simulated auth entries via rpc.assembleTransaction when present', async () => {
    const fake = new FakeServer(makeSim({ result: { auth: [AUTH_ENTRY], retval: undefined } }));
    _setServerForTests(fake as unknown as RpcNs.Server);

    const assemble = rpc.assembleTransaction as unknown as ReturnType<typeof vi.fn>;
    const prepare = vi.spyOn(fake as any, 'prepareTransaction');
    const res = await invokeContract(ops);

    expect(res.hash).toBe('0xdeadbeef');
    expect(assemble).toHaveBeenCalledTimes(1);
    expect(prepare).not.toHaveBeenCalled();
    expect(fake.sent).toHaveLength(1);
  });

  it('signs the transaction as-is when the simulation returns no auth entries', async () => {
    const fake = new FakeServer(makeSim({ result: { auth: [], retval: undefined } }));
    _setServerForTests(fake as unknown as RpcNs.Server);

    const assemble = rpc.assembleTransaction as unknown as ReturnType<typeof vi.fn>;
    const res = await invokeContract(ops);

    expect(res.hash).toBe('0xdeadbeef');
    expect(assemble).not.toHaveBeenCalled();
    expect(fake.sent).toHaveLength(1);
  });

  it('skips auth merging when authMode is "none"', async () => {
    const fake = new FakeServer(makeSim({ result: { auth: [AUTH_ENTRY], retval: undefined } }));
    _setServerForTests(fake as unknown as RpcNs.Server);

    const assemble = rpc.assembleTransaction as unknown as ReturnType<typeof vi.fn>;
    await invokeContract({ ...ops, authMode: 'none' });

    expect(assemble).not.toHaveBeenCalled();
    expect(fake.sent).toHaveLength(1);
  });

  it('fails fast with a clear message when the simulation needs a restore', async () => {
    const fake = new FakeServer(
      makeSim({
        transactionData: {},
        result: { auth: [], retval: undefined },
        restorePreamble: { transactionData: {} },
      })
    );
    _setServerForTests(fake as unknown as RpcNs.Server);

    await expect(invokeContract(ops)).rejects.toThrow(/restore/i);
    expect(fake.sent).toHaveLength(0);
  });

  it('surfaces simulation errors', async () => {
    const fake = new FakeServer(makeSim({ error: 'host panic: boom' }));
    _setServerForTests(fake as unknown as RpcNs.Server);

    await expect(invokeContract(ops)).rejects.toThrow(/Simulation error: host panic: boom/);
    expect(fake.sent).toHaveLength(0);
  });
});

describe('readContract', () => {
  it('returns the simulated retval', async () => {
    const fake = new FakeServer(makeSim({ result: { auth: [], retval: nativeToScVal(123, { type: 'u32' }) } }));
    _setServerForTests(fake as unknown as RpcNs.Server);

    await expect(
      readContract('CAWR4X2KRP43MF54P44YRYGV4PY5SVWGKHLOYDSSBYJUNC3DUGHSL2HU', 'decimals', [], TEST_SECRET)
    ).resolves.toBe(123);
  });
});
