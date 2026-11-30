import {useEffect, useRef, useState, type FormEvent} from 'react';
import {t} from '../domain/packs';
import type {Client} from '../ipc/client';
import {firstConversation, readSetupDraft, providers, setupStorageKey,
  type Model, type SetupDraft, type SetupStep, type WorkspaceSelection} from './firstConversation';
import {SearchHelpModal, type WebSearchProvider} from './WebSearchPanel';

export function FirstConversation({client, locale, initial, onOpen, onCancel, onResetDraft}: {
  client: Client;
  locale: string;
  initial?: SetupDraft;
  onOpen: (selection: WorkspaceSelection, startedAutonomously?: boolean) => void;
  onCancel?: () => void;
  onResetDraft?: () => void;
}) {
  const text = (key: string) => t(locale, key);
  const saved = useRef(initial);
  const task = useRef<AbortController | undefined>(undefined);
  const [name, setName] = useState(initial?.name ?? '');
  const [provider, setProvider] = useState(initial?.provider ?? 'openrouter');
  const [endpoint, setEndpoint] = useState(initial?.endpoint ?? '');
  const [models, setModels] = useState<Model[]>();
  const [modelFilter, setModelFilter] = useState('');
  const [model, setModel] = useState('');
  const [step, setStep] = useState<SetupStep>();
  const [error, setError] = useState('');
  const [failedStep, setFailedStep] = useState<SetupStep>();
  const [started, setStarted] = useState(() => Boolean(initial && readSetupDraft()?.id === initial.id));
  const [checkedEndpoint, setCheckedEndpoint] = useState(initial?.endpoint ?? '');
  const password = useRef<HTMLInputElement>(null);

  // UX-6 / UX-9: Web search (Primary + Fallback with automatic key reuse & masked inputs),
  // Advisor toggle, human name, optional D/W/M energy budget, and Autonomous Home Director start.
  const defaultSearchForProvider = (prov: string, ep: string): WebSearchProvider => {
    if (prov === 'google') return 'google_grounding';
    if (prov === 'openrouter') return 'openrouter_search';
    if (prov === 'custom_openai' && ep.toLowerCase().includes('venice')) return 'venice_search';
    return 'searxng_local';
  };
  const [primarySearchProvider, setPrimarySearchProvider] = useState<WebSearchProvider>(
    (initial?.primarySearchProvider as WebSearchProvider) ?? 'searxng_local',
  );
  const [searchTouched, setSearchTouched] = useState(Boolean(initial?.primarySearchProvider));
  const [primarySearchKey, setPrimarySearchKey] = useState('');
  const [fallbackSearchProvider, setFallbackSearchProvider] = useState<'none' | WebSearchProvider>(
    (initial?.fallbackSearchProvider as 'none' | WebSearchProvider) ?? 'none',
  );
  const [fallbackSearchKey, setFallbackSearchKey] = useState('');
  const [showSearchHelp, setShowSearchHelp] = useState(false);

  const [startAutonomously, setStartAutonomously] = useState(initial?.startAutonomously ?? false);
  const [preferredIntervalMinutes, setPreferredIntervalMinutes] = useState(String(initial?.preferredIntervalMinutes ?? 45));

  const [humanName, setHumanName] = useState(initial?.humanName ?? '');
  const [advisorEnabled, setAdvisorEnabled] = useState(initial?.advisorEnabled ?? true);
  const [dailyTokenLimit, setDailyTokenLimit] = useState(String(initial?.dailyTokenLimit ?? 0));
  const [weeklyTokenLimit, setWeeklyTokenLimit] = useState(String(initial?.weeklyTokenLimit ?? 0));
  const [monthlyTokenLimit, setMonthlyTokenLimit] = useState(String(initial?.monthlyTokenLimit ?? 0));
  const [dailyUsdCentsLimit, setDailyUsdCentsLimit] = useState(String(initial?.dailyUsdCentsLimit ?? 0));
  const [weeklyUsdCentsLimit, setWeeklyUsdCentsLimit] = useState(String(initial?.weeklyUsdCentsLimit ?? 0));
  const [monthlyUsdCentsLimit, setMonthlyUsdCentsLimit] = useState(String(initial?.monthlyUsdCentsLimit ?? 0));

  useEffect(() => () => {
    task.current?.abort();
    task.current = undefined;
    if (password.current) password.current.value = '';
  }, [client]);

  const filteredModels = models
    ? models.filter(m => {
        const q = modelFilter.trim().toLowerCase();
        return !q || m.label.toLowerCase().includes(q) || m.id.toLowerCase().includes(q);
      })
    : undefined;

  const canReusePrimaryKey =
    (provider === 'google' && primarySearchProvider === 'google_grounding') ||
    (provider === 'openrouter' && primarySearchProvider === 'openrouter_search') ||
    (provider === 'custom_openai' && endpoint.toLowerCase().includes('venice') && primarySearchProvider === 'venice_search');

  const canReuseFallbackKey =
    (provider === 'google' && fallbackSearchProvider === 'google_grounding') ||
    (provider === 'openrouter' && fallbackSearchProvider === 'openrouter_search') ||
    (provider === 'custom_openai' && endpoint.toLowerCase().includes('venice') && fallbackSearchProvider === 'venice_search');

  const primarySearchNeedsKey = primarySearchProvider !== 'searxng_local';
  const primarySearchReady = !primarySearchNeedsKey || canReusePrimaryKey || Boolean(primarySearchKey.trim());

  async function discardDraft() {
    if (task.current) return;
    setError('');
    const targetId = saved.current?.profileId ?? initial?.profileId;
    if (targetId) {
      try {
        const snap = await client.call<{profile: {revision: number; status: string}}>('profile.snapshot', {}, undefined, targetId);
        if (snap.ok && snap.result.profile.status === 'draft') {
          await client.call('profile.archive', {}, snap.result.profile.revision, targetId);
        }
      } catch {
        // If archiving fails, still clear local UI draft so the user is never trapped.
      }
    }
    localStorage.removeItem(setupStorageKey);
    if (password.current) password.current.value = '';
    saved.current = undefined;
    setStarted(false);
    setName('');
    setProvider('openrouter');
    setEndpoint('');
    setModels(undefined);
    setModel('');
    setModelFilter('');
    setFailedStep(undefined);
    onResetDraft?.();
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (task.current || !name.trim() || !primarySearchReady || (models && !model)) return;
    setError('');
    setFailedStep(undefined);
    if (new TextEncoder().encode(name.trim()).length > 256) {
      setError('onboarding.nameLength');
      return;
    }
    let currentStep: SetupStep | undefined;
    let url = '';
    if (provider === 'custom_openai') {
      try {
        if (/[\u0000-\u001f\u007f]/.test(endpoint)) throw Error();
        const raw = endpoint.trim();
        const parsed = new URL(raw);
        const localHttp = parsed.protocol === 'http:' &&
          ['localhost', '127.0.0.1', '[::1]'].includes(parsed.hostname);
        if ((parsed.protocol !== 'https:' && !localHttp) || parsed.username ||
            parsed.password || parsed.search || parsed.hash ||
            parsed.href.includes('?') || parsed.href.includes('#') || parsed.port === '0') throw Error();
        url = parsed.href.replace(/\/+$/, '');
      } catch {
        setError('onboarding.endpointError');
        return;
      }
    }
    const secret = password.current?.value ?? '';
    if ((!started && !initial?.existingConnectionId) && !secret) {
      setError('onboarding.keyRequired');
      return;
    }
    const controller = new AbortController();
    task.current = controller;
    const saveDraft = (draft: SetupDraft) => {
      localStorage.setItem(setupStorageKey, JSON.stringify(draft));
      saved.current = draft;
      setStarted(true);
    };
    try {
      const baseDraft = saved.current ? {...saved.current, provider, endpoint: url} : {
        id: crypto.randomUUID(),
        name: name.trim(),
        provider,
        endpoint: url,
        language: locale === 'pl' ? 'pl' as const : 'en' as const,
      };
      const draft: SetupDraft = {
        ...baseDraft,
        humanName: humanName.trim() || undefined,
        advisorEnabled,
        primarySearchProvider: searchTouched ? primarySearchProvider : undefined,
        reusePrimarySearchKey: searchTouched && canReusePrimaryKey && !primarySearchKey.trim() ? true : undefined,
        fallbackSearchProvider,
        reuseFallbackSearchKey: canReuseFallbackKey && !fallbackSearchKey.trim() ? true : undefined,
        startAutonomously: startAutonomously || undefined,
        preferredIntervalMinutes: startAutonomously ? (Number.parseInt(preferredIntervalMinutes, 10) || 45) : undefined,
        dailyTokenLimit: Number.parseInt(dailyTokenLimit, 10) || 0,
        weeklyTokenLimit: Number.parseInt(weeklyTokenLimit, 10) || 0,
        monthlyTokenLimit: Number.parseInt(monthlyTokenLimit, 10) || 0,
        dailyUsdCentsLimit: Number.parseInt(dailyUsdCentsLimit, 10) || 0,
        weeklyUsdCentsLimit: Number.parseInt(weeklyUsdCentsLimit, 10) || 0,
        monthlyUsdCentsLimit: Number.parseInt(monthlyUsdCentsLimit, 10) || 0,
      };
      saveDraft(draft);
      const result = await firstConversation(
        client,
        draft,
        secret,
        model,
        next => {
          currentStep = next;
          setStep(next);
        },
        saveDraft,
        controller.signal,
        {
          primaryKey: primarySearchKey.trim() || undefined,
          fallbackKey: fallbackSearchKey.trim() || undefined,
        },
      );
      if (password.current) password.current.value = '';
      setPrimarySearchKey('');
      setFallbackSearchKey('');
      setCheckedEndpoint(url);
      if ('models' in result) {
        setModels(result.models);
        setModelFilter('');
        setModel('');
      } else {
        localStorage.removeItem(setupStorageKey);
        onOpen(result.selection, startAutonomously);
      }
    } catch (e) {
      if (!controller.signal.aborted) {
        const message = e instanceof Error ? e.message : '';
        setFailedStep(currentStep);
        setError(/^(error|onboarding)\.[a-zA-Z_]+$/.test(message) ? message : 'error.transport');
      }
    } finally {
      if (task.current === controller) {
        task.current = undefined;
        if (!controller.signal.aborted) setStep(undefined);
      }
    }
  }

  const activeStep = models ? 2 : 1;

  return <section className="setup first-conversation" aria-labelledby="first-conversation-title">
    <ol className="wizard-steps" aria-label="Setup steps">
      <li className={activeStep === 1 ? 'active' : 'done'}>{text('onboarding.step1')}</li>
      <li className={activeStep === 2 ? 'active' : undefined}>{text('onboarding.step2')}</li>
      <li>{text('onboarding.step3')}</li>
    </ol>
    <h1 id="first-conversation-title">{text('onboarding.title')}</h1>
    <p className="muted">{text('onboarding.body')}</p>
    {showSearchHelp && <SearchHelpModal locale={locale} onClose={() => setShowSearchHelp(false)} />}
    <form onSubmit={event => void submit(event)}>
      <fieldset disabled={Boolean(step)}>
        <label>{text('onboarding.name')}
          <input value={name} maxLength={256} required readOnly={started||Boolean(initial?.profileId)}
            onChange={e => setName(e.target.value)} />
        </label>
        <p className="muted field-hint">{text('onboarding.nameCanChangeHint')}</p>
        <label>{text('config.provider')}
          <select value={provider} disabled={started||Boolean(initial?.existingConnectionId)} onChange={e => {
            const nextProv = e.target.value;
            setProvider(nextProv);
            if (!searchTouched) {
              const autoSearch = defaultSearchForProvider(nextProv, endpoint);
              setPrimarySearchProvider(autoSearch);
              if (autoSearch !== 'searxng_local') setSearchTouched(true);
            }
            if (password.current) password.current.value = '';
          }}>
            {Object.entries(providers).map(([id, p]) => <option key={id} value={id}>{p.label}</option>)}
          </select>
        </label>
        {provider === 'custom_openai' && <label>{text('config.endpoint')}
          <input type="url" value={endpoint} maxLength={1024} required readOnly={Boolean(initial?.existingConnectionId)}
            placeholder="https://…/v1" onChange={e => {
              const nextEp = e.target.value;
              setEndpoint(nextEp);
              if (!searchTouched) {
                setPrimarySearchProvider(defaultSearchForProvider(provider, nextEp));
              }
              setModels(undefined);
              setModel('');
            }} />
        </label>}
        {!models && <>
          <label>{text('config.key')}
            <input ref={password} type="password" autoComplete="off" spellCheck={false} maxLength={8192} required={(!started&&!initial?.existingConnectionId)||(Boolean(checkedEndpoint)&&endpoint.replace(/\/+$/,'')!==checkedEndpoint)} />
          </label>
          <p className="muted field-hint">{text('onboarding.keyHint')}</p>
        </>}

        {!models && (
          <div className="panel-card" style={{marginTop: '0.75rem'}}>
            <div style={{display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '0.5rem'}}>
              <strong>{text('websearch.onboardingTitle')}</strong>
              <button type="button" onClick={() => setShowSearchHelp(v => !v)}>
                ? {text('websearch.helpButton')}
              </button>
            </div>
            <p className="muted field-hint">{text('websearch.onboardingHint')}</p>
            <label>
              {text('websearch.primaryProvider')}
              <select value={primarySearchProvider} onChange={e => {
                setSearchTouched(true);
                setPrimarySearchProvider(e.target.value as WebSearchProvider);
              }}>
                <option value="searxng_local">{text('websearch.provider.searxng_local')}</option>
                <option value="google_grounding">{text('websearch.provider.google_grounding')}</option>
                <option value="brave_search">{text('websearch.provider.brave_search')}</option>
                <option value="openrouter_search">{text('websearch.provider.openrouter_search')}</option>
                <option value="venice_search">{text('websearch.provider.venice_search')}</option>
                <option value="tavily_search">{text('websearch.provider.tavily_search')}</option>
              </select>
            </label>
            {primarySearchNeedsKey && (
              canReusePrimaryKey ? (
                <p className="muted field-hint" style={{marginTop: '0.35rem'}}>
                  ✓ {text('websearch.sameKeyAutoHint')}
                </p>
              ) : (
                <label>
                  {text('websearch.apiKey')}
                  <input
                    data-search-key="primary"
                    type="password"
                    autoComplete="off"
                    spellCheck={false}
                    value={primarySearchKey}
                    onChange={e => setPrimarySearchKey(e.target.value)}
                    placeholder="••••••••"
                  />
                </label>
              )
            )}

            <div style={{marginTop: '0.65rem', paddingTop: '0.5rem', borderTop: '1px solid var(--border, rgba(128,128,128,0.2))'}}>
              <label className="checkbox-inline">
                <input
                  type="checkbox"
                  checked={startAutonomously}
                  onChange={e => setStartAutonomously(e.target.checked)}
                />
                <strong>{text('onboarding.startAutonomouslyLabel')}</strong>
              </label>
              <p className="muted field-hint">{text('onboarding.startAutonomouslyHint')}</p>
              {startAutonomously && (
                <label style={{marginTop: '0.35rem'}}>
                  {text('onboarding.pulseIntervalLabel')}
                  <select value={preferredIntervalMinutes} onChange={e => setPreferredIntervalMinutes(e.target.value)}>
                    <option value="15">15 min</option>
                    <option value="30">30 min</option>
                    <option value="45">45 min</option>
                    <option value="60">60 min</option>
                    <option value="180">3 h</option>
                  </select>
                </label>
              )}
            </div>

            <details style={{marginTop: '0.5rem'}}>
              <summary className="muted" style={{cursor: 'pointer'}}>{text('onboarding.advancedTitle')}</summary>
              <div className="fields" style={{marginTop: '0.5rem'}}>
                <label>
                  {text('budget.humanName')}
                  <input type="text" value={humanName} maxLength={128} onChange={e => setHumanName(e.target.value)} />
                </label>
                <label className="checkbox-inline">
                  <input type="checkbox" checked={advisorEnabled} onChange={e => setAdvisorEnabled(e.target.checked)} />
                  {text('budget.advisorToggle')}
                </label>
                <label>
                  {text('websearch.fallbackProvider')}
                  <select value={fallbackSearchProvider} onChange={e => setFallbackSearchProvider(e.target.value as 'none' | WebSearchProvider)}>
                    <option value="none">{text('websearch.provider.none')}</option>
                    <option value="searxng_local">{text('websearch.provider.searxng_local')}</option>
                    <option value="google_grounding">{text('websearch.provider.google_grounding')}</option>
                    <option value="brave_search">{text('websearch.provider.brave_search')}</option>
                    <option value="openrouter_search">{text('websearch.provider.openrouter_search')}</option>
                    <option value="venice_search">{text('websearch.provider.venice_search')}</option>
                    <option value="tavily_search">{text('websearch.provider.tavily_search')}</option>
                  </select>
                </label>
                {fallbackSearchProvider !== 'none' && fallbackSearchProvider !== 'searxng_local' && (
                  canReuseFallbackKey ? (
                    <p className="muted field-hint">✓ {text('websearch.sameKeyAutoHint')}</p>
                  ) : (
                    <label>
                      {text('websearch.fallbackApiKey')}
                      <input
                        data-search-key="fallback"
                        type="password"
                        autoComplete="off"
                        spellCheck={false}
                        value={fallbackSearchKey}
                        onChange={e => setFallbackSearchKey(e.target.value)}
                        placeholder="••••••••"
                      />
                    </label>
                  )
                )}
                <label>
                  {text('budget.dailyTokens')}
                  <input type="number" min={0} value={dailyTokenLimit} onChange={e => setDailyTokenLimit(e.target.value)} />
                </label>
                <label>
                  {text('budget.weeklyTokens')}
                  <input type="number" min={0} value={weeklyTokenLimit} onChange={e => setWeeklyTokenLimit(e.target.value)} />
                </label>
                <label>
                  {text('budget.monthlyTokens')}
                  <input type="number" min={0} value={monthlyTokenLimit} onChange={e => setMonthlyTokenLimit(e.target.value)} />
                </label>
                <label>
                  {text('budget.dailyUsdCents')}
                  <input type="number" min={0} value={dailyUsdCentsLimit} onChange={e => setDailyUsdCentsLimit(e.target.value)} />
                </label>
                <label>
                  {text('budget.weeklyUsdCents')}
                  <input type="number" min={0} value={weeklyUsdCentsLimit} onChange={e => setWeeklyUsdCentsLimit(e.target.value)} />
                </label>
                <label>
                  {text('budget.monthlyUsdCents')}
                  <input type="number" min={0} value={monthlyUsdCentsLimit} onChange={e => setMonthlyUsdCentsLimit(e.target.value)} />
                </label>
              </div>
            </details>
          </div>
        )}

        {models && <>
          <p role="status" className="autonomous-status-banner">{text('onboarding.modelsLoaded')}</p>
          {models.length > 5 && <label>{text('onboarding.filterModels')}
            <input type="search" value={modelFilter} onChange={e => {
              const nextFilter = e.target.value;
              setModelFilter(nextFilter);
              const q = nextFilter.trim().toLowerCase();
              if (model && q && !models.some(m => m.id === model && (m.label.toLowerCase().includes(q) || m.id.toLowerCase().includes(q)))) {
                setModel('');
              }
            }} placeholder="gpt-4o, claude, gemini…" />
          </label>}
          <label>{text('onboarding.chooseModel')}
            <select value={model} onChange={e => setModel(e.target.value)} required>
              <option value="">{text('config.choose')}</option>
              {(filteredModels ?? models).map(m => <option key={m.id} value={m.id}>{m.label} ({m.id})</option>)}
            </select>
          </label>
        </>}
        <div className="first-conversation-actions">
          <button className="primary" disabled={!name.trim() || !primarySearchReady || Boolean(models && !model)}>{text('onboarding.start')}</button>
          {(started || Boolean(initial?.profileId)) && <button type="button" onClick={() => void discardDraft()}>{text('onboarding.resetDraft')}</button>}
          {onCancel && <button type="button" onClick={() => { localStorage.removeItem(setupStorageKey); onCancel(); }}>{text('onboarding.cancel')}</button>}
        </div>
      </fieldset>
    </form>
    {step && !error && <p role="status">{text('onboarding.' + step)}</p>}
    {error && <p role="alert" className="error">{failedStep ? text('onboarding.' + failedStep) + ' · ' : ''}{text(error)}</p>}
  </section>;
}
