// @vitest-environment jsdom
import {act} from 'react';
import {createRoot, type Root} from 'react-dom/client';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import {Client} from '../src/ipc/client';
import {SkillsPanel} from '../src/ui/SkillsPanel';
import {PanelErrorBoundary} from '../src/ui/PanelErrorBoundary';
import {ChatPanel, type ChatAttempt} from '../src/ui/ChatPanel';
import {MemoryPanel, type MemoryAttempt} from '../src/ui/MemoryPanel';

const flush = () => new Promise(r => setTimeout(r, 30));

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  host.remove();
});

const mkClient = (fn: (req: any) => unknown) => new Client({
  mode: 'desktop',
  subscribe: async () => () => {},
  dispatch: async <T,>(req: any) => ({
    contractVersion: 1 as const,
    requestId: req.requestId,
    ok: true as const,
    result: fn(req) as T,
  }),
});

describe('Paczka 1 — Sprawna obsługa (Skills, Live Chat, Memory settings)', () => {
  it('A1: SkillsPanel renders legacy skills without grantedCapabilities without crashing, and PanelErrorBoundary isolates errors', async () => {
    const client = mkClient(req => {
      if (req.command === 'profile.list') {
        return {items: [{id: 'p1', displayName: 'Mika', status: 'ready', revision: 1, mode: 'standard'}], nextCursor: ''};
      }
      if (req.command === 'skills.list') {
        // Simulate legacy skill missing grantedCapabilities & requestedCapabilities
        return {
          profileId: 'p1',
          items: [{
            id: 'legacy-starter-1',
            revision: 1,
            name: 'Legacy Forum Discovery',
            description: 'Old starter skill',
            instructions: 'Search forums',
            instructionsSha256: 'abc',
            source: 'advisor_approved',
            enabled: true,
            createdAt: '2026-11-29T00:00:00Z',
            updatedAt: '2026-11-29T00:00:00Z',
          }],
        };
      }
      return {};
    });

    await act(async () => {
      root.render(<SkillsPanel client={client} locale="en" desktop initialProfileId="p1" />);
      await flush();
    });
    await act(async () => { await flush(); });
    expect(host.textContent).toContain('Legacy Forum Discovery');
    expect(host.textContent).toContain('none');

    // Verify PanelErrorBoundary isolates a crashing child while keeping sibling UI alive
    function Boom(): never {
      throw new Error('simulated panel crash');
    }
    const origError = console.error;
    console.error = () => {};
    try {
      await act(async () => {
        root.render(
          <div>
            <span data-testid="sibling">App Shell Alive</span>
            <PanelErrorBoundary locale="en"><Boom /></PanelErrorBoundary>
          </div>
        );
      });
    } finally {
      console.error = origError;
    }
    expect(host.textContent).toContain('App Shell Alive');
    expect(host.textContent).toContain('This panel encountered an unexpected error');
  });

  it('A2: Compact ChatPanel auto-initializes conservative default contextTokens so user can send "Jak tam?" immediately', async () => {
    let contextTokens = 0;
    const sent: string[] = [];
    const client = mkClient(req => {
      switch (req.command) {
        case 'conversation.messages.list':
          return {items: [], nextCursor: ''};
        case 'conversation.chat.latest':
          return {found: false};
        case 'chat.settings.get':
          return {
            routeId: 'r1', routeRevision: 1, modelId: 'gpt-4o-mini',
            contextTokens, source: 'user_declared', measurement: 'utf8_bytes_estimate',
            outputTokens: 1024, inputReserveTokens: 512,
          };
        case 'chat.settings.set':
          contextTokens = Number(req.payload.contextTokens);
          return {
            routeId: 'r1', routeRevision: 2, modelId: 'gpt-4o-mini',
            contextTokens, source: 'user_declared', measurement: 'utf8_bytes_estimate',
            outputTokens: 1024, inputReserveTokens: 512,
          };
        case 'chat.vision.get':
          return {
            routeId: 'r1', routeRevision: 2, modelId: 'gpt-4o-mini',
            policyRevision: 0, scopeId: 's1', support: 'unknown', source: 'unconfigured',
          };
        case 'chat.send':
          sent.push(String(req.payload.content));
          return {operation: {id: 'op1', revision: 1, status: 'complete', physicalCallCount: 1}};
        case 'conversation.get':
          return {id: 'c1', profileId: 'p1', revision: 2, draftText: '', language: 'pl', title: 'Chat', status: 'open'};
        default:
          return {};
      }
    });

    const attempts = new Map<string, ChatAttempt>();
    await act(async () => {
      root.render(
        <ChatPanel
          client={client}
          locale="pl"
          compact
          record={{id: 'c1', profileId: 'p1', revision: 1, draftText: 'Jak tam?', language: 'pl', title: 'Chat', status: 'open'}}
          draft="Jak tam?"
          attempts={attempts}
          onAccepted={() => {}}
          onRecord={() => {}}
        />
      );
      await flush();
    });

    expect(contextTokens).toBe(32768);
    const sendBtn = Array.from(host.querySelectorAll('button')).find(b => b.className.includes('primary')) as HTMLButtonElement;
    expect(sendBtn).toBeTruthy();
    expect(sendBtn.disabled).toBe(false);

    await act(async () => {
      sendBtn.click();
      await flush();
    });
    expect(sent).toEqual(['Jak tam?']);
  });

  it('A3: MemoryPanel explains why Save is blocked when Scribe is missing, then saves cleanly and shows confirmation', async () => {
    let savedMode = 'automatic';
    let savedCap = 300;
    const client = mkClient(req => {
      const mkView = () => ({
        record: {id: 'working-p1', revision: 1, state: 'empty'},
        profileRevision: 2,
        capacityPolicy: {kind: 'bounded', tokens: savedCap},
        scribeMode: savedMode,
        scopeId: 'scope-1',
        primary: {id: 'r1', revision: 1, modelId: 'gpt-4o-mini', contextTokens: 0, verified: true},
        attempts: [],
        decisions: [],
        proposals: [],
        formatRepairCount: 0,
      });
      if (req.command === 'memory.working.get') return mkView();
      if (req.command === 'memory.settings.set') {
        savedMode = req.payload.scribeMode;
        savedCap = req.payload.capacityPolicy.tokens ?? savedCap;
        return mkView();
      }
      return {};
    });

    const attempts = new Map<string, MemoryAttempt>();
    await act(async () => {
      root.render(
        <MemoryPanel
          client={client}
          locale="en"
          profileId="p1"
          conversationId=""
          attempts={attempts}
          settingsOnly
        />
      );
      await flush();
    });

    // Save is blocked because scribeMode is 'automatic' with no Scribe route -> explicit hint shown!
    expect(host.textContent).toContain('no verified Scribe model is assigned');
    const saveBtn = Array.from(host.querySelectorAll('button')).find(b => b.textContent === 'Save memory settings') as HTMLButtonElement;
    expect(saveBtn.disabled).toBe(true);

    // Switch proposer to 'disabled' (Primary proposes and separately decides) -> Save becomes enabled!
    const select = host.querySelector('select[aria-label="Proposer"]') as HTMLSelectElement;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!;
      setter.call(select, 'disabled');
      select.dispatchEvent(new Event('change', {bubbles: true}));
      await flush();
    });
    expect(saveBtn.disabled).toBe(false);

    await act(async () => {
      saveBtn.click();
      await flush();
    });
    expect(savedMode).toBe('disabled');
    expect(host.textContent).toContain('Memory settings saved.');
  });
});
