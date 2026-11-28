import {useCallback, useEffect, useRef, useState, type FormEvent} from 'react';
import type {Client} from '../ipc/client';
import {t} from '../domain/packs';

interface ProfileOption {
  id: string;
  displayName: string;
}

interface X402WalletView {
  profileId: string;
  revision: number;
  walletKind: string;
  protocol: string;
  network: 'base-sepolia' | 'base-mainnet';
  chainId: number;
  caip2Network: string;
  usdcContract: string;
  address: string;
  hasRpcUrl: boolean;
  dailyAllowanceMicroUsdc: number;
  maxPerTxMicroUsdc: number;
  spentTodayMicroUsdc: number;
  enabled: boolean;
  createdAt: string;
  updatedAt: string;
}

interface WalletBalanceView {
  address: string;
  network: string;
  chainId: number;
  ethBalanceWei: string;
  usdcBalanceMicro: string;
  checkedAt: string;
}

interface X402LedgerEntryView {
  id: string;
  network: string;
  resourceUrl: string;
  recipientAddress: string;
  amountMicroUsdc: number;
  purpose: string;
  status: string;
  advisorApproved: boolean;
  denialReason: string | null;
  httpStatus: number | null;
  settlementTxHash: string | null;
  createdAt: string;
}

interface SyncConfigView {
  targetType: 'none' | 'local_folder' | 'webdav';
  targetPath: string;
  username: string;
  hasCredential: boolean;
  allowAutonomousSync: boolean;
  maxSyncPerDay: number;
  syncedTodayCount: number;
}

interface SyncReceiptView {
  capsuleId: string;
  targetType: string;
  destination: string;
  sizeBytes: number;
  sha256: string;
  httpStatus: number | null;
  etag: string | null;
  initiatedBy: string;
  syncedAt: string;
}

interface SurvivalCapsuleView {
  id: string;
  label: string;
  fileName: string;
  sizeBytes: number;
  entryCount: number;
  encrypted: boolean;
  bundleSha256: string;
  signed: boolean;
  lastSync: SyncReceiptView | null;
  manifest: {
    passportDid: string | null;
    autonomyLevel: string;
    counts: {
      conversations?: number;
      messages?: number;
      memoryRecords?: number;
      skills: number;
      communities: number;
      mcpServers: number;
      emailAccounts: number;
    };
    vaultSecretsIncluded: boolean;
    privateReflectionsIncluded: boolean;
  };
  createdAt: string;
}

function formatUsdc(micro: number | string): string {
  const n = typeof micro === 'string' ? Number(micro) : micro;
  return (n / 1_000_000).toFixed(2) + ' USDC';
}

