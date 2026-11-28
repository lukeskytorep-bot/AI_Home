import {afterEach, beforeEach, expect, it, vi} from 'vitest';
import {act} from 'react';
import {createRoot, type Root} from 'react-dom/client';
import {Client} from '../src/ipc/client';
import type {Request, Response, Transport} from '../src/domain/types';
import {InnateSensesBar, readInnateSenses} from '../src/ui/InnateSensesBar';
import {AutonomyAdvisorPanel} from '../src/ui/AutonomyAdvisorPanel';
import {McpPanel} from '../src/ui/McpPanel';
import {ChannelsPanel} from '../src/ui/ChannelsPanel';
import {App} from '../src/ui/App';
import {browserTransport} from '../src/ipc/browser';

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn()}));
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

it('computes local time and day part accurately in readInnateSenses', () => {
  expect(readInnateSenses(new Date(2026, 10, 27, 8, 5)).dayPart).toBe('morning');
  expect(readInnateSenses(new Date(2026, 10, 27, 14, 30)).dayPart).toBe('day');
  expect(readInnateSenses(new Date(2026, 10, 27, 20, 0)).dayPart).toBe('evening');
  expect(readInnateSenses(new Date(2026, 10, 27, 2, 15)).dayPart).toBe('night');
});

it('renders InnateSensesBar in Polish and English and exposes 6 tabbed Settings including Autonomy & Advisor', async () => {
  await act(async () => root.render(<InnateSensesBar locale="pl"/>));
  expect(host.querySelector('.senses-bar')).not.toBeNull();
  expect(host.textContent).toContain('Online');

  await act(async () => root.render(<App transport={browserTransport()}/>));
  expect(host.querySelector('.workspace-switch')).toBeNull();
  expect(host.querySelector('header .senses-bar')).not.toBeNull();

  const settingsBtn = host.querySelector<HTMLButtonElement>('header button[data-nav="settings"]')!;
  await act(async () => settingsBtn.click());
  const tabs = [...host.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
  expect(tabs.map(t => t.textContent)).toEqual([
    'Appearance & language',
    'Residents & models',
    'Autonomy & Advisor',
    'Senses & MCP',
    'Skills',
    'Backup & diagnostics',
  ]);

  await act(async () => tabs[2].click());
  expect(host.textContent).toContain('Autonomy & Advisor');

  await act(async () => tabs[3].click());
  expect(host.textContent).toContain('Innate senses');

  const diagLink = host.querySelector<HTMLAnchorElement>('a.settings-jump')!;
  await act(async () => diagLink.click());
  expect(tabs[5].getAttribute('aria-selected')).toBe('true');
});

it('submits a Skill to the Advisor in Autonomous + Advisor mode and pre-fills 1-click Sense Catalog presets', async () => {
  const requests: Request[] = [];
  const transport: Transport = {
    mode: 'desktop',
    subscribe: async () => () => {},
    async dispatch<T>(r: Request): Promise<Response<T>> {
      requests.push(r);
      let result: unknown;
      switch (r.command) {
        case 'profile.list':
          result = {items: [{id: 'p1', displayName: 'Nemo', status: 'ready'}], nextCursor: ''};
          break;
        case 'autonomous.instance.list':
          result = {items: []};
          break;
        case 'mcp.server.list':
          result = {profileId: 'p1', items: []};
          break;
        case 'skills.autonomy.policy.get':
          result = {profileId: 'p1', policy: {revision: 0, autonomyLevel: 'initiative', allowedAutoCapabilities: ['read_context', 'draft_only']}};
          break;
        case 'skills.autonomy.policy.set':
          result = {profileId: 'p1', policy: {revision: 1, ...r.payload}};
          break;
        case 'passport.get':
          result = {profileId: 'p1', exists: false, passport: null};
          break;
        case 'passport.create':
          result = {profileId: 'p1', passport: {did: 'did:key:aihome-p256-abcdef123456', label: 'Nemo', algorithm: 'ecdsa-p256-sha256', publicKeyFingerprint: 'a'.repeat(64), createdAt: '2026-11-28T00:00:00Z'}};
          break;
        case 'a2a.message.list':
          result = {profileId: 'p1', items: []};
          break;
        case 'email.account.list':
          result = {profileId: 'p1', items: [], onlineStatusKnown: false};
          break;
        case 'skills.advisor.review':
          result = {
            profileId: 'p1',
            verdict: 'approved',
            advisorNotes: ['Advisor verified instructions, privacy boundaries, and capability scope.'],
            approvedCapabilities: ['read_context', 'draft_only'],
            activated: true,
            skill: {id: 'skill_1', name: String(r.payload.name), source: 'advisor_approved', enabled: true},
          };
          break;
        default:
          throw Error('Unexpected ' + r.command);
      }
      return {contractVersion: 1, requestId: r.requestId, ok: true, result: structuredClone(result) as T};
    },
  };

  const client = new Client(transport);
  await act(async () => root.render(<AutonomyAdvisorPanel client={client} locale="en" desktop initialProfileId="p1"/>));

  const levelRadio = host.querySelector<HTMLInputElement>('input[value="autonomous_advisor"]')!;
  await act(async () => { levelRadio.click(); });

  const savePolBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Save autonomy policy')!;
  await act(async () => savePolBtn.click());
  expect(requests.some(r => r.command === 'skills.autonomy.policy.set' && r.payload.autonomyLevel === 'autonomous_advisor')).toBe(true);

  const nameInput = host.querySelector<HTMLInputElement>('form input:not([type=checkbox]):not([type=radio])')!;
  const instrArea = host.querySelector<HTMLTextAreaElement>('form textarea')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(nameInput, 'Morning Digest');
    nameInput.dispatchEvent(new Event('input', {bubbles: true}));
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(instrArea, 'Summarize open research questions safely.');
    instrArea.dispatchEvent(new Event('input', {bubbles: true}));
  });

  const submitBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Submit for Advisor review')!;
  await act(async () => submitBtn.click());
  expect(requests.some(r => r.command === 'skills.advisor.review' && r.payload.autonomyLevel === 'autonomous_advisor')).toBe(true);
  expect(host.textContent).toContain('Advisor verdict: Approved');
  expect(host.textContent).toContain('Auto-activated');

  // Test 1-click Sense Catalog preset in McpPanel.
  await act(async () => root.render(<McpPanel client={client} locale="en" desktop initialProfileId="p1"/>));
  const searxBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('SearXNG (Local)'))!;
  await act(async () => searxBtn.click());
  const endpointInput = host.querySelector<HTMLInputElement>('input[type="url"]')!;
  expect(endpointInput.value).toBe('http://127.0.0.1:8080/mcp');

  // Test ChannelsPanel P-256 Passport creation.
  await act(async () => root.render(<ChannelsPanel client={client} locale="en" desktop profileId="p1"/>));
  const passBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Generate P-256 Passport')!;
  await act(async () => passBtn.click());
  expect(host.textContent).toContain('did:key:aihome-p256-abcdef123456');
});
