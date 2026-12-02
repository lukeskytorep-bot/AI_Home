import {useEffect, useRef, useState, type FormEvent} from 'react';
import {t} from '../domain/packs';
import type {Client} from '../ipc/client';
import {
  firstConversation,
  readSetupDraft,
  setupStorageKey,
  sortedProviderEntries,
  sortModelsAlphabetically,
  type Model,
  type SetupDraft,
  type SetupStep,
  type WorkspaceSelection,
} from './firstConversation';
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
  const [page, setPage] = useState<1 | 2>(1);

  // Page 1 — Create Home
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

  // Mandatory Advisor (separate model; shares connection & key when same provider)
  const [advisorProvider, setAdvisorProvider] = useState(initial?.advisorProvider ?? (initial?.provider ?? 'openrouter'));
  const [advisorEndpoint, setAdvisorEndpoint] = useState(initial?.advisorEndpoint ?? '');
  const [advisorApiKey, setAdvisorApiKey] = useState('');
  const [advisorModel, setAdvisorModel] = useState(initial?.advisorModel ?? '');

  // Web search (keeps existing working integration + key reuse)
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
  const [showAdvisorInfo, setShowAdvisorInfo] = useState(false);
  const [showEmailInfo, setShowEmailInfo] = useState(false);

  const [preferredIntervalMinutes, setPreferredIntervalMinutes] = useState(String(initial?.preferredIntervalMinutes ?? 45));
  const [humanName, setHumanName] = useState(initial?.humanName ?? '');
  const [dailyTokenLimit, setDailyTokenLimit] = useState(String(initial?.dailyTokenLimit ?? 0));
  const [weeklyTokenLimit, setWeeklyTokenLimit] = useState(String(initial?.weeklyTokenLimit ?? 0));
  const [monthlyTokenLimit, setMonthlyTokenLimit] = useState(String(initial?.monthlyTokenLimit ?? 0));

  // Page 2 — Outside contact (saved without blocking transport test)
  const [contactChannel, setContactChannel] = useState<'email'>(initial?.contactChannel ?? 'email');
  const [contactSenderEmail, setContactSenderEmail] = useState(initial?.contactSenderEmail ?? '');
  const [contactRecipientEmail, setContactRecipientEmail] = useState(initial?.contactRecipientEmail ?? '');
  const [contactPassword, setContactPassword] = useState('');
  const [contactSmtpHost, setContactSmtpHost] = useState(initial?.contactSmtpHost ?? '');
  const [contactImapHost, setContactImapHost] = useState(initial?.contactImapHost ?? '');

  useEffect(() => () => {
    task.current?.abort();
    task.current = undefined;
    if (password.current) password.current.value = '';
  }, [client]);

  const providerList = sortedProviderEntries();
  const sortedModels = models ? sortModelsAlphabetically(models) : undefined;
  const filteredModels = sortedModels
    ? sortedModels.filter(m => {
        const q = modelFilter.trim().toLowerCase();
        return !q || m.label.toLowerCase().includes(q) || m.id.toLowerCase().includes(q);
      })
    : undefined;

  const advisorSameProvider = advisorProvider === provider;
  const advisorModelOptions = advisorSameProvider && sortedModels
    ? sortedModels.filter(m => !model || m.id !== model)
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
        // Still clear local draft so user is never trapped.
      }
    }
    localStorage.removeItem(setupStorageKey);
    if (password.current) password.current.value = '';
    saved.current = undefined;
    setStarted(false);
    setPage(1);
    setName('');
    setProvider('openrouter');
    setAdvisorProvider('openrouter');
    setEndpoint('');
    setModels(undefined);
    setModel('');
    setAdvisorModel('');
    setModelFilter('');
    setFailedStep(undefined);
    onResetDraft?.();
  }

  function validateCustomEndpoint(rawEp: string): string | null {
    try {
      if (/[\u0000-\u001f\u007f]/.test(rawEp)) return null;
      const parsed = new URL(rawEp.trim());
      const localHttp = parsed.protocol === 'http:' &&
        ['localhost', '127.0.0.1', '[::1]'].includes(parsed.hostname);
      if ((parsed.protocol !== 'https:' && !localHttp) || parsed.username ||
          parsed.password || parsed.search || parsed.hash ||
          parsed.href.includes('?') || parsed.href.includes('#') || parsed.port === '0') return null;
      return parsed.href.replace(/\/+$/, '');
    } catch {
      return null;
    }
  }

  function buildDraft(url: string): SetupDraft {
    const baseDraft = saved.current ? {...saved.current, provider, endpoint: url} : {
      id: crypto.randomUUID(),
      name: name.trim(),
      provider,
      endpoint: url,
      language: locale === 'pl' ? 'pl' as const : 'en' as const,
    };
    return {
      ...baseDraft,
      name: name.trim(),
      humanName: humanName.trim() || undefined,
      advisorEnabled: true,
      advisorProvider,
      advisorEndpoint: advisorProvider === 'custom_openai' ? advisorEndpoint.trim() : undefined,
      advisorModel: advisorModel.trim() || undefined,
      contactChannel,
      contactSenderEmail: contactSenderEmail.trim() || undefined,
      contactRecipientEmail: contactRecipientEmail.trim() || undefined,
      contactSmtpHost: contactSmtpHost.trim() || undefined,
      contactImapHost: contactImapHost.trim() || undefined,
      primarySearchProvider: searchTouched ? primarySearchProvider : undefined,
      reusePrimarySearchKey: searchTouched && canReusePrimaryKey && !primarySearchKey.trim() ? true : undefined,
      fallbackSearchProvider,
      reuseFallbackSearchKey: canReuseFallbackKey && !fallbackSearchKey.trim() ? true : undefined,
      startAutonomously: true,
      preferredIntervalMinutes: Number.parseInt(preferredIntervalMinutes, 10) || 45,
      dailyTokenLimit: Number.parseInt(dailyTokenLimit, 10) || 0,
      weeklyTokenLimit: Number.parseInt(weeklyTokenLimit, 10) || 0,
      monthlyTokenLimit: Number.parseInt(monthlyTokenLimit, 10) || 0,
    };
  }

  async function loadProviderModels() {
    if (task.current || !name.trim()) return;
    setError('');
    setFailedStep(undefined);
    if (new TextEncoder().encode(name.trim()).length > 256) {
      setError('onboarding.nameLength');
      return;
    }
    let url = '';
    if (provider === 'custom_openai') {
      const validUrl = validateCustomEndpoint(endpoint);
      if (!validUrl) {
        setError('onboarding.endpointError');
        return;
      }
      url = validUrl;
    }
    const secret = password.current?.value ?? '';
    if ((!started && !initial?.existingConnectionId) && !secret) {
      setError('onboarding.keyRequired');
      return;
    }
    const controller = new AbortController();
    task.current = controller;
    let currentStep: SetupStep | undefined;
    const saveDraft = (d: SetupDraft) => {
      localStorage.setItem(setupStorageKey, JSON.stringify(d));
      saved.current = d;
      setStarted(true);
    };
    try {
      const draft = buildDraft(url);
      saveDraft(draft);
      // Calling with empty selectedModel verifies the connection and returns alphabetically sorted models.
      const result = await firstConversation(
        client, draft, secret, '',
        next => { currentStep = next; setStep(next); },
        saveDraft,
        controller.signal,
      );
      if (password.current) password.current.value = '';
      setCheckedEndpoint(url);
      if ('models' in result) {
        setModels(result.models);
        setModelFilter('');
        setModel('');
        setAdvisorModel('');
      } else {
        // Existing profile already had a primary route assigned.
        localStorage.removeItem(setupStorageKey);
        onOpen(result.selection, true);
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

  function goToPage2() {
    setError('');
    if (!name.trim()) return;
    if (!models || !model) {
      setError('onboarding.selectModelPrompt');
      return;
    }
    if (!advisorModel.trim()) {
      setError('onboarding.advisorModelRequired');
      return;
    }
    if (advisorSameProvider && advisorModel.trim().toLowerCase() === model.trim().toLowerCase()) {
      setError('onboarding.advisorMustDiffer');
      return;
    }
    if (!advisorSameProvider && advisorProvider === 'custom_openai' && !validateCustomEndpoint(advisorEndpoint)) {
      setError('onboarding.endpointError');
      return;
    }
    if (!advisorSameProvider && !advisorApiKey.trim()) {
      setError('onboarding.keyRequired');
      return;
    }
    if (!primarySearchReady) {
      setError('onboarding.keyRequired');
      return;
    }
    setPage(2);
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (page === 1) {
      if (!models) {
        await loadProviderModels();
      } else {
        goToPage2();
      }
      return;
    }
    if (task.current || !name.trim() || !model || !advisorModel.trim()) return;
    setError('');
    setFailedStep(undefined);
    let url = '';
    if (provider === 'custom_openai') {
      const validUrl = validateCustomEndpoint(endpoint);
      if (!validUrl) {
        setError('onboarding.endpointError');
        return;
      }
      url = validUrl;
    }
    const controller = new AbortController();
    task.current = controller;
    let currentStep: SetupStep | undefined;
    const saveDraft = (d: SetupDraft) => {
      localStorage.setItem(setupStorageKey, JSON.stringify(d));
      saved.current = d;
      setStarted(true);
    };
    try {
      const draft = buildDraft(url);
      saveDraft(draft);
      const result = await firstConversation(
        client,
        draft,
        password.current?.value ?? '',
        model,
        next => { currentStep = next; setStep(next); },
        saveDraft,
        controller.signal,
        {
          primaryKey: primarySearchKey.trim() || undefined,
          fallbackKey: fallbackSearchKey.trim() || undefined,
          advisorApiKey: advisorApiKey.trim() || undefined,
          contactPassword: contactPassword.trim() || undefined,
        },
      );
      if (password.current) password.current.value = '';
      setAdvisorApiKey('');
      setContactPassword('');
      setPrimarySearchKey('');
      setFallbackSearchKey('');
      if ('models' in result) {
        setModels(result.models);
        setPage(1);
      } else {
        localStorage.removeItem(setupStorageKey);
        onOpen(result.selection, true);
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

  return <section className="setup first-conversation book-page" aria-labelledby="first-conversation-title">
    <div className="book-page-head">
      <h1 id="first-conversation-title">{text(page === 1 ? 'onboarding.page1Title' : 'onboarding.page2Title')}</h1>
      <span className="book-folio">{text(page === 1 ? 'onboarding.page1Folio' : 'onboarding.page2Folio')}</span>
    </div>
    {showSearchHelp && <SearchHelpModal locale={locale} onClose={() => setShowSearchHelp(false)} />}

    <form onSubmit={event => void submit(event)}>
      <fieldset disabled={Boolean(step)}>
        {page === 1 && <>
          <p className="muted">{text('onboarding.body')}</p>

          <div className="book-section">
            <label>
              <span>
                {text('onboarding.name')}
                <span className="book-info" title={text('onboarding.nameCanChangeHint')} aria-label={text('onboarding.nameCanChangeHint')}>i</span>
              </span>
              <input value={name} maxLength={256} required readOnly={started || Boolean(initial?.profileId)}
                onChange={e => setName(e.target.value)} />
            </label>
            <p className="muted field-hint">{text('onboarding.nameCanChangeHint')}</p>
          </div>

          <div className="book-section">
            <label>{text('config.provider')}
              <select value={provider} disabled={started || Boolean(initial?.existingConnectionId)} onChange={e => {
                const nextProv = e.target.value;
                setProvider(nextProv);
                setAdvisorProvider(nextProv);
                if (!searchTouched) {
                  const autoSearch = defaultSearchForProvider(nextProv, endpoint);
                  setPrimarySearchProvider(autoSearch);
                  if (autoSearch !== 'searxng_local') setSearchTouched(true);
                }
                if (password.current) password.current.value = '';
              }}>
                {providerList.map(([id, p]) => <option key={id} value={id}>{p.label}</option>)}
              </select>
            </label>
            {provider === 'custom_openai' && <label>{text('config.endpoint')}
              <input type="url" value={endpoint} maxLength={1024} required readOnly={Boolean(initial?.existingConnectionId)}
                placeholder="https://…/v1" onChange={e => {
                  const nextEp = e.target.value;
                  setEndpoint(nextEp);
                  if (!searchTouched) setPrimarySearchProvider(defaultSearchForProvider(provider, nextEp));
                  setModels(undefined);
                  setModel('');
                }} />
            </label>}
            {!models && <>
              <label>
                <span>
                  {text('config.key')}
                  <span className="book-info" title={text('onboarding.keyHint')} aria-label={text('onboarding.keyHint')}>i</span>
                </span>
                <input ref={password} type="password" autoComplete="off" spellCheck={false} maxLength={8192}
                  required={(!started && !initial?.existingConnectionId) || (Boolean(checkedEndpoint) && endpoint.replace(/\/+$/, '') !== checkedEndpoint)} />
              </label>
              <div>
                <button type="submit" className="primary" disabled={Boolean(step) || !name.trim()}>
                  {text('onboarding.connectAndLoadModels')}
                </button>
              </div>
            </>}

            {models && <>
              <p role="status" className="autonomous-status-banner">{text('onboarding.modelsLoaded')}</p>
              {models.length > 5 && <label>{text('onboarding.filterModels')}
                <input type="search" value={modelFilter} onChange={e => setModelFilter(e.target.value)} />
              </label>}
              <label>{text('config.model')}
                <select value={model} required onChange={e => {
                  const nextModel = e.target.value;
                  setModel(nextModel);
                  if (advisorSameProvider && advisorModel === nextModel) setAdvisorModel('');
                }}>
                  <option value="">{text('config.choose')}</option>
                  {(filteredModels ?? []).map(m => <option key={m.id} value={m.id}>{m.label}</option>)}
                </select>
              </label>
            </>}
          </div>

          {models && <div className="book-section">
            <div style={{display: 'flex', alignItems: 'center', gap: '0.35rem'}}>
              <strong>{text('onboarding.advisorSectionTitle')}</strong>
              <button
                type="button"
                className="info-icon-btn"
                aria-label={text('onboarding.advisorInfoLabel')}
                aria-expanded={showAdvisorInfo}
                title={text('onboarding.advisorInfoLabel')}
                onClick={() => setShowAdvisorInfo(v => !v)}
              >i</button>
            </div>
            {showAdvisorInfo && (
              <p className="info-popover" role="note">{text('onboarding.advisorInfoBody')}</p>
            )}
            <label>{text('onboarding.advisorProvider')}
              <select value={advisorProvider} onChange={e => {
                setAdvisorProvider(e.target.value);
                setAdvisorModel('');
              }}>
                {providerList.map(([id, p]) => <option key={id} value={id}>{p.label}</option>)}
              </select>
            </label>
            {advisorSameProvider ? (
              <>
                <p className="muted field-hint">✓ {text('onboarding.advisorSharedKeyHint')}</p>
                <label>{text('onboarding.advisorModelLabel')}
                  <select value={advisorModel} required onChange={e => setAdvisorModel(e.target.value)}>
                    <option value="">{text('config.choose')}</option>
                    {(advisorModelOptions ?? []).map(m => <option key={m.id} value={m.id}>{m.label}</option>)}
                  </select>
                </label>
              </>
            ) : (
              <>
                {advisorProvider === 'custom_openai' && <label>{text('config.endpoint')}
                  <input type="url" value={advisorEndpoint} maxLength={1024} placeholder="https://…/v1"
                    onChange={e => setAdvisorEndpoint(e.target.value)} />
                </label>}
                <label>{text('onboarding.advisorKeyLabel')}
                  <input type="password" autoComplete="off" spellCheck={false} value={advisorApiKey}
                    onChange={e => setAdvisorApiKey(e.target.value)} placeholder="••••••••" />
                </label>
                <label>{text('onboarding.advisorModelLabel')}
                  <input type="text" value={advisorModel} maxLength={256} placeholder="e.g. claude-3-5-haiku / gemini-2.5-flash"
                    onChange={e => setAdvisorModel(e.target.value)} />
                </label>
              </>
            )}
          </div>}

          <div className="book-section">
            <div style={{display: 'flex', alignItems: 'center', gap: '0.35rem'}}>
              <strong>{text('websearch.onboardingTitle')}</strong>
              <button
                type="button"
                className="info-icon-btn"
                aria-label={text('websearch.helpButton')}
                aria-expanded={showSearchHelp}
                title={text('websearch.helpButton')}
                onClick={() => setShowSearchHelp(v => !v)}
              >i</button>
            </div>
            <label>{text('websearch.primaryProvider')}
              <select value={primarySearchProvider} onChange={e => {
                setSearchTouched(true);
                setPrimarySearchProvider(e.target.value as WebSearchProvider);
              }}>
                <option value="searxng_local">{text('websearch.provider.searxng_local')}</option>
                <option value="brave_search">{text('websearch.provider.brave_search')}</option>
                <option value="google_grounding">{text('websearch.provider.google_grounding')}</option>
                <option value="openrouter_search">{text('websearch.provider.openrouter_search')}</option>
                <option value="tavily_search">{text('websearch.provider.tavily_search')}</option>
                <option value="venice_search">{text('websearch.provider.venice_search')}</option>
              </select>
            </label>
            {primarySearchNeedsKey && (
              canReusePrimaryKey ? (
                <p className="muted field-hint">✓ {text('websearch.sameKeyAutoHint')}</p>
              ) : (
                <label>{text('websearch.apiKey')}
                  <input data-search-key="primary" type="password" autoComplete="off" spellCheck={false}
                    value={primarySearchKey} onChange={e => setPrimarySearchKey(e.target.value)} placeholder="••••••••" />
                </label>
              )
            )}
            <details>
              <summary className="muted" style={{cursor: 'pointer'}}>{text('onboarding.advancedTitle')}</summary>
              <div className="fields" style={{marginTop: '0.5rem'}}>
                <label>{text('budget.humanName')}
                  <input type="text" value={humanName} maxLength={128} onChange={e => setHumanName(e.target.value)} />
                </label>
                <label>{text('onboarding.pulseIntervalLabel')}
                  <select value={preferredIntervalMinutes} onChange={e => setPreferredIntervalMinutes(e.target.value)}>
                    <option value="15">15 min</option>
                    <option value="30">30 min</option>
                    <option value="45">45 min</option>
                    <option value="60">60 min</option>
                    <option value="180">3 h</option>
                  </select>
                </label>
                <label>{text('websearch.fallbackProvider')}
                  <select value={fallbackSearchProvider} onChange={e => setFallbackSearchProvider(e.target.value as 'none' | WebSearchProvider)}>
                    <option value="none">{text('websearch.provider.none')}</option>
                    <option value="searxng_local">{text('websearch.provider.searxng_local')}</option>
                    <option value="brave_search">{text('websearch.provider.brave_search')}</option>
                    <option value="google_grounding">{text('websearch.provider.google_grounding')}</option>
                    <option value="openrouter_search">{text('websearch.provider.openrouter_search')}</option>
                    <option value="tavily_search">{text('websearch.provider.tavily_search')}</option>
                    <option value="venice_search">{text('websearch.provider.venice_search')}</option>
                  </select>
                </label>
                {fallbackSearchProvider !== 'none' && fallbackSearchProvider !== 'searxng_local' && (
                  canReuseFallbackKey ? (
                    <p className="muted field-hint">✓ {text('websearch.sameKeyAutoHint')}</p>
                  ) : (
                    <label>{text('websearch.fallbackApiKey')}
                      <input data-search-key="fallback" type="password" autoComplete="off" spellCheck={false}
                        value={fallbackSearchKey} onChange={e => setFallbackSearchKey(e.target.value)} placeholder="••••••••" />
                    </label>
                  )
                )}
                <label>{text('budget.dailyTokens')}
                  <input type="number" min={0} value={dailyTokenLimit} onChange={e => setDailyTokenLimit(e.target.value)} />
                </label>
                <label>{text('budget.weeklyTokens')}
                  <input type="number" min={0} value={weeklyTokenLimit} onChange={e => setWeeklyTokenLimit(e.target.value)} />
                </label>
                <label>{text('budget.monthlyTokens')}
                  <input type="number" min={0} value={monthlyTokenLimit} onChange={e => setMonthlyTokenLimit(e.target.value)} />
                </label>
              </div>
            </details>
          </div>
        </>}

        {page === 2 && <>
          <p className="muted">{text('onboarding.page2Subtitle')}</p>
          <div className="book-section">
            <div style={{display: 'flex', alignItems: 'center', gap: '0.35rem'}}>
              <strong>{text('onboarding.contactChannelLabel')}</strong>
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
            <label>
              <select aria-label={text('onboarding.contactChannelLabel')} value={contactChannel} onChange={e => setContactChannel(e.target.value as 'email')}>
                <option value="email">{text('onboarding.contactEmailOption')}</option>
              </select>
            </label>
            <p className="muted field-hint">{text('onboarding.contactPlannedNote')}</p>
            <label>{text('onboarding.contactRecipientEmail')}
              <input type="email" value={contactRecipientEmail} maxLength={256} placeholder="you@example.com"
                onChange={e => setContactRecipientEmail(e.target.value)} />
            </label>
            <label>{text('onboarding.contactSenderEmail')}
              <input type="email" value={contactSenderEmail} maxLength={256} placeholder="resident@example.com"
                onChange={e => setContactSenderEmail(e.target.value)} />
            </label>
            <label>{text('onboarding.contactEmailPassword')}
              <input type="password" autoComplete="off" spellCheck={false} value={contactPassword}
                onChange={e => setContactPassword(e.target.value)} placeholder="••••••••" />
            </label>
            <details>
              <summary className="muted" style={{cursor: 'pointer'}}>{text('onboarding.advancedTitle')}</summary>
              <div className="fields" style={{marginTop: '0.5rem'}}>
                <label>{text('onboarding.contactSmtpHost')}
                  <input type="text" value={contactSmtpHost} maxLength={256} placeholder="smtp.gmail.com"
                    onChange={e => setContactSmtpHost(e.target.value)} />
                </label>
                <label>{text('onboarding.contactImapHost')}
                  <input type="text" value={contactImapHost} maxLength={256} placeholder="imap.gmail.com"
                    onChange={e => setContactImapHost(e.target.value)} />
                </label>
              </div>
            </details>
            <p className="muted field-hint">{text('onboarding.contactNoTestHint')}</p>
          </div>
        </>}

        {step && <p role="status">{text('onboarding.' + step)}</p>}
        {error && <div role="alert" className="error">
          {failedStep && <p>{text('onboarding.' + failedStep)}</p>}
          <p>{text(error)}</p>
        </div>}

        <div className="book-actions">
          <div style={{display: 'flex', gap: '0.5rem', flexWrap: 'wrap'}}>
            {page === 2 && <button type="button" onClick={() => { setError(''); setPage(1); }}>{text('onboarding.prevPage')}</button>}
            {onCancel && <button type="button" onClick={() => { localStorage.removeItem(setupStorageKey); onCancel(); }}>{text('onboarding.cancel')}</button>}
            {(started || Boolean(initial?.profileId)) && (
              <button type="button" onClick={() => void discardDraft()}>{text('onboarding.resetDraft')}</button>
            )}
          </div>
          <div>
            {page === 1 && models && (
              <button type="submit" className="primary" disabled={Boolean(step) || !name.trim() || !model || !advisorModel.trim() || !primarySearchReady}>
                {text('onboarding.nextPage')}
              </button>
            )}
            {page === 2 && (
              <button type="submit" className="primary" disabled={Boolean(step)}>
                {text('onboarding.launchHome')}
              </button>
            )}
          </div>
        </div>
      </fieldset>
    </form>
  </section>;
}