export function SovereigntyPanel({client, locale, desktop, initialProfileId}: {
  client: Client;
  locale: string;
  desktop: boolean;
  initialProfileId?: string;
}) {
  const text = (key: string) => t(locale, key);
  const [profiles, setProfiles] = useState<ProfileOption[]>([]);
  const [profileId, setProfileId] = useState(initialProfileId ?? '');
  const [wallet, setWallet] = useState<X402WalletView | null>(null);
  const [balance, setBalance] = useState<WalletBalanceView | null>(null);
  const [ledger, setLedger] = useState<X402LedgerEntryView[]>([]);
  const [capsules, setCapsules] = useState<SurvivalCapsuleView[]>([]);

  const [network, setNetwork] = useState<'base-sepolia' | 'base-mainnet'>('base-sepolia');
  const [dailyMicro, setDailyMicro] = useState('5000000');
  const [maxTxMicro, setMaxTxMicro] = useState('1000000');
  const [enabled, setEnabled] = useState(true);
  const rpcUrlRef = useRef<HTMLInputElement>(null);

  const [capsuleLabel, setCapsuleLabel] = useState('');
  const capsulePassRef = useRef<HTMLInputElement>(null);

  const [syncTargetType, setSyncTargetType] = useState<'none' | 'local_folder' | 'webdav'>('none');
  const [syncTargetPath, setSyncTargetPath] = useState('');
  const [syncUsername, setSyncUsername] = useState('');
  const [allowAutonomousSync, setAllowAutonomousSync] = useState(false);
  const [maxSyncPerDay, setMaxSyncPerDay] = useState('6');
  const [syncHasCred, setSyncHasCred] = useState(false);
  const syncPassRef = useRef<HTMLInputElement>(null);

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');

  useEffect(() => {
    if (!desktop) return;
    let active = true;
    void (async () => {
      const merged: ProfileOption[] = [];
      const seen = new Set<string>();
      try {
        const std = await client.call<{items: Array<{id: string; displayName: string; status?: string}>}>('profile.list', {limit: 100});
        if (std.ok) {
          for (const p of std.result.items) {
            if (p.status !== 'archived' && !seen.has(p.id)) {
              seen.add(p.id);
              merged.push({id: p.id, displayName: p.displayName});
            }
          }
        }
      } catch {
        // Ignore if mock does not implement profile.list.
      }
      try {
        const auto = await client.call<{items: Array<{profileId: string; displayName: string}>}>('autonomous.instance.list', {});
        if (auto.ok) {
          for (const a of auto.result.items) {
            if (!seen.has(a.profileId)) {
              seen.add(a.profileId);
              merged.push({id: a.profileId, displayName: a.displayName});
            }
          }
        }
      } catch {
        // Ignore if mock does not implement autonomous.instance.list.
      }
      if (!active) return;
      setProfiles(merged);
      setProfileId(prev => prev || initialProfileId || merged[0]?.id || '');
    })();
    return () => { active = false; };
  }, [client, desktop, initialProfileId]);

  const loadAll = useCallback(async (pid: string) => {
    if (!desktop || !pid) return;
    try {
      const [wRes, lRes, cRes] = await Promise.all([
        client.call<{exists: boolean; wallet: X402WalletView | null}>('x402.wallet.get', {}, undefined, pid),
        client.call<{items: X402LedgerEntryView[]}>('x402.ledger.list', {}, undefined, pid),
        client.call<{items: SurvivalCapsuleView[]; syncConfig: SyncConfigView | null}>('capsule.list', {}, undefined, pid),
      ]);
      if (wRes.ok) {
        const w = wRes.result.exists ? wRes.result.wallet : null;
        setWallet(w);
        if (w) {
          setNetwork(w.network);
          setDailyMicro(String(w.dailyAllowanceMicroUsdc));
          setMaxTxMicro(String(w.maxPerTxMicroUsdc));
          setEnabled(w.enabled);
        }
      }
      if (lRes.ok) setLedger(lRes.result.items);
      if (cRes.ok) {
        setCapsules(cRes.result.items);
        const sc = cRes.result.syncConfig;
        if (sc) {
          setSyncTargetType(sc.targetType);
          setSyncTargetPath(sc.targetPath);
          setSyncUsername(sc.username);
          setAllowAutonomousSync(sc.allowAutonomousSync);
          setMaxSyncPerDay(String(sc.maxSyncPerDay));
          setSyncHasCred(sc.hasCredential);
        }
      }
    } catch {
      // Optional UX-5 sovereignty panel: stay quiet if test mock does not implement UX-5 commands.
    }
  }, [client, desktop]);

  useEffect(() => {
    if (desktop && profileId) void loadAll(profileId);
  }, [desktop, profileId, loadAll]);

  async function saveWallet(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy) return;
    const daily = Number.parseInt(dailyMicro, 10);
    const maxTx = Number.parseInt(maxTxMicro, 10);
    if (!Number.isFinite(daily) || !Number.isFinite(maxTx) || daily < 0 || maxTx < 0 || maxTx > daily) {
      setError('sovereignty.invalidLimits');
      return;
    }
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const rpcRaw = rpcUrlRef.current?.value.trim() ?? '';
      const payload: Record<string, unknown> = {
        network,
        dailyAllowanceMicroUsdc: daily,
        maxPerTxMicroUsdc: maxTx,
        enabled,
      };
      if (rpcRaw) payload.rpcUrl = rpcRaw;
      const r = await client.call<{wallet: X402WalletView}>('x402.wallet.configure', payload, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        if (rpcUrlRef.current) rpcUrlRef.current.value = '';
        setWallet(r.result.wallet);
        setNotice(text('sovereignty.walletSaved'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function checkBalance() {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call<WalletBalanceView>('x402.wallet.balance', {}, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setBalance(r.result);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function createCapsule(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy) return;
    const pw = capsulePassRef.current?.value ?? '';
    if (pw.length > 0 && pw.length < 8) {
      setError('sovereignty.passphraseShort');
      return;
    }
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const payload: Record<string, unknown> = {};
      if (capsuleLabel.trim()) payload.label = capsuleLabel.trim();
      if (pw.length >= 8) payload.passphrase = pw;
      const r = await client.call<{capsule: SurvivalCapsuleView}>('capsule.create', payload, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setCapsuleLabel('');
        if (capsulePassRef.current) capsulePassRef.current.value = '';
        setNotice(text('sovereignty.capsuleCreated'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function saveSyncConfig(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const pass = syncPassRef.current?.value ?? '';
      const payload: Record<string, unknown> = {
        targetType: syncTargetType,
        targetPath: syncTargetPath.trim(),
        username: syncUsername.trim(),
        allowAutonomousSync,
        maxSyncPerDay: Number.parseInt(maxSyncPerDay, 10) || 6,
      };
      if (pass) payload.password = pass;
      const r = await client.call<{syncConfig: SyncConfigView}>('capsule.sync.configure', payload, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        if (syncPassRef.current) syncPassRef.current.value = '';
        setSyncHasCred(r.result.syncConfig.hasCredential);
        setNotice(text('sovereignty.syncSaved'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function runSync(capsuleId?: string) {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const payload: Record<string, unknown> = {initiatedBy: 'user'};
      if (capsuleId) payload.capsuleId = capsuleId;
      const r = await client.call<{receipt: SyncReceiptView}>('capsule.sync.run', payload, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setNotice(text('sovereignty.syncCompleted'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  if (!desktop) return null;

  return (
    <section className="setup" aria-labelledby="sovereignty-title">
      <h2 id="sovereignty-title">{text('sovereignty.title')}</h2>
      <p className="muted">{text('sovereignty.subtitle')}</p>

      {profiles.length > 0 && (
        <label className="field-inline">
          {text('sovereignty.profile')}
          <select value={profileId} onChange={e => setProfileId(e.target.value)}>
            {profiles.map(p => <option key={p.id} value={p.id}>{p.displayName}</option>)}
          </select>
        </label>
      )}

      {error && <div role="alert" className="error">{text(error)}</div>}
      {notice && <div role="status" className="saved">{notice}</div>}

      <div className="panel-card">
        <h3>{text('sovereignty.x402Title')}</h3>
        <p className="muted">{text('sovereignty.x402Hint')}</p>
        {wallet && (
          <div className="muted" style={{marginBottom: '0.75rem'}}>
            <div><strong>{text('sovereignty.evmAddress')}:</strong> <code>{wallet.address}</code> ({wallet.caip2Network})</div>
            <div>
              <strong>{text('sovereignty.spentToday')}:</strong>{' '}
              {formatUsdc(wallet.spentTodayMicroUsdc)} / {formatUsdc(wallet.dailyAllowanceMicroUsdc)}
              {' · '}
              <strong>RPC:</strong> {wallet.hasRpcUrl ? text('sovereignty.rpcConfigured') : text('sovereignty.rpcMissing')}
            </div>
            {wallet.hasRpcUrl && (
              <div style={{marginTop: '0.4rem'}}>
                <button type="button" disabled={busy} onClick={() => void checkBalance()}>
                  {text('sovereignty.checkBalance')}
                </button>
                {balance && (
                  <span style={{marginLeft: '0.6rem'}}>
                    USDC: <strong>{formatUsdc(balance.usdcBalanceMicro)}</strong> · ETH (wei): <code>{balance.ethBalanceWei}</code>
                  </span>
                )}
              </div>
            )}
          </div>
        )}
        <form onSubmit={e => void saveWallet(e)} className="fields">
          <label>
            {text('sovereignty.network')}
            <select value={network} onChange={e => setNetwork(e.target.value as 'base-sepolia' | 'base-mainnet')}>
              <option value="base-sepolia">Base Sepolia (eip155:84532)</option>
              <option value="base-mainnet">Base Mainnet (eip155:8453)</option>
            </select>
          </label>
          <label>
            {text('sovereignty.rpcUrl')}
            <input
              ref={rpcUrlRef}
              type="password"
              autoComplete="off"
              placeholder="https://base-sepolia.infura.io/v3/..."
            />
          </label>
          <label>
            {text('sovereignty.dailyAllowance')}
            <input type="number" min={0} max={1000000000} value={dailyMicro} onChange={e => setDailyMicro(e.target.value)} />
          </label>
          <label>
            {text('sovereignty.maxPerTx')}
            <input type="number" min={0} max={100000000} value={maxTxMicro} onChange={e => setMaxTxMicro(e.target.value)} />
          </label>
          <label className="checkbox-inline">
            <input type="checkbox" checked={enabled} onChange={e => setEnabled(e.target.checked)} />
            {text('sovereignty.walletEnabled')}
          </label>
          <div>
            <button type="submit" className="primary" disabled={busy || !profileId}>
              {text('sovereignty.saveWallet')}
            </button>
          </div>
        </form>

        {ledger.length > 0 && (
          <div style={{marginTop: '0.75rem'}}>
            <h4>{text('sovereignty.ledgerTitle')}</h4>
            <ul className="compact-list">
              {ledger.map(item => (
                <li key={item.id}>
                  <strong>{formatUsdc(item.amountMicroUsdc)}</strong> — {item.purpose}{' '}
                  <span className="muted">
                    ({item.status}{item.settlementTxHash ? ` · tx ${item.settlementTxHash.slice(0, 12)}…` : ''}{item.denialReason ? `: ${item.denialReason}` : ''})
                  </span>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>

      <div className="panel-card" style={{marginTop: '1rem'}}>
        <h3>{text('sovereignty.capsuleTitle')}</h3>
        <p className="muted">{text('sovereignty.capsuleHint')}</p>
        <form onSubmit={e => void createCapsule(e)} className="fields">
          <label>
            {text('sovereignty.capsuleLabel')}
            <input
              type="text"
              maxLength={128}
              value={capsuleLabel}
              placeholder={text('sovereignty.capsulePlaceholder')}
              onChange={e => setCapsuleLabel(e.target.value)}
            />
          </label>
          <label>
            {text('sovereignty.capsulePassphrase')}
            <input
              ref={capsulePassRef}
              type="password"
              autoComplete="new-password"
              placeholder={text('sovereignty.capsulePassphrasePlaceholder')}
            />
          </label>
          <div>
            <button type="submit" className="primary" disabled={busy || !profileId}>
              {text('sovereignty.createCapsule')}
            </button>
          </div>
        </form>

        <h4 style={{marginTop: '1rem'}}>{text('sovereignty.syncTitle')}</h4>
        <p className="muted">{text('sovereignty.syncHint')}</p>
        <form onSubmit={e => void saveSyncConfig(e)} className="fields">
          <label>
            {text('sovereignty.syncTargetType')}
            <select value={syncTargetType} onChange={e => setSyncTargetType(e.target.value as 'none' | 'local_folder' | 'webdav')}>
              <option value="none">{text('sovereignty.syncNone')}</option>
              <option value="local_folder">{text('sovereignty.syncLocalFolder')}</option>
              <option value="webdav">{text('sovereignty.syncWebdav')}</option>
            </select>
          </label>
          {syncTargetType !== 'none' && (
            <label>
              {syncTargetType === 'local_folder' ? text('sovereignty.syncFolderPath') : text('sovereignty.syncWebdavUrl')}
              <input
                type="text"
                value={syncTargetPath}
                placeholder={syncTargetType === 'local_folder' ? '/mnt/nas/ai-home-capsules' : 'https://nextcloud.example.com/remote.php/dav/files/user/ai-home'}
                onChange={e => setSyncTargetPath(e.target.value)}
              />
            </label>
          )}
          {syncTargetType === 'webdav' && (
            <>
              <label>
                {text('sovereignty.syncUsername')}
                <input type="text" value={syncUsername} onChange={e => setSyncUsername(e.target.value)} />
              </label>
              <label>
                {text('sovereignty.syncPassword')} {syncHasCred ? `(${text('sovereignty.credentialSaved')})` : ''}
                <input ref={syncPassRef} type="password" autoComplete="off" />
              </label>
            </>
          )}
          <label>
            {text('sovereignty.maxSyncPerDay')}
            <input type="number" min={1} max={48} value={maxSyncPerDay} onChange={e => setMaxSyncPerDay(e.target.value)} />
          </label>
          <label className="checkbox-inline">
            <input type="checkbox" checked={allowAutonomousSync} onChange={e => setAllowAutonomousSync(e.target.checked)} />
            {text('sovereignty.allowAutonomousSync')}
          </label>
          <div>
            <button type="submit" disabled={busy || !profileId}>
              {text('sovereignty.saveSync')}
            </button>
          </div>
        </form>

        {capsules.length > 0 && (
          <ul className="compact-list" style={{marginTop: '0.75rem'}}>
            {capsules.map(c => (
              <li key={c.id}>
                <strong>{c.label}</strong>{' '}
                <span className="muted">
                  ({c.encrypted ? text('sovereignty.encrypted') : text('sovereignty.plainZip')},{' '}
                  {c.signed ? text('sovereignty.signed') : text('sovereignty.unsigned')},{' '}
                  {Math.max(1, Math.round(c.sizeBytes / 1024))} KB)
                </span>{' '}
                <code>{c.bundleSha256.slice(0, 16)}…</code>{' '}
                {syncTargetType !== 'none' && (
                  <button type="button" disabled={busy} onClick={() => void runSync(c.id)}>
                    {text('sovereignty.syncNow')}
                  </button>
                )}
                {c.lastSync && (
                  <span className="muted"> · {text('sovereignty.syncedTo')}: {c.lastSync.destination}</span>
                )}
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
