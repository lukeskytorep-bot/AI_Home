import {useEffect, useState, type FormEvent} from 'react';
import type {Client} from '../ipc/client';
import {t} from '../domain/packs';

type AutonomyLevel = 'on_demand' | 'initiative' | 'autonomous_advisor';

interface ProfileOption {
  id: string;
  displayName: string;
}

interface AdvisorReviewResult {
  profileId: string;
  verdict: 'approved' | 'needs_revision' | 'rejected';
  advisorNotes: string[];
  approvedCapabilities: string[];
  activated: boolean;
  skill: {id: string; name: string; source: string; enabled: boolean} | null;
}

interface EnergyBudgetView {
  humanName: string;
  advisorEnabled: boolean;
  dailyTokenLimit: number;
  weeklyTokenLimit: number;
  monthlyTokenLimit: number;
  dailyUsdCentsLimit: number;
  weeklyUsdCentsLimit: number;
  monthlyUsdCentsLimit: number;
  dailyTokensUsed: number;
  weeklyTokensUsed: number;
  monthlyTokensUsed: number;
  dailyUsdCentsUsed: number;
  weeklyUsdCentsUsed: number;
  monthlyUsdCentsUsed: number;
  dailyRemainingPct: number | null;
  weeklyRemainingPct: number | null;
  monthlyRemainingPct: number | null;
  lastUsageExact: boolean;
}

const ALL_CAPABILITIES = [
  'read_context',
  'draft_only',
  'mcp_read_only',
  'community_read_only',
  'mcp_mutating',
  'community_publish',
] as const;

