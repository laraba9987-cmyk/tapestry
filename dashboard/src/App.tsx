import { useEffect, useState } from 'react';
import {
  CUSTOMER_ADDRESS,
  MERCHANTS,
  POINTS_DECIMALS,
  SETTLEMENT,
} from './config';
import {
  approveAndRedeem,
  getBalances,
  getCap,
  getHistory,
  getNetObligation,
  getRate,
  issuePoints,
  setRate,
  type RateView,
} from './lib/api';

type Tab = 'redeem' | 'issue' | 'admin';

function rateLabel(rate: RateView): string {
  switch (rate.kind) {
    case 'active':
      return `${rate.num}:${rate.den}`;
    case 'disabled':
      return 'disabled';
    case 'unset':
      return '…';
  }
}

interface Toast {
  kind: 'ok' | 'err';
  msg: string;
}

export default function App() {
  const [tab, setTab] = useState<Tab>('redeem');
  const [busy, setBusy] = useState(false);
  const [toast, setToast] = useState<Toast | null>(null);

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <header className="border-b border-slate-800 px-6 py-4">
        <h1 className="text-xl font-semibold">Tapestry — Coalition Loyalty</h1>
        <p className="text-sm text-slate-400">
          Stellar Testnet · issuance cap + cross-merchant redemption
        </p>
      </header>

      <nav className="flex gap-2 border-b border-slate-800 px-6 py-3">
        {(['redeem', 'issue', 'admin'] as Tab[]).map((t) => (
          <button
            key={t}
            onClick={() => setTab(t)}
            className={`rounded px-3 py-1 text-sm capitalize ${
              tab === t ? 'bg-slate-700' : 'text-slate-400 hover:bg-slate-800'
            }`}
          >
            {t}
          </button>
        ))}
      </nav>

      <main className="mx-auto max-w-3xl space-y-4 px-6 py-6">
        {toast && (
          <div
            className={`rounded border px-4 py-2 text-sm ${
              toast.kind === 'ok'
                ? 'border-emerald-700 bg-emerald-950 text-emerald-200'
                : 'border-rose-700 bg-rose-950 text-rose-200'
            }`}
          >
            {toast.msg}
          </div>
        )}

        {tab === 'redeem' && <RedeemPanel busy={busy} setBusy={setBusy} setToast={setToast} />}
        {tab === 'issue' && <IssuePanel busy={busy} setBusy={setBusy} setToast={setToast} />}
        {tab === 'admin' && <AdminPanel busy={busy} setBusy={setBusy} setToast={setToast} />}
      </main>
    </div>
  );
}

/* ---------------------------------- panels --------------------------------- */

// Raw on-chain balance -> human "points" using the canonical decimals.
function points(v: string | number): string {
  return (Number(v) / 10 ** POINTS_DECIMALS).toFixed(POINTS_DECIMALS);
}

function Panel({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="rounded-lg border border-slate-800 p-4">
      <h2 className="mb-3 text-sm font-semibold uppercase tracking-wide text-slate-400">
        {title}
      </h2>
      {children}
    </section>
  );
}

