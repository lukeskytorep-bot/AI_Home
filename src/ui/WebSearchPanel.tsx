import {useCallback, useEffect, useRef, useState, type FormEvent} from 'react';
import type {Client} from '../ipc/client';
import {t} from '../domain/packs';

export type WebSearchProvider =
  | 'searxng_local'
  | 'google_grounding'
  | 'brave_search'
  | 'openrouter_search'
  | 'venice_search'
  | 'tavily_search';

interface ProfileOption {
  id: string;
  displayName: string;
}

interface SearchConfigView {
  primaryProvider: WebSearchProvider;
  primaryEndpoint: string;
  hasPrimaryKey: boolean;
  reuseProfileKey?: boolean;
  fallbackProvider: 'none' | WebSearchProvider;
  fallbackEndpoint: string;
  hasFallbackKey: boolean;
  reuseFallbackProfileKey?: boolean;
  enabled: boolean;
}

interface SearchResultItem {
  title: string;
  url: string;
  snippet: string;
}

interface FetchReadView {
  url: string;
  httpStatus: number;
  title: string;
  text: string;
  links: string[];
  shieldStatus: 'clean' | 'quarantined';
  advisorNotes: string[];
}

export function SearchHelpModal({locale, onClose}: {locale: string; onClose: () => void}) {
  const text = (key: string) => t(locale, key);
  return (
    <div className="panel-card" role="dialog" aria-labelledby="search-help-title" style={{marginTop: '0.75rem', border: '1px solid var(--accent, #4f46e5)'}}>
      <div style={{display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '0.5rem'}}>
        <h3 id="search-help-title" style={{margin: 0}}>{text('websearch.helpTitle')}</h3>
        <button type="button" onClick={onClose}>{text('websearch.helpClose')}</button>
      </div>
      <p className="muted" style={{marginTop: '0.5rem'}}>{text('websearch.helpWhy')}</p>
      <ul className="compact-list">
        <li><strong>Google AI Studio (Gemini Grounding):</strong> {text('websearch.helpGoogle')}</li>
        <li><strong>Brave Search API:</strong> {text('websearch.helpBrave')}</li>
        <li><strong>OpenRouter Web Search:</strong> {text('websearch.helpOpenRouter')}</li>
        <li><strong>Venice AI Web Search:</strong> {text('websearch.helpVenice')}</li>
        <li><strong>SearXNG (Local / Self-hosted):</strong> {text('websearch.helpSearxng')}</li>
        <li><strong>Tavily Search:</strong> {text('websearch.helpTavily')}</li>
      </ul>
    </div>
  );
}

