import {
  Address,
  Contract,
  Keypair,
  Networks,
  TransactionBuilder,
  nativeToScVal,
  scValToNative,
} from '@stellar/stellar-sdk';
import { rpc } from '@stellar/stellar-sdk';
import { RPC_URL } from '../config';

// Injectable for tests (see _setServerForTests). Production code never swaps
// the client, so this stays out of the runtime path.
let server: rpc.Server = new rpc.Server(RPC_URL);

export function _setServerForTests(s: rpc.Server) {
  server = s;
}

// Whether simulated auth entries should be merged into the transaction before
// signing. 'auto' (default) merges them via rpc.assembleTransaction; 'none'
// signs the transaction as-is (useful for callers that only need the fee /
// resource data from simulation, e.g. dry-run estimates).
export type AuthMode = 'auto' | 'none';

async function getAccount(sourceSecret: string) {
  const kp = Keypair.fromSecret(sourceSecret);
  for (let i = 0; i < 8; i++) {
    try {
      return { kp, account: await server.getAccount(kp.publicKey()) };
    } catch {
      await new Promise((r) => setTimeout(r, 3000));
    }
  }
  throw new Error(
    `Account ${kp.publicKey()} is not visible on the testnet RPC (fund it with the friendbot and retry).`
  );
}

// Uniform failure handling for the three simulation shapes the RPC can return:
// an error, a restore preamble, or a usable success. Returns the narrowed
// success response so callers can safely read `sim.result`.
function checkedSimulation(
  sim: rpc.Api.SimulateTransactionResponse
): rpc.Api.SimulateTransactionSuccessResponse {
  if (rpc.Api.isSimulationError(sim)) {
    throw new Error(`Simulation error: ${sim.error}`);
  }
  if (rpc.Api.isSimulationRestore(sim)) {
    throw new Error(
      'Simulation requires a footprint restore (restorePreamble present). ' +
        'Restore the account/contract entries on testnet and retry.'
    );
  }
  return sim;
}

interface InvokeOptions {
  contractId: string;
  method: string;
  args: Array<{ type: string; value: unknown }>;
  signerSecret: string;
  authMode?: AuthMode;
}

export type { InvokeOptions };

export async function invokeContract({
  contractId,
  method,
  args,
  signerSecret,
  authMode = 'auto',
}: InvokeOptions) {
  const { kp } = await getAccount(signerSecret);
  const contract = new Contract(contractId);
  const scArgs = args.map((a) =>
    a.type === 'address'
      ? new Address(a.value as string).toScVal()
      : nativeToScVal(a.value, { type: a.type as any })
  );
  const source = await server.getAccount(kp.publicKey());
  const tx = new TransactionBuilder(source, {
    fee: '100000',
    networkPassphrase: Networks.TESTNET,
  })
    .addOperation(contract.call(method, ...scArgs))
    .setTimeout(30)
    .build();

  const checked = checkedSimulation(await server.simulateTransaction(tx));

  // Merge the auth entries the simulation produced (signature preimages) into
  // the transaction itself, so the signature actually authorizes the host
  // function invocations instead of being silently dropped.
  let prepared = tx;
  if (authMode === 'auto' && checked.result?.auth?.length) {
    prepared = rpc.assembleTransaction(tx, checked).build();
  }
  prepared.sign(kp);

  const send = await server.sendTransaction(prepared as any);
  if (send.status !== 'PENDING') {
    throw new Error(`Send failed: ${JSON.stringify(send)}`);
  }
  let result = await server.getTransaction(send.hash);
  for (let i = 0; i < 12 && result.status === 'NOT_FOUND'; i++) {
    await new Promise((r) => setTimeout(r, 3000));
    result = await server.getTransaction(send.hash);
  }
  if (result.status === rpc.Api.GetTransactionStatus.SUCCESS) {
    return { hash: result.txHash, events: result.events ?? [] };
  }
  throw new Error(
    `Transaction ${send.hash} ${result.status}: ${JSON.stringify(
      (result as any).resultXdr?.toXDR?.().toString?.('base64') ?? ''
    )}`
  );
}

interface InvokeOp {
  contractId: string;
  method: string;
  args: Array<{ type: string; value: unknown }>;
}

function contractOp(op: InvokeOp) {
  const contract = new Contract(op.contractId);
  const scArgs = op.args.map((a) =>
    a.type === 'address'
      ? new Address(a.value as string).toScVal()
      : nativeToScVal(a.value, { type: a.type as any })
  );
  return contract.call(op.method, ...scArgs);
}

// Sign and submit a single transaction containing several contract operations.
// Used to make approval + settlement atomic (either both succeed or neither),
// removing the race where an allowance is left dangling on failure.
export async function invokeMulti(ops: InvokeOp[], signerSecret: string) {
  const { kp } = await getAccount(signerSecret);
  const source = await server.getAccount(kp.publicKey());
  const txBuilder = new TransactionBuilder(source, {
    fee: '200000',
    networkPassphrase: Networks.TESTNET,
  });
  for (const op of ops) {
    txBuilder.addOperation(contractOp(op));
  }
  const tx = txBuilder.setTimeout(30).build();

  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim)) {
    throw new Error(`Simulation error: ${sim.error}`);
  }

  let prepared = tx;
  if (sim.result?.auth?.length) {
    prepared = await server.prepareTransaction(tx);
  }
  prepared.sign(kp);

  const send = await server.sendTransaction(prepared as any);
  if (send.status !== 'PENDING') {
    throw new Error(`Send failed: ${JSON.stringify(send)}`);
  }
  let result = await server.getTransaction(send.hash);
  for (let i = 0; i < 12 && result.status === 'NOT_FOUND'; i++) {
    await new Promise((r) => setTimeout(r, 3000));
    result = await server.getTransaction(send.hash);
  }
  if (result.status === rpc.Api.GetTransactionStatus.SUCCESS) {
    return { hash: result.txHash, events: result.events ?? [] };
  }
  throw new Error(
    `Transaction ${send.hash} ${result.status}: ${JSON.stringify(
      (result as any).resultXdr?.toXDR?.().toString?.('base64') ?? ''
    )}`
  );
}

// Read-only view (no signing needed beyond a fee account for simulation)
export async function readContract<T = unknown>(
  contractId: string,
  method: string,
  args: Array<{ type: string; value: unknown }>,
  readerSecret: string
): Promise<T> {
  const scArgs = args.map((a) =>
    a.type === 'address'
      ? new Address(a.value as string).toScVal()
      : nativeToScVal(a.value, { type: a.type as any })
  );
  const contract = new Contract(contractId);
  const { kp } = await getAccount(readerSecret);
  const source = await server.getAccount(kp.publicKey());
  const tx = new TransactionBuilder(source, {
    fee: '100000',
    networkPassphrase: Networks.TESTNET,
  })
    .addOperation(contract.call(method, ...scArgs))
    .setTimeout(30)
    .build();

  const checked = checkedSimulation(await server.simulateTransaction(tx as any));
  return (checked.result?.retval ? scValToNative(checked.result.retval) : null) as T;
}

export function eventToHuman(ev: any) {
  try {
    const topics = ev.topic.map((t: any) => {
      const v = scValToNative(t);
      return typeof v === 'string' ? `"${v}"` : JSON.stringify(v);
    });
    const data = ev.data ? JSON.stringify(scValToNative(ev.data)) : 'null';
    return `topics=[${topics.join(', ')}] data=${data}`;
  } catch {
    return JSON.stringify(ev);
  }
}
