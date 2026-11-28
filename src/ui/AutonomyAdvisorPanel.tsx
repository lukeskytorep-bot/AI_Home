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

interface StoredAutonomyPolicy {
  level: AutonomyLevel;
  allowedAutoCapabilities: string[];
}

const ALL_CAPABILITIES = [
  'read_context',
  'draft_only',
  'mcp_read_only',
  'community_read_only',
  'mcp_mutating',
  'community_publish',
] as const;

const POLICY_STORAGE_PREFIX = 'ai-home.autonomy-advisor.v1:';

function readStoredPolicy(profileId: string): StoredAutonomyPolicy {
  try {
    const raw = localStorage.getItem(POLICY_STORAGE_PREFIX + profileId);
    if (!raw) return {level: 'initiative', allowedAutoCapabilities: ['read_context', 'draft_only', 'mcp_read_only']};
    const parsed = JSON.parse(raw) as Partial<StoredAutonomyPolicy>;
    const level: AutonomyLevel =
      parsed.level === 'on_demand' || parsed.level === 'initiative' || parsed.level === 'autonomous_advisor'
        ? parsed.level
        : 'initiative';
    const caps = Array.isArray(parsed.allowedAutoCapabilities)
      ? parsed.allowedAutoCapabilities.filter((c): c is string => typeof c === 'string' && (ALL_CAPABILITIES as readonly string[]).includes(c))
      : ['read_context', 'draft_only', 'mcp_read_only'];
    return {level, allowedAutoCapabilities: caps};
  } catch {
    return {level: 'initiative', allowedAutoCapabilities: ['read_context', 'draft_only', 'mcp_read_only']};
  }
}

function writeStoredPolicy(profileId: string, policy: StoredAutonomyPolicy) {
  try {
    localStorage.setItem(POLICY_STORAGE_PREFIX + profileId, JSON.stringify(policy));
  } catch {
    // Ignore storage quota errors in restricted preview hosts.
  }
}

export function AutonomyAdvisorPanel({client, locale, desktop, initialProfileId}: {
  client: Client;
  locale: string;
  desktop: boolean;
  initialProfileId?: string;
}) {
  const text = (key: string) => t(locale, key);
  const [profiles, setProfiles] = useState<ProfileOption[]>([]);
  const [profileId, setProfileId] = useState(initialProfileId ?? '');
  const [level, setLevel] = useState<AutonomyLevel>('initiative');
  const [allowedCaps, setAllowedCaps] = useState<string[]>(['read_context', 'draft_only', 'mcp_read_only']);
  const [policySaved, setPolicySaved] = useState(false);

  const [skillName, setSkillName] = useState('');
  const [skillDesc, setSkillDesc] = useState('');
  const [skillInstructions, setSkillInstructions] = useState('');
  const [requestedCaps, setRequestedCaps] = useState<string[]>(['read_context', 'draft_only']);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [review, setReview] = useState<AdvisorReviewResult | null>(null);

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
    if (!profileId) return;
    const policy = readStoredPolicy(profileId);
    setLevel(policy.level);
    setAllowedCaps(policy.allowedAutoCapabilities);
    setPolicySaved(false);
    setReview(null);
  }, [profileId]);

  function savePolicy() {
    if (!profileId) return;
    writeStoredPolicy(profileId, {level, allowedAutoCapabilities: allowedCaps});
    setPolicySaved(true);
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
        autonomyLevel: level,
        allowedAutoCapabilities: allowedCaps,
        autoActivate: level === 'autonomous_advisor',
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
        <h3>{text('advisor.levelTitle')}</h3>
        <div className="advisor-levels" role="radiogroup" aria-label={text('advisor.levelTitle')}>
          {(['on_demand', 'initiative', 'autonomous_advisor'] as AutonomyLevel[]).map(opt => (
            <label key={opt} className={'advisor-level-card' + (level === opt ? ' active' : '')}>
              <input
                type="radio"
                name="autonomy-level"
                value={opt}
                checked={level === opt}
                onChange={() => { setLevel(opt); setPolicySaved(false); }}
              />
              <div>
                <strong>{text('advisor.level.' + opt)}</strong>
                <p className="muted">{text('advisor.levelDesc.' + opt)}</p>
              </div>
            </label>
          ))}
        </div>

        <h3>{text('advisor.allowedCapsTitle')}</h3>
        <div className="advisor-cap-grid">
          {ALL_CAPABILITIES.map(cap => (
            <label key={cap} className="checkbox-row">
              <input
                type="checkbox"
                checked={allowedCaps.includes(cap)}
                onChange={() => toggleCap(allowedCaps, setAllowedCaps, cap)}
              />
              <span><code>{cap}</code></span>
            </label>
          ))}
        </div>

        <div className="actions-row">
          <button type="button" className="primary" disabled={!profileId} onClick={savePolicy}>
            {text('advisor.savePolicy')}
          </button>
          {policySaved && <span role="status" className="muted">{text('advisor.policySaved')}</span>}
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
