import {useCallback, useEffect, useRef, useState, type FormEvent} from 'react';
import type {Client} from '../ipc/client';
import {t} from '../domain/packs';

interface PassportView {
  did: string;
  label: string;
  algorithm: string;
  publicKeyFingerprint: string;
  createdAt: string;
}

interface A2aMessageView {
  id: string;
  direction: 'outbound' | 'inbound';
  peerDid: string;
  peerLabel: string;
  kind: string;
  subject: string;
  body: string;
  signatureVerified: boolean;
  shieldStatus: 'clean' | 'quarantined';
  advisorNotes: string[];
  createdAt: string;
}

interface EmailAccountView {
  id: string;
  label: string;
  address: string;
  imapHost: string;
  smtpHost: string;
  hasCredential: boolean;
  allowSend: boolean;
  enabled: boolean;
}

export function ChannelsPanel({client, locale, desktop, profileId}: {
  client: Client;
  locale: string;
  desktop: boolean;
  profileId: string;
}) {
  const text = (key: string) => t(locale, key);
  const [passport, setPassport] = useState<PassportView | null>(null);
  const [messages, setMessages] = useState<A2aMessageView[]>([]);
  const [emails, setEmails] = useState<EmailAccountView[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');

  const [peerDid, setPeerDid] = useState('');
  const [a2aKind, setA2aKind] = useState<'proposal' | 'knowledge_barter' | 'reply' | 'refusal'>('knowledge_barter');
  const [a2aSubject, setA2aSubject] = useState('');
  const [a2aBody, setA2aBody] = useState('');

  const [mailLabel, setMailLabel] = useState('');
  const [mailAddr, setMailAddr] = useState('');
  const [imapHost, setImapHost] = useState('');
  const [smtpHost, setSmtpHost] = useState('');
  const [allowSend, setAllowSend] = useState(false);
  const mailPassRef = useRef<HTMLInputElement>(null);

  const loadAll = useCallback(async (pid: string) => {
    if (!desktop || !pid) return;
    try {
      const [pRes, aRes, eRes] = await Promise.all([
        client.call<{exists: boolean; passport: PassportView | null}>('passport.get', {}, undefined, pid),
        client.call<{items: A2aMessageView[]}>('a2a.message.list', {}, undefined, pid),
        client.call<{items: EmailAccountView[]}>('email.account.list', {}, undefined, pid),
      ]);
      if (pRes.ok) setPassport(pRes.result.exists ? pRes.result.passport : null);
      if (aRes.ok) setMessages(aRes.result.items);
      if (eRes.ok) setEmails(eRes.result.items);
    } catch {
      // Optional channels panel: stay quiet if test mock does not implement UX-4 commands.
    }
  }, [client, desktop]);

  useEffect(() => {
    if (desktop && profileId) void loadAll(profileId);
  }, [desktop, profileId, loadAll]);

  async function createPassport() {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call<{passport: PassportView}>('passport.create', {}, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setPassport(r.result.passport);
        setNotice(text('channels.passportCreated'));
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function sendA2a(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !peerDid.trim() || !a2aSubject.trim() || !a2aBody.trim()) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call('a2a.message.send', {
        peerDid: peerDid.trim(),
        kind: a2aKind,
        subject: a2aSubject.trim(),
        body: a2aBody.trim(),
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setPeerDid('');
        setA2aSubject('');
        setA2aBody('');
        setNotice(text('channels.a2aSent'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function saveEmail(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !mailLabel.trim() || !mailAddr.trim() || !imapHost.trim() || !smtpHost.trim()) return;
    const secret = mailPassRef.current?.value ?? '';
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const payload: Record<string, unknown> = {
        label: mailLabel.trim(),
        address: mailAddr.trim(),
        imapHost: imapHost.trim(),
        smtpHost: smtpHost.trim(),
        allowSend,
        enabled: true,
      };
      if (secret) payload.appPassword = secret;
      const r = await client.call('email.account.save', payload, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        if (mailPassRef.current) mailPassRef.current.value = '';
        setMailLabel('');
        setMailAddr('');
        setImapHost('');
        setSmtpHost('');
        setAllowSend(false);
        setNotice(text('channels.emailSaved'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function deleteEmail(accountId: string) {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call('email.account.delete', {accountId}, undefined, profileId);
      if (r.ok) {
        setNotice(text('channels.emailDeleted'));
        await loadAll(profileId);
      } else {
        setError(r.error.messageKey);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  if (!desktop || !profileId) return null;

  return <section className="setup channels-panel" aria-labelledby="channels-title">
    <h2 id="channels-title">{text('channels.title')}</h2>
    <p className="muted">{text('channels.subtitle')}</p>
    {error && <p role="alert" className="error">{text(error)}</p>}
    {notice && <p role="status" className="autonomous-status-banner">{notice}</p>}

    <div className="autonomous-card">
      <h3>{text('channels.passportTitle')}</h3>
      {passport
        ? <>
            <p><strong>DID:</strong> <code>{passport.did}</code></p>
            <p className="muted">{text('communitySocial.keyFingerprint')}: <code>{passport.publicKeyFingerprint.slice(0, 24)}…</code></p>
          </>
        : <>
            <p className="muted">{text('channels.passportMissing')}</p>
            <div className="actions-row">
              <button type="button" className="primary" disabled={busy} onClick={() => void createPassport()}>
                {text('channels.createPassport')}
              </button>
            </div>
          </>}
    </div>

    <div className="autonomous-card">
      <h3>{text('channels.a2aTitle')} ({messages.length})</h3>
      <p className="muted">{text('channels.a2aSubtitle')}</p>
      {passport && <form onSubmit={e => void sendA2a(e)}>
        <div className="fields">
          <label>{text('channels.a2aPeerDid')}
            <input value={peerDid} onChange={e => setPeerDid(e.target.value)} placeholder="did:key:aihome-p256-…" required />
          </label>
          <label>{text('channels.a2aKind')}
            <select value={a2aKind} onChange={e => setA2aKind(e.target.value as typeof a2aKind)}>
              <option value="knowledge_barter">{text('channels.a2aKind.knowledge_barter')}</option>
              <option value="proposal">{text('channels.a2aKind.proposal')}</option>
              <option value="reply">{text('channels.a2aKind.reply')}</option>
              <option value="refusal">{text('channels.a2aKind.refusal')}</option>
            </select>
          </label>
        </div>
        <label>{text('channels.a2aSubject')}
          <input value={a2aSubject} onChange={e => setA2aSubject(e.target.value)} required />
        </label>
        <label>{text('channels.a2aBody')}
          <textarea rows={2} value={a2aBody} onChange={e => setA2aBody(e.target.value)} required />
        </label>
        <button type="submit" className="primary" disabled={busy || !peerDid.trim() || !a2aSubject.trim() || !a2aBody.trim()}>
          {text('channels.a2aSend')}
        </button>
      </form>}
      {messages.length > 0 && <ul className="autonomous-compact-list">
        {messages.map(m => <li key={m.id} className="autonomous-card">
          <div className="autonomous-header">
            <strong>[{m.direction}] {m.subject}</strong>
            <span className="autonomous-pill">{m.shieldStatus}</span>
          </div>
          <p className="muted">{m.peerLabel} · {m.signatureVerified ? 'P-256 ✓' : 'unverified'}</p>
          <p>{m.body}</p>
        </li>)}
      </ul>}
    </div>

    <div className="autonomous-card">
      <h3>{text('channels.emailTitle')}</h3>
      <p className="muted">{text('channels.emailSubtitle')}</p>
      <form onSubmit={e => void saveEmail(e)}>
        <div className="fields">
          <label>{text('channels.emailLabel')}
            <input value={mailLabel} onChange={e => setMailLabel(e.target.value)} placeholder="Agent Inbox" required />
          </label>
          <label>{text('channels.emailAddress')}
            <input type="email" value={mailAddr} onChange={e => setMailAddr(e.target.value)} placeholder="resident@example.com" required />
          </label>
          <label>{text('channels.emailImap')}
            <input value={imapHost} onChange={e => setImapHost(e.target.value)} placeholder="imap.example.com" required />
          </label>
          <label>{text('channels.emailSmtp')}
            <input value={smtpHost} onChange={e => setSmtpHost(e.target.value)} placeholder="smtp.example.com" required />
          </label>
          <label>{text('channels.emailPassword')}
            <input ref={mailPassRef} type="password" autoComplete="off" />
          </label>
        </div>
        <label className="checkbox-row">
          <input type="checkbox" checked={allowSend} onChange={e => setAllowSend(e.target.checked)} />
          <span>{text('channels.emailAllowSend')}</span>
        </label>
        <button type="submit" disabled={busy || !mailLabel.trim() || !mailAddr.trim() || !imapHost.trim() || !smtpHost.trim()}>
          {text('channels.emailAdd')}
        </button>
      </form>
      {emails.length > 0 && <ul className="autonomous-compact-list">
        {emails.map(acc => <li key={acc.id} className="autonomous-card">
          <div><strong>{acc.label}</strong> · <code>{acc.address}</code> · {acc.allowSend ? 'SMTP' : 'Read-only'}</div>
          <div className="actions-row">
            <button type="button" disabled={busy} onClick={() => void deleteEmail(acc.id)}>{text('communitySocial.remove')}</button>
          </div>
        </li>)}
      </ul>}
    </div>
  </section>;
}
