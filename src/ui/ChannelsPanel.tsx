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
  lastReceiveAt?: string;
  lastReceiveStatus?: string;
  lastReceiveError?: string;
}

interface EmailMessageView {
  id: string;
  direction: 'outbound' | 'inbound';
  fromAddress: string;
  peerAddress: string;
  subject: string;
  body: string;
  deliveryStatus: 'queued' | 'accepted_by_service' | 'uncertain' | 'failed' | 'received';
  statusDetail?: string;
  createdAt: string;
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
  const [emailMessages, setEmailMessages] = useState<EmailMessageView[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');

  const [peerDid, setPeerDid] = useState('');
  const [a2aKind, setA2aKind] = useState<'proposal' | 'knowledge_barter' | 'reply' | 'refusal'>('knowledge_barter');
  const [a2aSubject, setA2aSubject] = useState('');
  const [a2aBody, setA2aBody] = useState('');

  const [editingAccount, setEditingAccount] = useState<EmailAccountView>();
  const [mailLabel, setMailLabel] = useState('');
  const [mailAddr, setMailAddr] = useState('');
  const [imapHost, setImapHost] = useState('');
  const [smtpHost, setSmtpHost] = useState('');
  const [allowSend, setAllowSend] = useState(false);
  const mailPassRef = useRef<HTMLInputElement>(null);

  const [sendTo, setSendTo] = useState('');
  const [sendSubject, setSendSubject] = useState('');
  const [sendBody, setSendBody] = useState('');
  const [showEmailInfo, setShowEmailInfo] = useState(false);

  const loadAll = useCallback(async (pid: string) => {
    if (!desktop || !pid) return;
    try {
      const [pRes, aRes, eRes, emRes] = await Promise.all([
        client.call<{exists: boolean; passport: PassportView | null}>('passport.get', {}, undefined, pid),
        client.call<{items: A2aMessageView[]}>('a2a.message.list', {}, undefined, pid),
        client.call<{items: EmailAccountView[]}>('email.account.list', {}, undefined, pid),
        client.call<{items: EmailMessageView[]}>('email.message.list', {}, undefined, pid),
      ]);
      if (pRes.ok) setPassport(pRes.result.exists ? pRes.result.passport : null);
      if (aRes.ok) setMessages(aRes.result.items);
      if (eRes.ok) setEmails(eRes.result.items);
      if (emRes.ok) setEmailMessages(emRes.result.items);
    } catch {
      // Optional channels panel: stay quiet if test mock does not implement UX-4 commands.
    }
  }, [client, desktop]);

  useEffect(() => {
    setEditingAccount(undefined);
    setEmails([]);
    setMailLabel('');
    setMailAddr('');
    setImapHost('');
    setSmtpHost('');
    setAllowSend(false);
    if (mailPassRef.current) mailPassRef.current.value = '';
    if (desktop && profileId) void loadAll(profileId);
  }, [desktop, profileId, loadAll]);

  useEffect(()=>{
    if(!desktop||!profileId)return;
    let active=true;
    let timer:ReturnType<typeof setTimeout>;
    async function refreshAccounts(){
      try {
        const response=await client.call<{items:EmailAccountView[]}>('email.account.list',{},undefined,profileId);
        if(active&&response.ok)setEmails(response.result.items);
      } finally {
        if(active)timer=setTimeout(()=>void refreshAccounts().catch(()=>{}),5000);
      }
    }
    timer=setTimeout(()=>void refreshAccounts().catch(()=>{}),5000);
    return()=>{active=false;clearTimeout(timer);};
  },[client,desktop,profileId]);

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
        enabled: editingAccount?.enabled ?? true,
        ...(editingAccount ? {accountId: editingAccount.id} : {}),
      };
      if (secret) payload.appPassword = secret;
      const r = await client.call('email.account.save', payload, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        if (mailPassRef.current) mailPassRef.current.value = '';
        setEditingAccount(undefined);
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

  async function sendEmail(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !sendTo.trim() || !sendSubject.trim() || !sendBody.trim()) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call<{deduplicated: boolean; message: EmailMessageView}>('email.message.send', {
        to: sendTo.trim(),
        subject: sendSubject.trim(),
        body: sendBody.trim(),
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        const st = r.result.message.deliveryStatus;
        setNotice(`${text('email.status.' + st)}${r.result.message.statusDetail ? ` — ${r.result.message.statusDetail}` : ''}`);
        if (st === 'accepted_by_service') {
          setSendSubject('');
          setSendBody('');
        }
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function pollEmail() {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call<{fetchedCount: number; newCount: number}>('email.message.poll', {
        maxMessages: 15,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setNotice(`${text('channels.emailPolled')} (${r.result.newCount} / ${r.result.fetchedCount})`);
        await loadAll(profileId);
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
      <div style={{display: 'flex', alignItems: 'center', gap: '0.35rem'}}>
        <h3 style={{margin: 0}}>{text('channels.emailTitle')}</h3>
        <button
          type="button"
          className="info-icon-btn"
          aria-label={text('email.setupInfoLabel')}
          aria-expanded={showEmailInfo}
          title={text('email.setupInfoLabel')}
          onClick={() => setShowEmailInfo(v => !v)}
        >i</button>
      </div>
      {showEmailInfo && (
        <div className="info-popover" role="note">
          <p style={{margin: '0 0 0.45rem'}}>{text('email.setupInfoIntro')}</p>
          <ul style={{margin: '0 0 0.45rem', paddingLeft: '1.1rem', display: 'grid', gap: '0.25rem'}}>
            <li>{text('email.setupInfoGmail')}</li>
            <li>{text('email.setupInfoIcloud')}</li>
            <li>{text('email.setupInfoFastmail')}</li>
            <li>{text('email.setupInfoZoho')}</li>
          </ul>
          <p style={{margin: 0}}>{text('email.setupInfoNote')}</p>
        </div>
      )}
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
          {text(editingAccount?'channels.emailSave':'channels.emailAdd')}
        </button>
        {editingAccount&&<button type="button" disabled={busy} onClick={()=>{setEditingAccount(undefined);setMailLabel('');setMailAddr('');setImapHost('');setSmtpHost('');setAllowSend(false);if(mailPassRef.current)mailPassRef.current.value='';}}>{text('channels.emailCancelEdit')}</button>}
      </form>
      {emails.length > 0 && <ul className="autonomous-compact-list">
        {emails.map(acc => <li key={acc.id} className="autonomous-card">
          <div><strong>{acc.label}</strong> · <code>{acc.address}</code> · {acc.allowSend ? 'SMTP' : 'Read-only'}</div>
          {acc.lastReceiveStatus&&<p role="status">{text(acc.lastReceiveStatus==='checked'?'channels.emailChecked':'channels.emailCheckFailed')}
            {acc.lastReceiveAt&&<> · {new Date(acc.lastReceiveAt).toLocaleString(locale)}</>}
            {acc.lastReceiveError&&<> · {text('error.'+acc.lastReceiveError.toLowerCase())}</>}
          </p>}
          <div className="actions-row">
            <button type="button" disabled={busy} onClick={()=>{
              setEditingAccount(acc);setMailLabel(acc.label);setMailAddr(acc.address);
              setImapHost(acc.imapHost);setSmtpHost(acc.smtpHost);setAllowSend(acc.allowSend);
              if(mailPassRef.current)mailPassRef.current.value='';
            }}>{text('channels.emailEdit')}</button>
            <button type="button" disabled={busy} onClick={() => void deleteEmail(acc.id)}>{text('communitySocial.remove')}</button>
          </div>
        </li>)}
      </ul>}
      {emails.length > 0 && (
        <div style={{marginTop: '1rem'}}>
          <div className="actions-row" style={{marginBottom: '0.5rem'}}>
            <button type="button" disabled={busy} onClick={() => void pollEmail()}>
              {text('channels.emailPollBtn')}
            </button>
          </div>
          {emails.some(a => a.allowSend && a.enabled) && (
            <form onSubmit={e => void sendEmail(e)} className="compact-form">
              <div className="grid-two">
                <label>{text('channels.emailSendTo')}
                  <input type="email" value={sendTo} onChange={e => setSendTo(e.target.value)} placeholder="contact@example.com" required />
                </label>
                <label>{text('channels.emailSendSubject')}
                  <input value={sendSubject} onChange={e => setSendSubject(e.target.value)} maxLength={200} required />
                </label>
              </div>
              <label>{text('channels.emailSendBody')}
                <textarea rows={2} value={sendBody} onChange={e => setSendBody(e.target.value)} maxLength={8000} required />
              </label>
              <button type="submit" disabled={busy || !sendTo.trim() || !sendSubject.trim() || !sendBody.trim()}>
                {text('channels.emailSendBtn')}
              </button>
            </form>
          )}
          {emailMessages.length > 0 && (
            <ul className="autonomous-compact-list" style={{marginTop: '0.75rem'}}>
              {emailMessages.map(m => (
                <li key={m.id} className="autonomous-card">
                  <div>
                    <strong>{m.direction === 'outbound' ? `→ ${m.peerAddress}` : `← ${m.peerAddress}`}</strong>{' '}
                    · <span className="pill">{text('email.status.' + m.deliveryStatus)}</span>
                  </div>
                  <div><strong>{m.subject}</strong></div>
                  <div className="muted">{m.body}</div>
                  {m.statusDetail && <div className="muted" style={{fontSize: '0.82rem'}}>{m.statusDetail}</div>}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  </section>;
}