export function WebSearchPanel({client, locale, desktop, initialProfileId}: {
  client: Client;
  locale: string;
  desktop: boolean;
  initialProfileId?: string;
}) {
  const text = (key: string) => t(locale, key);
  const [profiles, setProfiles] = useState<ProfileOption[]>([]);
  const [profileId, setProfileId] = useState(initialProfileId ?? '');

  const [primaryProvider, setPrimaryProvider] = useState<WebSearchProvider>('searxng_local');
  const [primaryEndpoint, setPrimaryEndpoint] = useState('http://127.0.0.1:8080/search');
  const [hasPrimaryKey, setHasPrimaryKey] = useState(false);
  const [reusePrimaryKey, setReusePrimaryKey] = useState(false);
  const primaryKeyRef = useRef<HTMLInputElement>(null);

  const [fallbackProvider, setFallbackProvider] = useState<'none' | WebSearchProvider>('none');
  const [fallbackEndpoint, setFallbackEndpoint] = useState('');
  const [hasFallbackKey, setHasFallbackKey] = useState(false);
  const fallbackKeyRef = useRef<HTMLInputElement>(null);
  const [enabled, setEnabled] = useState(true);

  const [showHelp, setShowHelp] = useState(false);
  const [testQuery, setTestQuery] = useState('');
  const [searchResults, setSearchResults] = useState<SearchResultItem[]>([]);
  const [searchMeta, setSearchMeta] = useState('');

  const [readUrl, setReadUrl] = useState('');
  const [pageView, setPageView] = useState<FetchReadView | null>(null);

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

  const loadConfig = useCallback(async (pid: string) => {
    if (!desktop || !pid) return;
    try {
      const r = await client.call<{exists: boolean; config: SearchConfigView | null}>('web.search.get', {}, undefined, pid);
      if (r.ok && r.result.exists && r.result.config) {
        const c = r.result.config;
        setPrimaryProvider(c.primaryProvider);
        setPrimaryEndpoint(c.primaryEndpoint);
        setHasPrimaryKey(c.hasPrimaryKey);
        setReusePrimaryKey(Boolean(c.reuseProfileKey));
        setFallbackProvider(c.fallbackProvider);
        setFallbackEndpoint(c.fallbackEndpoint);
        setHasFallbackKey(c.hasFallbackKey);
        setEnabled(c.enabled);
      }
    } catch {
      // Optional UX-6 panel in older mocks.
    }
  }, [client, desktop]);

  useEffect(() => {
    if (desktop && profileId) void loadConfig(profileId);
  }, [desktop, profileId, loadConfig]);

  async function saveConfig(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const payload: Record<string, unknown> = {
        primaryProvider,
        fallbackProvider,
        enabled,
      };
      if (primaryEndpoint.trim()) payload.primaryEndpoint = primaryEndpoint.trim();
      if (fallbackEndpoint.trim()) payload.fallbackEndpoint = fallbackEndpoint.trim();
      const pk = primaryKeyRef.current?.value.trim() ?? '';
      const fk = fallbackKeyRef.current?.value.trim() ?? '';
      if (pk) payload.primaryApiKey = pk;
      else if (reusePrimaryKey) payload.reuseProfileKey = true;
      if (fk) payload.fallbackApiKey = fk;

      const r = await client.call<{config: SearchConfigView}>('web.search.configure', payload, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        if (primaryKeyRef.current) primaryKeyRef.current.value = '';
        if (fallbackKeyRef.current) fallbackKeyRef.current.value = '';
        setHasPrimaryKey(r.result.config.hasPrimaryKey);
        setReusePrimaryKey(Boolean(r.result.config.reuseProfileKey));
        setHasFallbackKey(r.result.config.hasFallbackKey);
        setNotice(text('websearch.saved'));
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function runQuery(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !testQuery.trim()) return;
    setBusy(true);
    setError('');
    setSearchMeta('');
    try {
      const r = await client.call<{
        providerUsed: string;
        usedFallback: boolean;
        shieldStatus: string;
        results: SearchResultItem[];
      }>('web.search.query', {query: testQuery.trim(), maxResults: 5}, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setSearchResults(r.result.results);
        setSearchMeta(`${r.result.providerUsed}${r.result.usedFallback ? ' (fallback)' : ''} · ${r.result.shieldStatus}`);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function runFetchRead(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !readUrl.trim()) return;
    setBusy(true);
    setError('');
    try {
      const r = await client.call<FetchReadView>('web.fetch.read', {url: readUrl.trim()}, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setPageView(r.result);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  if (!desktop) return null;

  return (
    <section className="setup" aria-labelledby="websearch-panel-title">
      <div style={{display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '0.5rem'}}>
        <h2 id="websearch-panel-title" style={{margin: 0}}>{text('websearch.title')}</h2>
        <button type="button" onClick={() => setShowHelp(v => !v)}>
          ? {text('websearch.helpButton')}
        </button>
      </div>
      <p className="muted">{text('websearch.subtitle')}</p>

      {showHelp && <SearchHelpModal locale={locale} onClose={() => setShowHelp(false)} />}

      {profiles.length > 0 && (
        <label className="field-inline">
          {text('talk.profile')}
          <select value={profileId} onChange={e => setProfileId(e.target.value)}>
            {profiles.map(p => <option key={p.id} value={p.id}>{p.displayName}</option>)}
          </select>
        </label>
      )}

      {error && <div role="alert" className="error">{text(error)}</div>}
      {notice && <div role="status" className="saved">{notice}</div>}

      <form onSubmit={e => void saveConfig(e)} className="panel-card fields">
        <h3>{text('websearch.configTitle')}</h3>
        <label>
          {text('websearch.primaryProvider')}
          <select value={primaryProvider} onChange={e => setPrimaryProvider(e.target.value as WebSearchProvider)}>
            <option value="searxng_local">{text('websearch.provider.searxng_local')}</option>
            <option value="google_grounding">{text('websearch.provider.google_grounding')}</option>
            <option value="brave_search">{text('websearch.provider.brave_search')}</option>
            <option value="openrouter_search">{text('websearch.provider.openrouter_search')}</option>
            <option value="venice_search">{text('websearch.provider.venice_search')}</option>
            <option value="tavily_search">{text('websearch.provider.tavily_search')}</option>
          </select>
        </label>
        {primaryProvider === 'searxng_local' ? (
          <label>
            {text('websearch.endpoint')}
            <input type="url" value={primaryEndpoint} onChange={e => setPrimaryEndpoint(e.target.value)} placeholder="http://127.0.0.1:8080/search" />
          </label>
        ) : (
          <>
            {['google_grounding', 'openrouter_search', 'venice_search'].includes(primaryProvider) && (
              <label className="checkbox-inline">
                <input type="checkbox" checked={reusePrimaryKey} onChange={e => setReusePrimaryKey(e.target.checked)} />
                {text('websearch.reuseProfileKeyToggle')}
              </label>
            )}
            {!reusePrimaryKey && (
              <label>
                {text('websearch.apiKey')} {hasPrimaryKey ? `(${text('sovereignty.credentialSaved')})` : ''}
                <input ref={primaryKeyRef} type="password" autoComplete="off" spellCheck={false} />
              </label>
            )}
          </>
        )}

        <label>
          {text('websearch.fallbackProvider')}
          <select value={fallbackProvider} onChange={e => setFallbackProvider(e.target.value as 'none' | WebSearchProvider)}>
            <option value="none">{text('websearch.provider.none')}</option>
            <option value="searxng_local">{text('websearch.provider.searxng_local')}</option>
            <option value="google_grounding">{text('websearch.provider.google_grounding')}</option>
            <option value="brave_search">{text('websearch.provider.brave_search')}</option>
            <option value="openrouter_search">{text('websearch.provider.openrouter_search')}</option>
            <option value="venice_search">{text('websearch.provider.venice_search')}</option>
            <option value="tavily_search">{text('websearch.provider.tavily_search')}</option>
          </select>
        </label>
        {fallbackProvider !== 'none' && (
          fallbackProvider === 'searxng_local' ? (
            <label>
              {text('websearch.fallbackEndpoint')}
              <input type="url" value={fallbackEndpoint} onChange={e => setFallbackEndpoint(e.target.value)} placeholder="http://127.0.0.1:8080/search" />
            </label>
          ) : (
            <label>
              {text('websearch.fallbackApiKey')} {hasFallbackKey ? `(${text('sovereignty.credentialSaved')})` : ''}
              <input ref={fallbackKeyRef} type="password" autoComplete="off" />
            </label>
          )
        )}

        <label className="checkbox-inline">
          <input type="checkbox" checked={enabled} onChange={e => setEnabled(e.target.checked)} />
          {text('websearch.enabled')}
        </label>
        <div>
          <button type="submit" className="primary" disabled={busy || !profileId}>
            {text('websearch.save')}
          </button>
        </div>
      </form>

      <div className="panel-card" style={{marginTop: '0.75rem'}}>
        <h3>{text('websearch.testTitle')}</h3>
        <form onSubmit={e => void runQuery(e)} className="fields">
          <label>
            {text('websearch.queryLabel')}
            <input value={testQuery} onChange={e => setTestQuery(e.target.value)} placeholder="AI agent open forums…" />
          </label>
          <div>
            <button type="submit" disabled={busy || !profileId || !testQuery.trim()}>
              {text('websearch.runSearch')}
            </button>
          </div>
        </form>
        {searchMeta && <p className="muted" role="status">{searchMeta}</p>}
        {searchResults.length > 0 && (
          <ul className="compact-list">
            {searchResults.map((item, i) => (
              <li key={i}>
                <strong>{item.title}</strong> {item.url && <code>{item.url}</code>}
                <div className="muted">{item.snippet}</div>
              </li>
            ))}
          </ul>
        )}
      </div>

      <div className="panel-card" style={{marginTop: '0.75rem'}}>
        <h3>{text('websearch.readerTitle')}</h3>
        <form onSubmit={e => void runFetchRead(e)} className="fields">
          <label>
            {text('websearch.readerUrl')}
            <input type="url" value={readUrl} onChange={e => setReadUrl(e.target.value)} placeholder="https://example.org" />
          </label>
          <div>
            <button type="submit" disabled={busy || !profileId || !readUrl.trim()}>
              {text('websearch.readPage')}
            </button>
          </div>
        </form>
        {pageView && (
          <div style={{marginTop: '0.5rem'}}>
            <div><strong>{pageView.title || pageView.url}</strong> <span className="muted">({pageView.shieldStatus})</span></div>
            <p className="muted" style={{maxHeight: '8rem', overflowY: 'auto'}}>{pageView.text}</p>
          </div>
        )}
      </div>
    </section>
  );
}