export function AutonomyAdvisorPanel({client, locale, desktop, initialProfileId}: {
  client: Client;
  locale: string;
  desktop: boolean;
  initialProfileId?: string;
}) {
  const text = (key: string) => t(locale, key);
  const [profiles, setProfiles] = useState<ProfileOption[]>([]);
  const [profileId, setProfileId] = useState(initialProfileId ?? '');
  const [level, setLevel] = useState<AutonomyLevel>('autonomous_advisor');
  const [allowedCaps, setAllowedCaps] = useState<string[]>(['read_context', 'draft_only', 'mcp_read_only']);
  const [policySaved, setPolicySaved] = useState(false);

  const [skillName, setSkillName] = useState('');
  const [skillDesc, setSkillDesc] = useState('');
  const [skillInstructions, setSkillInstructions] = useState('');
  const [requestedCaps, setRequestedCaps] = useState<string[]>(['read_context', 'draft_only']);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [review, setReview] = useState<AdvisorReviewResult | null>(null);

  const [budget, setBudget] = useState<EnergyBudgetView | null>(null);
  const [humanName, setHumanName] = useState('');
  const [advisorEnabled, setAdvisorEnabled] = useState(true);
  const [dailyTokens, setDailyTokens] = useState('0');
  const [weeklyTokens, setWeeklyTokens] = useState('0');
  const [monthlyTokens, setMonthlyTokens] = useState('0');
  const [dailyUsdCents, setDailyUsdCents] = useState('0');
  const [weeklyUsdCents, setWeeklyUsdCents] = useState('0');
  const [monthlyUsdCents, setMonthlyUsdCents] = useState('0');
  const [budgetSaved, setBudgetSaved] = useState(false);

  const [agentRunning, setAgentRunning] = useState(true);
  const [connections, setConnections] = useState<Array<{id: string; label: string; providerKind: string; status: string}>>([]);
  const [advisorConnId, setAdvisorConnId] = useState('');
  const [advisorModelId, setAdvisorModelId] = useState('');
  const [advisorRouteSaved, setAdvisorRouteSaved] = useState(false);
  const [showAdvisorInfo, setShowAdvisorInfo] = useState(false);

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
        // Ignore and still try autonomous list.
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
        // Optional in standard-only mocks.
      }
      if (!active) return;
      setProfiles(merged);
      setProfileId(old => {
        if (old && merged.some(p => p.id === old)) return old;
        if (initialProfileId && merged.some(p => p.id === initialProfileId)) return initialProfileId;
        return merged[0]?.id ?? '';
      });
    })();
    return () => { active = false; };
  }, [client, desktop, initialProfileId]);

  useEffect(() => {
    if (!desktop || !profileId) return;
    let active = true;
    setPolicySaved(false);
    setBudgetSaved(false);
    setReview(null);
    void client.call<{policy: {autonomyLevel?: AutonomyLevel; allowedAutoCapabilities?: string[]}}>(
      'skills.autonomy.policy.get',
      {},
      undefined,
      profileId,
    ).then(res => {
      if (!active || !res.ok) return;
      const p = res.result.policy;
      if (p.autonomyLevel === 'on_demand' || p.autonomyLevel === 'initiative' || p.autonomyLevel === 'autonomous_advisor') {
        setLevel(p.autonomyLevel);
      }
      if (Array.isArray(p.allowedAutoCapabilities)) {
        setAllowedCaps(p.allowedAutoCapabilities.filter(c => (ALL_CAPABILITIES as readonly string[]).includes(c)));
      }
    }).catch(() => {
      // Fallback to safe defaults if mock transport does not implement autonomy policy yet.
    });
    void client.call<{budget: EnergyBudgetView}>('budget.energy.get', {}, undefined, profileId).then(res => {
      if (!active || !res.ok) return;
      const b = res.result.budget;
      setBudget(b);
      setHumanName(b.humanName ?? '');
      setAdvisorEnabled(b.advisorEnabled ?? true);
      setDailyTokens(String(b.dailyTokenLimit ?? 0));
      setWeeklyTokens(String(b.weeklyTokenLimit ?? 0));
      setMonthlyTokens(String(b.monthlyTokenLimit ?? 0));
      setDailyUsdCents(String(b.dailyUsdCentsLimit ?? 0));
      setWeeklyUsdCents(String(b.weeklyUsdCentsLimit ?? 0));
      setMonthlyUsdCents(String(b.monthlyUsdCentsLimit ?? 0));
    }).catch(() => {
      // Optional UX-6 budget in older mocks.
    });
    return () => { active = false; };
  }, [client, desktop, profileId]);

  async function saveBudget() {
    if (!desktop || !profileId || busy) return;
    setBusy(true);
    setError('');
    setBudgetSaved(false);
    try {
      const r = await client.call<{budget: EnergyBudgetView}>('budget.energy.configure', {
        humanName: humanName.trim(),
        advisorEnabled,
        dailyTokenLimit: Number.parseInt(dailyTokens, 10) || 0,
        weeklyTokenLimit: Number.parseInt(weeklyTokens, 10) || 0,
        monthlyTokenLimit: Number.parseInt(monthlyTokens, 10) || 0,
        dailyUsdCentsLimit: Number.parseInt(dailyUsdCents, 10) || 0,
        weeklyUsdCentsLimit: Number.parseInt(weeklyUsdCents, 10) || 0,
        monthlyUsdCentsLimit: Number.parseInt(monthlyUsdCents, 10) || 0,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setBudget(r.result.budget);
        setBudgetSaved(true);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function savePolicy() {
    if (!desktop || !profileId || busy) return;
    setBusy(true);
    setError('');
    setPolicySaved(false);
    try {
      const r = await client.call('skills.autonomy.policy.set', {
        autonomyLevel: level,
        allowedAutoCapabilities: allowedCaps,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setPolicySaved(true);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  function toggleCap(list: string[], setList: (next: string[]) => void, cap: string) {
    setPolicySaved(false);
    setList(list.includes(cap) ? list.filter(c => c !== cap) : [...list, cap]);
  }

  async function submitToAdvisor(e: FormEvent) {
    e.preventDefault();
    if (!desktop || !profileId || !skillName.trim() || !skillInstructions.trim() || busy) return;
    setBusy(true);
    setError('');
    setReview(null);
    try {
      const r = await client.call<AdvisorReviewResult>('skills.advisor.review', {
        name: skillName.trim(),
        description: skillDesc.trim(),
        instructions: skillInstructions.trim(),
        requestedCapabilities: requestedCaps,
        autonomyLevel: 'autonomous_advisor',
        allowedAutoCapabilities: allowedCaps,
        autoActivate: true,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setReview(r.result);
        if (r.result.activated) {
          setSkillName('');
          setSkillDesc('');
          setSkillInstructions('');
        }
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    if (!desktop || !profileId) return;
    let active = true;
    void (async () => {
      try {
        const [initRes, advRes, snapRes] = await Promise.all([
          client.call<{initiative: {selfInitiativeEnabled: boolean}}>('home.initiative.get', {}, undefined, profileId),
          client.call<{route: {connectionId: string; modelId: string} | null}>('advisor.route.get', {}, undefined, profileId),
          client.call<{connections: Array<{id: string; label: string; providerKind: string; status: string}>}>('profile.snapshot', {}, undefined, profileId),
        ]);
        if (!active) return;
        if (initRes.ok) setAgentRunning(Boolean(initRes.result.initiative.selfInitiativeEnabled));
        if (snapRes.ok) {
          const conns = snapRes.result.connections ?? [];
          setConnections(conns);
          if (conns.length > 0) setAdvisorConnId(prev => prev || conns[0].id);
        }
        if (advRes.ok && advRes.result.route) {
          setAdvisorConnId(advRes.result.route.connectionId);
          setAdvisorModelId(advRes.result.route.modelId);
        }
      } catch {
        // Optional in minimal test mocks.
      }
    })();
    return () => { active = false; };
  }, [client, desktop, profileId]);

  async function toggleAgentWork() {
    if (!desktop || !profileId || busy) return;
    setBusy(true);
    setError('');
    try {
      const next = !agentRunning;
      const r = await client.call<{initiative: {selfInitiativeEnabled: boolean}}>('home.initiative.set', {
        selfInitiativeEnabled: next,
      }, undefined, profileId);
      if (!r.ok) setError(r.error.messageKey);
      else setAgentRunning(Boolean(r.result.initiative.selfInitiativeEnabled));
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function saveAdvisorRoute() {
    if (!desktop || !profileId || !advisorConnId || !advisorModelId.trim() || busy) return;
    setBusy(true);
    setError('');
    setAdvisorRouteSaved(false);
    try {
      const r = await client.call('advisor.route.set', {
        connectionId: advisorConnId,
        modelId: advisorModelId.trim(),
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.code === 'VALIDATION_ERROR' ? 'onboarding.advisorMustDiffer' : r.error.messageKey);
      } else {
        setAdvisorRouteSaved(true);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  return <section className="setup autonomy-advisor-panel" aria-labelledby="autonomy-advisor-title">
    <h2 id="autonomy-advisor-title">{text('advisor.title')}</h2>
    <p className="muted">{text('advisor.subtitle')}</p>

    {!desktop && <p className="muted">{text('advisor.browserOnly')}</p>}

    {desktop && <>
      {profiles.length > 0 && <label>{text('talk.profile')}
        <select aria-label={text('talk.profile')} value={profileId} onChange={e => setProfileId(e.target.value)}>
          {profiles.map(p => <option key={p.id} value={p.id}>{p.displayName}</option>)}
        </select>
      </label>}

      <div className="autonomous-card">
        <h3>{text('autonomy.agentWorkTitle')}</h3>
        <p className="muted">{text('autonomy.agentWorkHint')}</p>
        <p role="status"><strong>{text(agentRunning ? 'autonomy.agentRunning' : 'autonomy.agentPaused')}</strong></p>
        <div className="actions-row">
          <button type="button" className={agentRunning ? 'stop' : 'primary'} disabled={!profileId || busy} onClick={() => void toggleAgentWork()}>
            {text(agentRunning ? 'autonomy.pauseAgentBtn' : 'autonomy.resumeAgentBtn')}
          </button>
        </div>
      </div>

      <div className="autonomous-card">
        <div style={{display: 'flex', alignItems: 'center', gap: '0.35rem'}}>
          <h3 style={{margin: 0}}>{text('autonomy.advisorRouteTitle')}</h3>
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
        <div className="fields">
          <label>{text('config.provider')}
            <select value={advisorConnId} onChange={e => { setAdvisorConnId(e.target.value); setAdvisorRouteSaved(false); }}>
              <option value="">{text('config.choose')}</option>
              {connections.map(c => <option key={c.id} value={c.id}>{c.label} ({c.providerKind} · {c.status})</option>)}
            </select>
          </label>
          <label>{text('onboarding.advisorModelLabel')}
            <input value={advisorModelId} maxLength={256} placeholder="e.g. gemini-2.5-flash / claude-3-5-haiku"
              onChange={e => { setAdvisorModelId(e.target.value); setAdvisorRouteSaved(false); }} />
          </label>
        </div>
        {!advisorModelId && <p className="muted">{text('autonomy.advisorRouteNone')}</p>}
        <div className="actions-row" style={{marginTop: '0.5rem'}}>
          <button type="button" className="primary" disabled={!profileId || !advisorConnId || !advisorModelId.trim() || busy} onClick={() => void saveAdvisorRoute()}>
            {text('autonomy.advisorRouteSave')}
          </button>
          {advisorRouteSaved && <span role="status" className="saved">{text('autonomy.advisorRouteSaved')}</span>}
        </div>
      </div>

      <div className="autonomous-card">
        <h3>{text('budget.title')}</h3>
        <p className="muted">{text('budget.subtitle')}</p>
        {budget && (
          <div className="muted" style={{marginBottom: '0.75rem'}}>
            <strong>{text('budget.remainingTitle')}:</strong>{' '}
            {text('budget.day')}: {budget.dailyRemainingPct !== null ? `${budget.dailyRemainingPct}%` : '∞'} ({budget.dailyTokensUsed} tok / ${(budget.dailyUsdCentsUsed / 100).toFixed(2)}) ·{' '}
            {text('budget.week')}: {budget.weeklyRemainingPct !== null ? `${budget.weeklyRemainingPct}%` : '∞'} ({budget.weeklyTokensUsed} tok / ${(budget.weeklyUsdCentsUsed / 100).toFixed(2)}) ·{' '}
            {text('budget.month')}: {budget.monthlyRemainingPct !== null ? `${budget.monthlyRemainingPct}%` : '∞'} ({budget.monthlyTokensUsed} tok / ${(budget.monthlyUsdCentsUsed / 100).toFixed(2)})
          </div>
        )}
        <div className="fields">
          <label>{text('budget.humanName')}
            <input value={humanName} maxLength={128} onChange={e => setHumanName(e.target.value)} />
          </label>
          <label className="checkbox-row">
            <input type="checkbox" checked={advisorEnabled} onChange={e => setAdvisorEnabled(e.target.checked)} />
            <span>{text('budget.advisorToggle')}</span>
          </label>
          <label>{text('budget.dailyTokens')}
            <input type="number" min={0} value={dailyTokens} onChange={e => setDailyTokens(e.target.value)} />
          </label>
          <label>{text('budget.weeklyTokens')}
            <input type="number" min={0} value={weeklyTokens} onChange={e => setWeeklyTokens(e.target.value)} />
          </label>
          <label>{text('budget.monthlyTokens')}
            <input type="number" min={0} value={monthlyTokens} onChange={e => setMonthlyTokens(e.target.value)} />
          </label>
          <label>{text('budget.dailyUsdCents')}
            <input type="number" min={0} value={dailyUsdCents} onChange={e => setDailyUsdCents(e.target.value)} />
          </label>
          <label>{text('budget.weeklyUsdCents')}
            <input type="number" min={0} value={weeklyUsdCents} onChange={e => setWeeklyUsdCents(e.target.value)} />
          </label>
          <label>{text('budget.monthlyUsdCents')}
            <input type="number" min={0} value={monthlyUsdCents} onChange={e => setMonthlyUsdCents(e.target.value)} />
          </label>
        </div>
        <div className="actions-row" style={{marginTop: '0.5rem'}}>
          <button type="button" className="primary" disabled={!profileId || busy} onClick={() => void saveBudget()}>
            {text('budget.save')}
          </button>
          {budgetSaved && <span role="status" className="muted">{text('budget.saved')}</span>}
        </div>
      </div>

      <form className="autonomous-card" onSubmit={e => void submitToAdvisor(e)}>
        <h3>{text('advisor.forgeTitle')}</h3>
        <p className="muted">{text('advisor.forgeSubtitle')}</p>
        <label>{text('skills.name')}
          <input value={skillName} maxLength={128} required onChange={e => setSkillName(e.target.value)} placeholder="Morning Research Digest" />
        </label>
        <label>{text('skills.description')}
          <input value={skillDesc} maxLength={512} onChange={e => setSkillDesc(e.target.value)} />
        </label>
        <label>{text('skills.instructions')}
          <textarea value={skillInstructions} maxLength={32768} rows={4} required onChange={e => setSkillInstructions(e.target.value)} />
        </label>
        <div>
          <strong>{text('advisor.requestedCapsLabel')}</strong>
          <div className="advisor-cap-grid">
            {ALL_CAPABILITIES.map(cap => (
              <label key={cap} className="checkbox-row">
                <input
                  type="checkbox"
                  checked={requestedCaps.includes(cap)}
                  onChange={() => toggleCap(requestedCaps, setRequestedCaps, cap)}
                />
                <span><code>{cap}</code></span>
              </label>
            ))}
          </div>
        </div>
        <div className="actions-row">
          <button type="submit" className="primary" disabled={busy || !profileId || !skillName.trim() || !skillInstructions.trim()}>
            {text('advisor.submitReview')}
          </button>
        </div>
      </form>

      {error && <p role="alert" className="error">{text(error)}</p>}

      {review && <div className={'autonomous-card advisor-report verdict-' + review.verdict} role="status">
        <div className="autonomous-header">
          <strong>{text('advisor.verdict.' + review.verdict)}</strong>
          <span className="autonomous-pill">
            {review.activated ? text('advisor.activatedAuto') : text('advisor.notActivated')}
          </span>
        </div>
        <ul className="autonomous-compact-list">
          {review.advisorNotes.map((note, idx) => <li key={idx}>{note}</li>)}
        </ul>
      </div>}
    </>}
  </section>;
}
