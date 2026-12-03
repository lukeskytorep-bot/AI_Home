import {useCallback, useEffect, useState, type FormEvent} from 'react';
import type {Client} from '../ipc/client';
import {t} from '../domain/packs';

interface HomeOverview {
  residentName: string;
  humanName: string;
  advisorEnabled: boolean;
  liveState: string;
  openHumanNotes: number;
  deskFilesCount: number;
  bookmarksCount: number;
  capabilities: {
    webSearchEnabled: boolean;
    primarySearchProvider: string | null;
    fallbackSearchProvider: string | null;
    hasPassport: boolean;
    hasX402Wallet: boolean;
    emailAccountsCount: number;
    skillsCount: number;
    capsuleSyncConfigured: boolean;
  };
}

interface BoardNote {
  id: string;
  author: 'human' | 'resident';
  body: string;
  replyToId: string | null;
  status: string;
  createdAt: string;
}

interface DeskFile {
  fileName: string;
  sizeBytes: number;
  sha256: string;
  preview: string;
}

interface BookmarkItem {
  id: string;
  title: string;
  url: string;
  kind: string;
  notes: string;
  createdAt: string;
}

interface EnergySummary {
  dailyRemainingPct: number | null;
  weeklyRemainingPct: number | null;
  monthlyRemainingPct: number | null;
}

interface ContextStatusView {
  usedTokens: number;
  contextWindowTokens: number;
  fillPct: number;
  status: 'healthy' | 'warning' | 'handoff_required';
  handoffRecommended: boolean;
  selfInitiativeEnabled: boolean;
}

interface HandoffItem {
  id: string;
  currentTask: string;
  nextStep: string;
  fillPctAtHandoff: number;
  dailyDeskFile: string | null;
  createdAt: string;
}

interface ResidentGoalItem {
  id: string;
  title: string;
  status: string;
  notes: string;
  createdAt: string;
  updatedAt: string;
}

interface AdvisorLogItem {
  id: string;
  author: 'advisor' | 'resident';
  reason: string;
  decision: string;
  assessment: string;
  message: string | null;
  priority?: 'normal' | 'urgent';
  urgentReason?: string | null;
  createdAt: string;
}