function Balances({ refresh }: { refresh: number }) {
  const [rows, setRows] = useState<Record<string, { a: string; b: string }>>({});
  const [err, setErr] = useState('');

  useEffect(() => {
    (async () => {
      try {
        const next: Record<string, { a: string; b: string }> = {};
        const targets = [
          ...MERCHANTS.map((m) => m.address),
          CUSTOMER_ADDRESS,
          SETTLEMENT, // vault
        ];
        for (const addr of targets) {
          const b = await getBalances(addr);
          next[addr] = { a: b.tokenA, b: b.tokenB };
        }
        setRows(next);
      } catch (e) {
        setErr(String(e));
      }
    })();
  }, [refresh]);

  const nameOf = (addr: string) => {
    const m = MERCHANTS.find((x) => x.address === addr);
    if (m) return `${m.name} (merchant)`;
    if (addr === CUSTOMER_ADDRESS) return 'Customer';
    if (addr === SETTLEMENT) return 'Settlement vault';
    return addr.slice(0, 6) + '…';
  };

  return (
    <Panel title="Balances">
      {err ? <p className="text-rose-400 text-sm">{err}</p> : null}
      <table className="w-full text-sm">
        <thead>
          <tr className="text-left text-slate-400">
            <th className="py-1">Actor</th>
            <th>Cafe A pts</th>
            <th>Bookshop B pts</th>
          </tr>
        </thead>
        <tbody>
          {Object.entries(rows).map(([addr, r]) => (
            <tr key={addr} className="border-t border-slate-800">
              <td className="py-1">{nameOf(addr)}</td>
              <td>{points(r.a)}</td>
              <td>{points(r.b)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}

function RedeemPanel({ busy, setBusy, setToast }: PanelProps) {
  const [fromM, setFromM] = useState(MERCHANTS[0].address);
  const [toM, setToM] = useState(MERCHANTS[1].address);
  const [amount, setAmount] = useState('100');
  const [rate, setRateState] = useState<RateView>({ kind: 'unset' });
  const [refresh, setRefresh] = useState(0);

  useEffect(() => {
    getRate(fromM, toM)
      .then(setRateState)
      .catch((e) => setToast({ kind: 'err', msg: String(e) }));
  }, [fromM, toM]);

  // Human "points" input is scaled to raw on-chain units (10^decimals) before
  // invoking; the expected-out preview is scaled back for display.
  const rawAmount = Math.round(Number(amount) * 10 ** POINTS_DECIMALS);
  const estOut =
    rate.kind === 'active' && rawAmount
      ? Math.floor((rawAmount * rate.num) / rate.den) / 10 ** POINTS_DECIMALS
      : 0;

  const doRedeem = async () => {
    setBusy(true);
    try {
      // Atomic approve + redeem in one transaction: on failure the allowance is
      // never left dangling, on success it is consumed to 0 naturally. The
      // human "points" input is scaled to raw on-chain units (10^decimals).
      const res = await approveAndRedeem(CUSTOMER_ADDRESS, fromM, toM, rawAmount);
      setToast({
        kind: 'ok',
        msg: `Redeemed atomically: ${amount} Cafe A → ${estOut} Bookshop B · tx ${res.hash.slice(0, 10)}…`,
      });
      setRefresh((x) => x + 1);
    } catch (e) {
      setToast({ kind: 'err', msg: String(e) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <Panel title="Redeem points cross-merchant">
        <div className="grid gap-3 sm:grid-cols-[1fr_auto_1fr]">
          <label className="block text-sm">
            From merchant
            <select
              value={fromM}
              onChange={(e) => setFromM(e.target.value)}
              className="mt-1 w-full rounded border border-slate-700 bg-slate-900 p-2"
            >
              {MERCHANTS.map((m) => (
                <option key={m.address} value={m.address}>
                  {m.name}
                </option>
              ))}
            </select>
          </label>
          <div className="flex items-end justify-center pb-2">→</div>
          <label className="block text-sm">
            To merchant
            <select
              value={toM}
              onChange={(e) => setToM(e.target.value)}
              className="mt-1 w-full rounded border border-slate-700 bg-slate-900 p-2"
            >
              {MERCHANTS.map((m) => (
                <option key={m.address} value={m.address}>
                  {m.name}
                </option>
              ))}
            </select>
          </label>
        </div>
        <label className="mt-3 block text-sm">
          Amount (Cafe A)
          <input
            type="number"
            min={1}
            value={amount}
            onChange={(e) => setAmount(e.target.value)}
            className="mt-1 w-full rounded border border-slate-700 bg-slate-900 p-2"
          />
        </label>
        <p className="mt-2 text-sm text-slate-400">
          Rate {fromM === toM ? 'set' : rateLabel(rate)} → expected out:{' '}
          <span className="text-emerald-300">{estOut}</span>
        </p>
        <button
          onClick={doRedeem}
          disabled={busy || fromM === toM || rate.kind !== 'active'}
          className="mt-3 w-full rounded bg-emerald-600 px-4 py-2 text-sm font-medium hover:bg-emerald-500 disabled:opacity-40"
        >
          {busy ? 'Submitting…' : 'Approve + Redeem'}
        </button>
      </Panel>
      <Balances refresh={refresh} />
      <HistoryPanel />
    </div>
  );
}

function IssuePanel({ busy, setBusy, setToast }: PanelProps) {
  const [merchant, setMerchant] = useState(MERCHANTS[0].address);
  const [customer, setCustomer] = useState(CUSTOMER_ADDRESS);
  const [amount, setAmount] = useState('500');
  const [cap, setCap] = useState('—');
  const [refresh, setRefresh] = useState(0);

  useEffect(() => {
    getCap(merchant)
      .then((c) => setCap(c))
      .catch(() => setCap('—'));
  }, [merchant]);

  const doIssue = async () => {
    setBusy(true);
    try {
      // Human "points" -> raw on-chain units (10^decimals).
      const raw = Math.round(Number(amount) * 10 ** POINTS_DECIMALS);
      const res = await issuePoints(merchant, customer, raw);
      setToast({
        kind: 'ok',
        msg: `Issued ${amount} to ${customer.slice(0, 6)}… · tx ${res.hash.slice(0, 10)}…`,
      });
      setRefresh((x) => x + 1);
    } catch (e) {
      setToast({ kind: 'err', msg: String(e) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <Panel title="Merchant issues loyalty points (customer selects merchant)">
        <label className="block text-sm">
          Merchant
          <select
            value={merchant}
            onChange={(e) => setMerchant(e.target.value)}
            className="mt-1 w-full rounded border border-slate-700 bg-slate-900 p-2"
          >
            {MERCHANTS.map((m) => (
              <option key={m.address} value={m.address}>
                {m.name}
              </option>
            ))}
          </select>
        </label>
        <label className="mt-3 block text-sm">
          Customer
          <input
            value={customer}
            onChange={(e) => setCustomer(e.target.value)}
            className="mt-1 w-full rounded border border-slate-700 bg-slate-900 p-2"
          />
        </label>
        <label className="mt-3 block text-sm">
          Amount
          <input
            type="number"
            min={1}
            value={amount}
            onChange={(e) => setAmount(e.target.value)}
            className="mt-1 w-full rounded border border-slate-700 bg-slate-900 p-2"
          />
        </label>
        <p className="mt-2 text-sm text-slate-400">Merchant cap: {cap === '—' ? cap : points(cap)} / 24h</p>
        <button
          onClick={doIssue}
          disabled={busy}
          className="mt-3 w-full rounded bg-sky-600 px-4 py-2 text-sm font-medium hover:bg-sky-500 disabled:opacity-40"
        >
          {busy ? 'Minting…' : 'Issue points'}
        </button>
      </Panel>
      <Balances refresh={refresh} />
    </div>
  );
}

function AdminPanel({ busy, setBusy, setToast }: PanelProps) {
  const [fromM, setFromM] = useState(MERCHANTS[0].address);
  const [toM, setToM] = useState(MERCHANTS[1].address);
  const [num, setNum] = useState('4');
  const [den, setDen] = useState('5');
  const [current, setCurrent] = useState('—');
  const [obl, setObl] = useState('—');

  const refresh = async () => {
    try {
      const [r, o] = await Promise.all([
        getRate(fromM, toM),
        getNetObligation(fromM, toM),
      ]);
      setCurrent(rateLabel(r));
      setObl(o);
    } catch (e) {
      setToast({ kind: 'err', msg: String(e) });
    }
  };
  useEffect(() => {
    refresh();
  }, [fromM, toM]);

  const doSetRate = async () => {
    setBusy(true);
    try {
      await setRate(fromM, toM, Number(num), Number(den));
      setToast({ kind: 'ok', msg: `Rate ${num}:${den} set` });
      await refresh();
    } catch (e) {
      setToast({ kind: 'err', msg: String(e) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <Panel title="Protocol admin — conversion rates (only issuer contract admin)">
      <div className="grid gap-3 sm:grid-cols-[1fr_auto_1fr]">
        <label className="block text-sm">
          From
          <select
            value={fromM}
            onChange={(e) => setFromM(e.target.value)}
            className="mt-1 w-full rounded border border-slate-700 bg-slate-900 p-2"
          >
            {MERCHANTS.map((m) => (
              <option key={m.address} value={m.address}>
                {m.name}
              </option>
            ))}
          </select>
        </label>
        <div className="flex items-end justify-center gap-2 pb-2">
          <input
            type="number"
            value={num}
            onChange={(e) => setNum(e.target.value)}
            className="w-16 rounded border border-slate-700 bg-slate-900 p-2 text-center"
            title="numerator"
          />
          <span className="text-slate-500">/</span>
          <input
            type="number"
            value={den}
            onChange={(e) => setDen(e.target.value)}
            className="w-16 rounded border border-slate-700 bg-slate-900 p-2 text-center"
            title="denominator"
          />
        </div>
        <label className="block text-sm">
          To
          <select
            value={toM}
            onChange={(e) => setToM(e.target.value)}
            className="mt-1 w-full rounded border border-slate-700 bg-slate-900 p-2"
          >
            {MERCHANTS.map((m) => (
              <option key={m.address} value={m.address}>
                {m.name}
              </option>
            ))}
          </select>
        </label>
      </div>
      <div className="mt-3 space-y-1 text-sm text-slate-400">
        <p>Current rate: {current}</p>
        <p>Net obligation ({nameOf(fromM)} → {nameOf(toM)}): {obl}</p>
      </div>
      <button
        onClick={doSetRate}
        disabled={busy}
        className="mt-3 w-full rounded bg-violet-600 px-4 py-2 text-sm font-medium hover:bg-violet-500 disabled:opacity-40"
      >
        {busy ? 'Saving…' : 'Set rate'}
      </button>
    </Panel>
  );
}

function HistoryPanel() {
  const [rows, setRows] = useState<any[]>([]);
  const [err, setErr] = useState('');

  useEffect(() => {
    getHistory(CUSTOMER_ADDRESS)
      .then((h) => setRows(h))
      .catch((e) => setErr(String(e)));
  }, []);

  const nameOf = (addr: string) => {
    const m = MERCHANTS.find((x) => x.address === addr);
    return m ? m.name : addr.slice(0, 6) + '…';
  };

  return (
    <Panel title="Customer redemption history">
      {err ? <p className="text-rose-400 text-sm">{err}</p> : null}
      {rows.length === 0 && <p className="text-sm text-slate-500">No redemptions yet.</p>}
      <ul className="space-y-1 text-sm">
        {rows.map((r, i) => (
          <li key={i} className="flex justify-between border-t border-slate-800 py-1">
            <span>
              {nameOf(r.from_merchant)} → {nameOf(r.to_merchant)}
            </span>
            <span className="text-slate-400">
              {r.amount_in} → <span className="text-emerald-300">{r.amount_out}</span>
            </span>
          </li>
        ))}
      </ul>
    </Panel>
  );
}

function nameOf(addr: string) {
  const m = MERCHANTS.find((x) => x.address === addr);
  return m ? m.name : addr.slice(0, 6) + '…';
}

interface PanelProps {
  busy: boolean;
  setBusy: (b: boolean) => void;
  setToast: (t: Toast) => void;
  refresh?: number;
}