interface EmailMessageItem {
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

interface UncertainItem {
  source: 'task' | 'email';
  itemId: string;
  issueKey: string;
  kind: string;
  summary: string;
  detail: string;
  updatedAt: string;
}

interface ToolOutcome {
  ack?: boolean;
  ok?: boolean;
  status?: string;
  action?: string;
  taskId?: string;
  noteId?: string;
  sourceId?: string;
  fileName?: string;
  turnId?: string;
  summary?: string;
  error?: string;
  detail?: string;
  to?: string;
  subject?: string;
  results?: Array<{title?: string; url?: string; sourceId?: string}>;
  excerpt?: string;
  item?: {sourceId:string;content?:string};
}

interface ActorTimelineEvent {
  id: string;
  createdAt: string;
  eventKind: string;
  summary: string;
  data: ToolOutcome & {result?: ToolOutcome};
}

interface TimelineItem {
  id: string;
  createdAt: string;
  authorLabel: string;
  tag: string;
  urgentBadge: boolean;
  urgentReason: string;
  body: string;
  detail?: string;
  links?: Array<{title?: string; url?: string; sourceId?: string}>;
  excerpt?: string;
  taskId?: string;
}

function toolTimelineItems(events: ActorTimelineEvent[], text: (key: string) => string): TimelineItem[] {
  const items = new Map<string, TimelineItem>();
  const card = (event: ActorTimelineEvent, result: ToolOutcome, completed: boolean): TimelineItem => {
    const email = result.action === 'email_send';
    const status = email && ['accepted_by_service', 'uncertain', 'failed', 'queued'].includes(result.status ?? '')
      ? 'email.status.' + result.status
      : !completed && result.status === 'queued' ? 'engine.queued'
      : (result.ok ?? result.ack) ? 'engine.completed' : 'engine.failed';
    return {
      id: result.taskId ? 'task-' + result.taskId : 'tool-' + event.id,
      taskId: result.taskId,
      createdAt: event.createdAt,
      authorLabel: text('engine.action'), tag: text(status), urgentBadge: false, urgentReason: '',
      body: email ? [result.to, result.subject].filter(Boolean).join(' · ') : result.summary ?? event.summary,
      detail: result.detail || result.error,
      links: result.results || (result.ack && result.item?.sourceId ? [{sourceId:result.item.sourceId,title:text('timeline.openSource')}] : result.ack && result.sourceId ? [{sourceId:result.sourceId,title:result.fileName||text('timeline.openSource')}] : result.ack && result.noteId ? [{sourceId:'board:'+result.noteId,title:text('timeline.openSource')}] :
        result.ack && result.fileName ? [{sourceId:'note:'+result.fileName,title:result.fileName}] : undefined),
      excerpt: result.excerpt || result.item?.content,
    };
  };
  // Completion replaces the queued receipt by taskId, irrespective of inbox ordering.
  for (const event of events) {
    if (event.eventKind !== 'tool_result' || !event.data.result) continue;
    const item = card(event, event.data.result, false);
    items.set(item.id, item);
  }
  for (const event of events) {
    if (event.eventKind !== 'async_task_result' || !event.data.taskId) continue;
    const item = card(event, event.data, true);
    items.set(item.id, item);
  }
  return [...items.values()];
}

function safeResultUrl(value: string | undefined): string | undefined {
  if (!value) return;
  try {
    const url = new URL(value);
    if (url.protocol === 'https:' || url.protocol === 'http:') return url.href;
  } catch { /* Invalid external data is never a navigable link. */ }
}

type HomeTab = 'timeline' | 'board' | 'goals' | 'advisor' | 'desk' | 'bookmarks' | 'continuity';

export function HomeWindowPanel({client, locale, desktop, profileId, onRenamed}: {
  client: Client;
  locale: string;
  desktop: boolean;
  profileId: string;
  onRenamed?: () => void;
}) {
  const text = (key: string) => t(locale, key);
  const [tab, setTab] = useState<HomeTab>('timeline');
  const [overview, setOverview] = useState<HomeOverview | null>(null);
  const [energy, setEnergy] = useState<EnergySummary | null>(null);
  const [welcomePrompt, setWelcomePrompt] = useState('');
  const [showWelcome, setShowWelcome] = useState(false);

  const [toolResults, setToolResults] = useState<ActorTimelineEvent[]>([]);
  const [chatJournal,setChatJournal]=useState<Array<{sourceId:string;createdAt:string;content:string;author:string}>>([]);
  const [openedSource,setOpenedSource]=useState<{title:string;content:string}|null>(null);
  async function openSource(sourceId:string){
    const r=await client.call<{item:{title:string;content:string}}>('resident.archive.read',{sourceId},undefined,profileId);
    if(r.ok)setOpenedSource(r.result.item);else setError(r.error.messageKey);
  }
  const [board, setBoard] = useState<BoardNote[]>([]);
  const [goals, setGoals] = useState<ResidentGoalItem[]>([]);
  const [advisorLog, setAdvisorLog] = useState<AdvisorLogItem[]>([]);
  const [emailMessages, setEmailMessages] = useState<EmailMessageItem[]>([]);
  const [uncertainItems, setUncertainItems] = useState<UncertainItem[]>([]);
  const [showUncertain, setShowUncertain] = useState(false);
  const [desk, setDesk] = useState<DeskFile[]>([]);
  const [bookmarks, setBookmarks] = useState<BookmarkItem[]>([]);
  const [ctxStatus, setCtxStatus] = useState<ContextStatusView | null>(null);
  const [handoffs, setHandoffs] = useState<HandoffItem[]>([]);
  const [selfInitiative, setSelfInitiative] = useState(false);
  const [pulseMinutes, setPulseMinutes] = useState(45);
  const [cyclesCompleted, setCyclesCompleted] = useState(0);
  const [nextWakeAt, setNextWakeAt] = useState('');
  const [lastActionSummary, setLastActionSummary] = useState('');

  const [showRename, setShowRename] = useState(false);
  const [newName, setNewName] = useState('');
  const [noteBody, setNoteBody] = useState('');
  const [deskFileName, setDeskFileName] = useState('');
  const [deskContent, setDeskContent] = useState('');
  const [bmkTitle, setBmkTitle] = useState('');
  const [bmkUrl, setBmkUrl] = useState('');
  const [bmkKind, setBmkKind] = useState<'forum' | 'rss' | 'article' | 'agent_directory'>('forum');
  const [handoffTask, setHandoffTask] = useState('');
  const [handoffNext, setHandoffNext] = useState('');

  const [busy, setBusy] = useState(false);
  const [posting,setPosting]=useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');

  const loadAll = useCallback(async (pid: string) => {
    if (!desktop || !pid) return;
    try {
      const [ovRes, bdRes, dkRes, bmRes, enRes] = await Promise.all([
        client.call<{overview: HomeOverview}>('home.overview.get', {}, undefined, pid),
        client.call<{items: BoardNote[]}>('home.board.list', {}, undefined, pid),
        client.call<{items: DeskFile[]}>('home.desk.list', {}, undefined, pid),
        client.call<{items: BookmarkItem[]}>('home.bookmarks.list', {}, undefined, pid),
        client.call<{budget: EnergySummary}>('budget.energy.get', {}, undefined, pid),
      ]);
      if (ovRes.ok) {
        setOverview(ovRes.result.overview);
        setNewName(ovRes.result.overview.residentName);
      }
      if (bdRes.ok) setBoard(bdRes.result.items);
      if (dkRes.ok) setDesk(dkRes.result.items);
      if (bmRes.ok) setBookmarks(bmRes.result.items);
      if (enRes.ok) setEnergy(enRes.result.budget);
    } catch {
      // Optional UX-7 panel in legacy mocks.
    }
    try {
      const [ctxRes, hndRes, initRes] = await Promise.all([
        client.call<ContextStatusView>('session.context.status', {}, undefined, pid),
        client.call<{items: HandoffItem[]}>('session.handoff.list', {}, undefined, pid),
        client.call<{initiative: {
          selfInitiativeEnabled: boolean;
          preferredIntervalMinutes?: number;
          cyclesCompleted?: number;
          nextWakeAt?: string | null;
          lastActionSummary?: string | null;
        }}>('home.initiative.get', {}, undefined, pid),
      ]);
      if (ctxRes.ok) setCtxStatus(ctxRes.result);
      if (hndRes.ok) setHandoffs(hndRes.result.items);
      if (initRes.ok) {
        const init = initRes.result.initiative;
        setSelfInitiative(Boolean(init.selfInitiativeEnabled));
        if (init.preferredIntervalMinutes) setPulseMinutes(init.preferredIntervalMinutes);
        setCyclesCompleted(init.cyclesCompleted ?? 0);
        setNextWakeAt(init.nextWakeAt ?? '');
        setLastActionSummary(init.lastActionSummary ?? '');
      }
    } catch {
      // Optional UX-8 commands in older mocks.
    }
    try {
      const [goalsRes, advRes, emRes, uncRes] = await Promise.all([
        client.call<{items: ResidentGoalItem[]}>('home.goals.list', {}, undefined, pid),
        client.call<{items: AdvisorLogItem[]}>('advisor.log.list', {}, undefined, pid),
        client.call<{items: EmailMessageItem[]}>('email.message.list', {}, undefined, pid),
        client.call<{items: UncertainItem[]}>('home.uncertain.list', {}, undefined, pid),
      ]);
      if (goalsRes.ok) setGoals(goalsRes.result.items);
      if (advRes.ok) setAdvisorLog(advRes.result.items);
      if (emRes.ok) setEmailMessages(emRes.result.items);
      if (uncRes.ok) setUncertainItems(uncRes.result.items);
    } catch {
      // Optional UX-11 / Paczka 5 commands in older mocks.
    }
  }, [client, desktop]);

  // Observe durable results while the window is open. Do not refresh form drafts
  // or move keyboard focus when a background operation completes.
  useEffect(()=>{
    if(!desktop||!profileId)return;
    let active=true;
    let timer:ReturnType<typeof setTimeout>;
    async function refreshTimeline(){
      const results=await Promise.allSettled([
        client.call<{items:BoardNote[]}>('home.board.list',{},undefined,profileId),
        client.call<{items:EmailMessageItem[]}>('email.message.list',{},undefined,profileId),
        client.call<{items:typeof toolResults}>('actor.inbox.list',{},undefined,profileId),
        client.call<{journal:typeof chatJournal}>('resident.context.get',{},undefined,profileId),
      ]);
      if(!active)return;
      const [notes,mail,events,context]=results;
      if(notes.status==='fulfilled'&&notes.value.ok)setBoard(notes.value.result.items);
      if(mail.status==='fulfilled'&&mail.value.ok)setEmailMessages(mail.value.result.items);
      if(events.status==='fulfilled'&&events.value.ok)setToolResults(events.value.result.items.filter(e=>e.eventKind==='tool_result'||e.eventKind==='async_task_result'));
      if(context.status==='fulfilled'&&context.value.ok&&Array.isArray(context.value.result.journal))setChatJournal(context.value.result.journal.filter(e=>e.sourceId.startsWith('chat:')));
      timer=setTimeout(()=>void refreshTimeline(),3000);
    }
    setToolResults([]);setChatJournal([]);setOpenedSource(null);
    void refreshTimeline();
    return()=>{active=false;clearTimeout(timer);};
  },[client,desktop,profileId]);

  async function resolveUncertain(item: UncertainItem) {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call('home.uncertain.resolve', {
        source: item.source,
        itemId: item.itemId,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setNotice(text('uncertain.resolvedNotice'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function updateInitiative(nextEnabled: boolean, nextMinutes = pulseMinutes) {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call<{initiative: {selfInitiativeEnabled: boolean; preferredIntervalMinutes?: number}}>('home.initiative.set', {
        selfInitiativeEnabled: nextEnabled,
        preferredIntervalMinutes: nextMinutes,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setSelfInitiative(r.result.initiative.selfInitiativeEnabled);
        if (r.result.initiative.preferredIntervalMinutes) {
          setPulseMinutes(r.result.initiative.preferredIntervalMinutes);
        }
        setNotice(nextEnabled ? text('initiative.enabledNotice') : text('initiative.disabledNotice'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function wakeResidentNow() {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call<{summary: string; decision: string}>('home.initiative.run_cycle', {
        force: true,
        locale: locale === 'pl' ? 'pl' : 'en',
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setNotice(r.result.summary);
        setLastActionSummary(r.result.summary);
        await loadAll(profileId);
        if (r.result.decision === 'rename') onRenamed?.();
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function runAdvisorCheck() {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call<{assessment: string; decision: string}>('advisor.check.run', {
        reason: 'manual',
        locale: locale === 'pl' ? 'pl' : 'en',
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setNotice(r.result.assessment || r.result.decision);
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function createHandoff(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !handoffTask.trim() || !handoffNext.trim()) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call('session.handoff.create', {
        currentTask: handoffTask.trim(),
        nextStep: handoffNext.trim(),
        fillPctAtHandoff: ctxStatus?.fillPct ?? 0,
        flushToDailyDesk: true,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setHandoffTask('');
        setHandoffNext('');
        setNotice(text('handoff.created'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    if (desktop && profileId) void loadAll(profileId);
  }, [desktop, profileId, loadAll]);

  async function toggleWelcome() {
    if (showWelcome) {
      setShowWelcome(false);
      return;
    }
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    try {
      const r = await client.call<{prompt: string}>('home.welcome.get', {
        locale: locale === 'pl' ? 'pl' : 'en',
      }, undefined, profileId);
      if (r.ok) {
        setWelcomePrompt(r.result.prompt);
        setShowWelcome(true);
      } else {
        setError(r.error.messageKey);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function submitRename(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !newName.trim()) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call('home.resident.rename', {
        newName: newName.trim(),
        initiatedBy: 'resident',
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setShowRename(false);
        setNotice(text('homelife.renamed'));
        await loadAll(profileId);
        onRenamed?.();
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function ensureStarters() {
    if (!profileId || busy) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call<{installed: string[]; alreadyPresent: string[]}>(
        'home.starter_skills.ensure',
        {},
        undefined,
        profileId,
      );
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setNotice(
          r.result.installed.length > 0
            ? text('homelife.startersInstalled')
            : text('homelife.startersAlreadyReady'),
        );
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function postNote(e: FormEvent) {
    e.preventDefault();
    if (!profileId || posting || !noteBody.trim()) return;
    setPosting(true);
    setError('');
    setNotice('');
    const submitted=noteBody.trim();
    try {
      const r = await client.call('home.board.post', {
        author: 'human',
        body: submitted,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setNoteBody(current=>current.trim()===submitted?'':current);
        setNotice(text('homelife.notePosted'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setPosting(false);
    }
  }

  async function saveDeskFile(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !deskFileName.trim()) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call('home.desk.write', {
        fileName: deskFileName.trim(),
        content: deskContent,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setDeskFileName('');
        setDeskContent('');
        setNotice(text('homelife.deskSaved'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  async function saveBookmark(e: FormEvent) {
    e.preventDefault();
    if (!profileId || busy || !bmkTitle.trim() || !bmkUrl.trim()) return;
    setBusy(true);
    setError('');
    setNotice('');
    try {
      const r = await client.call('home.bookmarks.add', {
        title: bmkTitle.trim(),
        url: bmkUrl.trim(),
        kind: bmkKind,
      }, undefined, profileId);
      if (!r.ok) {
        setError(r.error.messageKey);
      } else {
        setBmkTitle('');
        setBmkUrl('');
        setNotice(text('homelife.bookmarkSaved'));
        await loadAll(profileId);
      }
    } catch {
      setError('error.transport');
    } finally {
      setBusy(false);
    }
  }

  if (!desktop || !profileId) return null;

  return (
    <section className="setup home-window" aria-labelledby="home-window-title">
      <div className="panel-card">
        <div style={{display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '0.5rem'}}>
          <div>
            <h2 id="home-window-title" style={{margin: 0}}>
              {overview?.residentName ?? text('homelife.title')}
            </h2>
            <p className="muted" style={{margin: '0.2rem 0 0'}}>
              {text('homelife.state.' + (overview?.liveState ?? 'at_home'))}
              {overview?.humanName ? ` · ${text('homelife.housemate')}: ${overview.humanName}` : ''}
              {energy ? ` · ${text('budget.day')}: ${energy.dailyRemainingPct ?? '∞'}%` : ''}
              {ctxStatus ? ` · ${text('handoff.contextPill')}: ${ctxStatus.fillPct}%` : ''}
              {` · ${text('initiative.cyclesLabel')}: ${cyclesCompleted}`}
            </p>
            {lastActionSummary && (
              <p className="muted" style={{margin: '0.2rem 0 0', fontSize: '0.85rem'}}>
                <strong>{text('initiative.lastAction')}:</strong> {lastActionSummary}
                {nextWakeAt ? ` (${text('initiative.nextPulse')}: ${new Date(nextWakeAt).toLocaleTimeString()})` : ''}
              </p>
            )}
          </div>
          <div style={{display: 'flex', gap: '0.4rem', flexWrap: 'wrap', alignItems: 'center'}}>
            <label className="checkbox-inline" style={{marginRight: '0.25rem'}}>
              <input
                type="checkbox"
                checked={selfInitiative}
                disabled={busy}
                onChange={e => void updateInitiative(e.target.checked, pulseMinutes)}
              />
              {text('initiative.toggleLabel')}
            </label>
            {selfInitiative && (
              <select
                aria-label={text('onboarding.pulseIntervalLabel')}
                value={String(pulseMinutes)}
                disabled={busy}
                onChange={e => void updateInitiative(true, Number(e.target.value))}
              >
                <option value="15">15 min</option>
                <option value="30">30 min</option>
                <option value="45">45 min</option>
                <option value="60">60 min</option>
                <option value="180">3 h</option>
              </select>
            )}
            <button type="button" className="primary" disabled={busy} onClick={() => void wakeResidentNow()}>
              {text('initiative.wakeNowBtn')}
            </button>
            <button type="button" disabled={busy} onClick={() => void toggleWelcome()}>
              {text('homelife.welcomeBtn')}
            </button>
          </div>
        </div>

        {showRename && (
          <form onSubmit={e => void submitRename(e)} className="fields" style={{marginTop: '0.75rem'}}>
            <label>
              {text('homelife.newNameLabel')}
              <input value={newName} maxLength={128} required onChange={e => setNewName(e.target.value)} />
            </label>
            <div>
              <button type="submit" className="primary" disabled={busy || !newName.trim()}>
                {text('homelife.confirmRename')}
              </button>
            </div>
          </form>
        )}

        {showWelcome && welcomePrompt && (
          <pre className="panel-card muted" style={{whiteSpace: 'pre-wrap', marginTop: '0.75rem', fontSize: '0.88rem'}}>
            {welcomePrompt}
          </pre>
        )}
      </div>

      {error && <div role="alert" className="error">{text(error)}</div>}
      {notice && <div role="status" className="saved">{notice}</div>}
      {uncertainItems.length > 0 && (
        <div className="panel-card" style={{marginTop: '0.5rem', padding: '0.6rem 0.85rem'}}>
          <div style={{display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '0.5rem'}}>
            <span>
              <strong>{text('uncertain.badge')} ({uncertainItems.length})</strong>{' '}
              <span className="muted" style={{fontSize: '0.85rem'}}>— {text('uncertain.hint')}</span>
            </span>
            <button type="button" onClick={() => setShowUncertain(v => !v)}>
              {showUncertain ? '▲' : '▼'}
            </button>
          </div>
          {showUncertain && (
            <ul className="compact-list" style={{marginTop: '0.5rem'}}>
              {uncertainItems.map(item => (
                <li key={item.issueKey} style={{display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '0.5rem', flexWrap: 'wrap'}}>
                  <span>
                    <strong>[{item.kind}]</strong> {item.summary}{' '}
                    <span className="muted">({item.detail})</span>
                  </span>
                  <button type="button" disabled={busy} onClick={() => void resolveUncertain(item)}>
                    {text('uncertain.resolveBtn')}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      <div className="settings-tabs" role="tablist" aria-label={text('homelife.title')} style={{marginTop: '0.75rem'}}>
        <button type="button" role="tab" aria-selected={tab === 'timeline'} className={'settings-tab' + (tab === 'timeline' ? ' active' : '')} onClick={() => setTab('timeline')}>
          {text('timeline.tabTitle')} ({board.length + advisorLog.length + emailMessages.length + toolTimelineItems(toolResults, text).length})
        </button>
        <button type="button" role="tab" aria-selected={tab === 'board'} className={'settings-tab' + (tab === 'board' ? ' active' : '')} onClick={() => setTab('board')}>
          {text('homelife.tab.board')} ({board.length})
        </button>
        <button type="button" role="tab" aria-selected={tab === 'goals'} className={'settings-tab' + (tab === 'goals' ? ' active' : '')} onClick={() => setTab('goals')}>
          {text('goals.tabTitle')} ({goals.length})
        </button>
        <button type="button" role="tab" aria-selected={tab === 'advisor'} className={'settings-tab' + (tab === 'advisor' ? ' active' : '')} onClick={() => setTab('advisor')}>
          {text('advisorCorner.tabTitle')} ({advisorLog.length})
        </button>
        <button type="button" role="tab" aria-selected={tab === 'desk'} className={'settings-tab' + (tab === 'desk' ? ' active' : '')} onClick={() => setTab('desk')}>
          {text('homelife.tab.desk')} ({desk.length})
        </button>
        <button type="button" role="tab" aria-selected={tab === 'bookmarks'} className={'settings-tab' + (tab === 'bookmarks' ? ' active' : '')} onClick={() => setTab('bookmarks')}>
          {text('homelife.tab.bookmarks')} ({bookmarks.length})
        </button>
        <button type="button" role="tab" aria-selected={tab === 'continuity'} className={'settings-tab' + (tab === 'continuity' ? ' active' : '')} onClick={() => setTab('continuity')}>
          {text('handoff.tabTitle')} ({handoffs.length})
        </button>
      </div>

      {tab === 'timeline' && (() => {
        const unified: TimelineItem[] = [
          ...toolTimelineItems(toolResults, text),
          ...chatJournal.map(e=>({id:e.sourceId,createdAt:e.createdAt,
            authorLabel:e.author==='human'?overview?.humanName||text('homelife.authorHuman'):overview?.residentName||text('homelife.authorResident'),
            tag:text('timeline.conversation'),urgentBadge:false,urgentReason:'',body:e.content,
            links:[{sourceId:e.sourceId,title:text('timeline.openSource')}]})),
          ...board.map(n => ({
            id: 'b-' + n.id,
            createdAt: n.createdAt,
            authorLabel: n.author === 'human' ? (overview?.humanName || text('homelife.authorHuman')) : (overview?.residentName || text('homelife.authorResident')),
            tag: text('homelife.tab.board'),
            urgentBadge: false,
            urgentReason: '' as string,
            body: n.body,
          })),
          ...advisorLog.map(e => ({
            id: 'a-' + e.id,
            createdAt: e.createdAt,
            authorLabel: e.author === 'advisor' ? text('advisorCorner.authorAdvisor') : (overview?.residentName || text('advisorCorner.authorResident')),
            tag: e.decision,
            urgentBadge: e.priority === 'urgent',
            urgentReason: e.urgentReason || '',
            body: [e.assessment, e.message].filter(Boolean).join(' — '),
          })),
          ...emailMessages.map(m => ({
            id: 'e-' + m.id,
            createdAt: m.createdAt,
            authorLabel: m.direction === 'outbound'
              ? `${overview?.residentName || text('homelife.authorResident')} → ${m.peerAddress}`
              : `${m.peerAddress} → ${overview?.residentName || text('homelife.authorResident')}`,
            tag: `${text('channels.emailTitle')} · ${text('email.status.' + m.deliveryStatus)}`,
            urgentBadge: false,
            urgentReason: '' as string,
            body: `${m.subject}: ${m.body}`,
            detail: m.statusDetail,
          })),
        ].sort((a, b) => (b.createdAt || '').localeCompare(a.createdAt || ''));

        return (
          <div className="panel-card" style={{marginTop: '0.5rem'}}>
            <p className="muted">{text('timeline.hint')}</p>
            {openedSource&&<section aria-label={text('timeline.source')}>
              <strong>{openedSource.title}</strong><pre style={{whiteSpace:'pre-wrap'}}>{openedSource.content}</pre>
              <button type="button" onClick={()=>setOpenedSource(null)}>{text('action.close')}</button>
            </section>}
            <form onSubmit={e => void postNote(e)} className="fields" style={{marginTop: '0.5rem'}}>
              <label>
                {text('homelife.boardLabel')}
                <textarea rows={2} value={noteBody} maxLength={4000} placeholder={text('homelife.boardPlaceholder')} onChange={e => setNoteBody(e.target.value)} />
              </label>
              <div>
                <button type="submit" className="primary" disabled={posting || !noteBody.trim()}>
                  {text('homelife.boardPost')}
                </button>
              </div>
            </form>
            {unified.length === 0 ? (
              <p className="muted" style={{marginTop: '0.75rem'}}>{text('timeline.empty')}</p>
            ) : (
              <ul className="compact-list" style={{marginTop: '0.75rem'}}>
                {unified.map(item => (
                  <li key={item.id} data-task-id={item.taskId}>
                    <strong>{item.authorLabel}</strong>{' '}
                    {item.urgentBadge && (
                      <span className="pill" style={{marginRight: '0.35rem', fontWeight: 600}}>
                        [{text('advisorCorner.priorityUrgent')}]
                      </span>
                    )}
                    <span className="muted">[{item.tag}{item.createdAt ? ` · ${item.createdAt.slice(0, 16).replace('T', ' ')}` : ''}]</span>: {item.body}
                    {item.detail && <p className="muted">{item.detail}</p>}
                    {item.excerpt && <p>{item.excerpt}</p>}
                    {item.links && item.links.length > 0 && (
                      <ul>
                        {item.links.map((link, index) => {
                          const href = safeResultUrl(link.url);
                          return <li key={index}>{link.sourceId
                            ? <button type="button" className="link-button" onClick={()=>void openSource(link.sourceId!)}>{link.title||text('timeline.openSource')}</button>
                            : href
                            ? <a href={href} target="_blank" rel="noopener noreferrer">{link.title || href}</a>
                            : link.title || text('engine.resultUnavailable')}</li>;
                        })}
                      </ul>
                    )}
                    {item.urgentBadge && item.urgentReason && (
                      <div className="muted" style={{fontSize: '0.85rem'}}>
                        {text('advisorCorner.urgentReasonLabel')}: {item.urgentReason}
                      </div>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>
        );
      })()}

      {tab === 'board' && (
        <div className="panel-card" style={{marginTop: '0.5rem'}}>
          <form onSubmit={e => void postNote(e)} className="fields">
            <label>
              {text('homelife.boardLabel')}
              <textarea rows={2} value={noteBody} maxLength={4000} placeholder={text('homelife.boardPlaceholder')} onChange={e => setNoteBody(e.target.value)} />
            </label>
            <div>
              <button type="submit" className="primary" disabled={posting || !noteBody.trim()}>
                {text('homelife.boardPost')}
              </button>
            </div>
          </form>
          {board.length === 0 ? (
            <p className="muted" style={{marginTop: '0.75rem'}}>{text('homelife.boardEmpty')}</p>
          ) : (
            <ul className="compact-list" style={{marginTop: '0.75rem'}}>
              {board.map(n => (
                <li key={n.id}>
                  <strong>{n.author === 'human' ? (overview?.humanName || text('homelife.authorHuman')) : (overview?.residentName || text('homelife.authorResident'))}:</strong>{' '}
                  {n.body}{' '}
                  <span className="muted">({n.status})</span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {tab === 'goals' && (
        <div className="panel-card" style={{marginTop: '0.5rem'}}>
          <p className="muted">{text('goals.hint')}</p>
          {goals.length === 0 ? (
            <p className="muted" style={{marginTop: '0.75rem'}}>{text('goals.empty')}</p>
          ) : (
            <ul className="compact-list" style={{marginTop: '0.75rem'}}>
              {goals.map(g => (
                <li key={g.id}>
                  <strong>{g.title}</strong>{' '}
                  <span className="muted">[{g.status === 'done' ? text('goals.status.done') : text('goals.status.open')}]</span>
                  {g.notes && <div className="muted">{g.notes}</div>}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {tab === 'advisor' && (
        <div className="panel-card" style={{marginTop: '0.5rem'}}>
          <p className="muted">{text('advisorCorner.hint')}</p>
          <div style={{marginTop: '0.5rem'}}>
            <button type="button" className="primary" disabled={busy} onClick={() => void runAdvisorCheck()}>
              {text('advisorCorner.runNowBtn')}
            </button>
          </div>
          {advisorLog.length === 0 ? (
            <p className="muted" style={{marginTop: '0.75rem'}}>{text('advisorCorner.empty')}</p>
          ) : (
            <ul className="compact-list" style={{marginTop: '0.75rem'}}>
              {advisorLog.map(entry => (
                <li key={entry.id}>
                  <strong>{entry.author === 'advisor' ? text('advisorCorner.authorAdvisor') : (overview?.residentName || text('advisorCorner.authorResident'))}</strong>{' '}
                  {entry.priority === 'urgent' && (
                    <span className="pill" style={{marginRight: '0.35rem', fontWeight: 600}}>
                      [{text('advisorCorner.priorityUrgent')}]
                    </span>
                  )}
                  <span className="muted">[{entry.decision}]</span>
                  {entry.assessment && <>: {entry.assessment}</>}
                  {entry.message && <div className="muted">{entry.message}</div>}
                  {entry.priority === 'urgent' && entry.urgentReason && (
                    <div className="muted" style={{fontSize: '0.85rem'}}>
                      {text('advisorCorner.urgentReasonLabel')}: {entry.urgentReason}
                    </div>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {tab === 'desk' && (
        <div className="panel-card" style={{marginTop: '0.5rem'}}>
          {desk.length === 0 ? (
            <p className="muted">{text('homelife.deskEmpty')}</p>
          ) : (
            <ul className="compact-list">
              {desk.map(f => (
                <li key={f.fileName}>
                  <strong>{f.fileName}</strong> <span className="muted">({f.sizeBytes} B)</span>
                  <div className="muted">{f.preview}</div>
                </li>
              ))}
            </ul>
          )}
          <details style={{marginTop: '0.75rem'}}>
            <summary className="muted" style={{cursor: 'pointer'}}>{text('homelife.deskAddToggle')}</summary>
            <form onSubmit={e => void saveDeskFile(e)} className="fields" style={{marginTop: '0.5rem'}}>
              <label>{text('homelife.deskFileName')}
                <input value={deskFileName} maxLength={120} placeholder="notes.md" onChange={e => setDeskFileName(e.target.value)} />
              </label>
              <label>{text('homelife.deskContent')}
                <textarea rows={3} value={deskContent} onChange={e => setDeskContent(e.target.value)} />
              </label>
              <div>
                <button type="submit" className="primary" disabled={busy || !deskFileName.trim()}>
                  {text('homelife.deskSave')}
                </button>
              </div>
            </form>
          </details>
        </div>
      )}

      {tab === 'bookmarks' && (
        <div className="panel-card" style={{marginTop: '0.5rem'}}>
          {bookmarks.length === 0 ? (
            <p className="muted">{text('homelife.bookmarksEmpty')}</p>
          ) : (
            <ul className="compact-list">
              {bookmarks.map(b => (
                <li key={b.id}>
                  <strong>{b.title}</strong> <span className="muted">[{b.kind}]</span> <code>{b.url}</code>
                </li>
              ))}
            </ul>
          )}
          <details style={{marginTop: '0.75rem'}}>
            <summary className="muted" style={{cursor: 'pointer'}}>{text('homelife.bookmarksAddToggle')}</summary>
            <form onSubmit={e => void saveBookmark(e)} className="fields" style={{marginTop: '0.5rem'}}>
              <label>{text('homelife.bookmarkTitle')}
                <input value={bmkTitle} maxLength={200} placeholder="Open Agent Forum" onChange={e => setBmkTitle(e.target.value)} />
              </label>
              <label>{text('homelife.bookmarkUrl')}
                <input type="url" value={bmkUrl} maxLength={1024} placeholder="https://…" onChange={e => setBmkUrl(e.target.value)} />
              </label>
              <label>{text('homelife.bookmarkKind')}
                <select value={bmkKind} onChange={e => setBmkKind(e.target.value as 'forum' | 'rss' | 'article' | 'agent_directory')}>
                  <option value="forum">forum</option>
                  <option value="agent_directory">agent_directory</option>
                  <option value="rss">rss</option>
                  <option value="article">article</option>
                </select>
              </label>
              <div>
                <button type="submit" className="primary" disabled={busy || !bmkTitle.trim() || !bmkUrl.trim()}>
                  {text('homelife.bookmarkSave')}
                </button>
              </div>
            </form>
          </details>
        </div>
      )}

      {tab === 'continuity' && (
        <div className="panel-card" style={{marginTop: '0.5rem'}}>
          <p className="muted">{text('handoff.hint')}</p>
          {ctxStatus && (
            <p className="muted">
              <strong>{text('handoff.contextPill')}:</strong> {ctxStatus.usedTokens} / {ctxStatus.contextWindowTokens} tok ({ctxStatus.fillPct}% · {ctxStatus.status})
            </p>
          )}
          {handoffs.length === 0 ? (
            <p className="muted">{text('handoff.empty')}</p>
          ) : (
            <ul className="compact-list">
              {handoffs.map(h => (
                <li key={h.id}>
                  <strong>{h.currentTask}</strong> → {h.nextStep}{' '}
                  {h.dailyDeskFile && <code>{h.dailyDeskFile}</code>}
                </li>
              ))}
            </ul>
          )}
          <details style={{marginTop: '0.75rem'}}>
            <summary className="muted" style={{cursor: 'pointer'}}>{text('handoff.createToggle')}</summary>
            <form onSubmit={e => void createHandoff(e)} className="fields" style={{marginTop: '0.5rem'}}>
              <label>{text('handoff.currentTask')}
                <input value={handoffTask} maxLength={512} onChange={e => setHandoffTask(e.target.value)} />
              </label>
              <label>{text('handoff.nextStep')}
                <input value={handoffNext} maxLength={512} onChange={e => setHandoffNext(e.target.value)} />
              </label>
              <div>
                <button type="submit" className="primary" disabled={busy || !handoffTask.trim() || !handoffNext.trim()}>
                  {text('handoff.createBtn')}
                </button>
              </div>
            </form>
          </details>
        </div>
      )}
    </section>
  );
}
