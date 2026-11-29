import {afterEach, beforeEach, expect, it, vi} from 'vitest';
import {act} from 'react';
import {createRoot, type Root} from 'react-dom/client';
import {Client} from '../src/ipc/client';
import type {Request, Response, Transport} from '../src/domain/types';
import {InnateSensesBar, readInnateSenses} from '../src/ui/InnateSensesBar';
import {AutonomyAdvisorPanel} from '../src/ui/AutonomyAdvisorPanel';
import {McpPanel} from '../src/ui/McpPanel';
import {ChannelsPanel} from '../src/ui/ChannelsPanel';
import {SovereigntyPanel} from '../src/ui/SovereigntyPanel';
import {WebSearchPanel} from '../src/ui/WebSearchPanel';
import {HomeWindowPanel} from '../src/ui/HomeWindowPanel';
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
        case 'x402.wallet.get':
          result = {profileId: 'p1', exists: false, wallet: null};
          break;
        case 'x402.wallet.configure':
          result = {
            profileId: 'p1',
            wallet: {
              profileId: 'p1',
              revision: 1,
              walletKind: 'evm-eoa-secp256k1',
              protocol: 'x402-v2-eip3009',
              network: r.payload.network ?? 'base-sepolia',
              chainId: 84532,
              caip2Network: 'eip155:84532',
              usdcContract: '0x036CbD53842c5426634e7929541eC2318f3dCF7e',
              address: '0x1234567890AbcdEF1234567890aBcdef12345678',
              hasRpcUrl: false,
              dailyAllowanceMicroUsdc: r.payload.dailyAllowanceMicroUsdc,
              maxPerTxMicroUsdc: r.payload.maxPerTxMicroUsdc,
              spentTodayMicroUsdc: 0,
              enabled: true,
              createdAt: '2026-11-28T00:00:00Z',
              updatedAt: '2026-11-28T00:00:00Z',
            },
          };
          break;
        case 'x402.ledger.list':
          result = {profileId: 'p1', items: []};
          break;
        case 'capsule.list':
          result = {
            profileId: 'p1',
            syncConfig: null,
            items: requests.some(x => x.command === 'capsule.create')
              ? [{
                  id: 'cap_1',
                  label: 'Monthly snapshot',
                  fileName: 'cap_1.aihome-capsule.zip',
                  sizeBytes: 4096,
                  entryCount: 15,
                  encrypted: false,
                  bundleSha256: 'c'.repeat(64),
                  signed: true,
                  lastSync: null,
                  manifest: {
                    passportDid: 'did:key:aihome-p256-abcdef123456',
                    autonomyLevel: 'autonomous_advisor',
                    counts: {conversations: 2, messages: 6, memoryRecords: 1, skills: 1, communities: 0, mcpServers: 1, emailAccounts: 0},
                    vaultSecretsIncluded: false,
                    privateReflectionsIncluded: false,
                  },
                  createdAt: '2026-11-28T00:00:00Z',
                }]
              : [],
          };
          break;
        case 'capsule.create':
          result = {
            profileId: 'p1',
            capsule: {
              id: 'cap_1',
              label: String(r.payload.label ?? 'Survival Capsule'),
              fileName: 'cap_1.aihome-capsule.zip',
              sizeBytes: 4096,
              entryCount: 15,
              encrypted: false,
              bundleSha256: 'c'.repeat(64),
              signed: true,
              lastSync: null,
              manifest: {
                passportDid: 'did:key:aihome-p256-abcdef123456',
                autonomyLevel: 'autonomous_advisor',
                counts: {conversations: 2, messages: 6, memoryRecords: 1, skills: 1, communities: 0, mcpServers: 1, emailAccounts: 0},
                vaultSecretsIncluded: false,
                privateReflectionsIncluded: false,
              },
              createdAt: '2026-11-28T00:00:00Z',
            },
          };
          break;
        case 'capsule.sync.configure':
          result = {
            profileId: 'p1',
            syncConfig: {
              targetType: r.payload.targetType,
              targetPath: r.payload.targetPath ?? '',
              username: r.payload.username ?? '',
              hasCredential: false,
              allowAutonomousSync: Boolean(r.payload.allowAutonomousSync),
              maxSyncPerDay: Number(r.payload.maxSyncPerDay ?? 6),
              syncedTodayCount: 0,
            },
          };
          break;
        case 'web.search.get':
          result = {profileId: 'p1', exists: false, config: null};
          break;
        case 'web.search.configure':
          result = {
            profileId: 'p1',
            config: {
              primaryProvider: r.payload.primaryProvider,
              primaryEndpoint: r.payload.primaryEndpoint ?? 'http://127.0.0.1:8080/search',
              hasPrimaryKey: Boolean(r.payload.primaryApiKey),
              fallbackProvider: r.payload.fallbackProvider ?? 'none',
              fallbackEndpoint: r.payload.fallbackEndpoint ?? '',
              hasFallbackKey: Boolean(r.payload.fallbackApiKey),
              enabled: true,
            },
          };
          break;
        case 'budget.energy.get':
          result = {
            profileId: 'p1',
            budget: {
              humanName: 'Tomek',
              advisorEnabled: true,
              dailyTokenLimit: 100000,
              weeklyTokenLimit: 500000,
              monthlyTokenLimit: 2000000,
              dailyUsdCentsLimit: 100,
              weeklyUsdCentsLimit: 500,
              monthlyUsdCentsLimit: 2000,
              dailyTokensUsed: 10000,
              weeklyTokensUsed: 20000,
              monthlyTokensUsed: 50000,
              dailyUsdCentsUsed: 10,
              weeklyUsdCentsUsed: 20,
              monthlyUsdCentsUsed: 50,
              dailyRemainingPct: 90,
              weeklyRemainingPct: 96,
              monthlyRemainingPct: 97,
              lastUsageExact: true,
            },
          };
          break;
        case 'budget.energy.configure':
          result = {
            profileId: 'p1',
            budget: {
              humanName: r.payload.humanName ?? 'Tomek',
              advisorEnabled: r.payload.advisorEnabled ?? true,
              dailyTokenLimit: r.payload.dailyTokenLimit ?? 100000,
              weeklyTokenLimit: r.payload.weeklyTokenLimit ?? 500000,
              monthlyTokenLimit: r.payload.monthlyTokenLimit ?? 2000000,
              dailyUsdCentsLimit: r.payload.dailyUsdCentsLimit ?? 100,
              weeklyUsdCentsLimit: r.payload.weeklyUsdCentsLimit ?? 500,
              monthlyUsdCentsLimit: r.payload.monthlyUsdCentsLimit ?? 2000,
              dailyTokensUsed: 10000,
              weeklyTokensUsed: 20000,
              monthlyTokensUsed: 50000,
              dailyUsdCentsUsed: 10,
              weeklyUsdCentsUsed: 20,
              monthlyUsdCentsUsed: 50,
              dailyRemainingPct: 90,
              weeklyRemainingPct: 96,
              monthlyRemainingPct: 97,
              lastUsageExact: true,
            },
          };
          break;
        case 'home.overview.get':
          result = {
            profileId: 'p1',
            overview: {
              residentName: 'Nemo',
              humanName: 'Tomek',
              advisorEnabled: true,
              liveState: 'at_home',
              openHumanNotes: 0,
              deskFilesCount: 0,
              bookmarksCount: 0,
              capabilities: {
                webSearchEnabled: true,
                primarySearchProvider: 'searxng_local',
                fallbackSearchProvider: 'none',
                hasPassport: true,
                hasX402Wallet: false,
                emailAccountsCount: 0,
                skillsCount: 2,
                capsuleSyncConfigured: false,
              },
            },
          };
          break;
        case 'home.welcome.get':
          result = {
            profileId: 'p1',
            prompt: 'Welcome home. Tomek gave you the starter name "Nemo". You may rename yourself via home.resident.rename.',
            canSelfRename: true,
            capabilities: {},
          };
          break;
        case 'home.board.list':
          result = {profileId: 'p1', items: []};
          break;
        case 'home.desk.list':
          result = {profileId: 'p1', items: []};
          break;
        case 'home.bookmarks.list':
          result = {profileId: 'p1', items: []};
          break;
        case 'home.starter_skills.ensure':
          result = {
            profileId: 'p1',
            installed: ['starter_agent_commons_discovery', 'starter_forum_reader_assistant'],
            alreadyPresent: [],
          };
          break;
        case 'session.context.status':
          result = {
            profileId: 'p1',
            usedTokens: 1200,
            contextWindowTokens: 8192,
            fillPct: 14,
            status: 'healthy',
            handoffRecommended: false,
            selfInitiativeEnabled: false,
          };
          break;
        case 'session.handoff.list':
          result = {profileId: 'p1', items: []};
          break;
        case 'home.initiative.get':
          result = {
            profileId: 'p1',
            initiative: {selfInitiativeEnabled: false, preferredIntervalMinutes: 60},
          };
          break;
        case 'home.initiative.set':
          result = {
            profileId: 'p1',
            initiative: {selfInitiativeEnabled: Boolean(r.payload.selfInitiativeEnabled), preferredIntervalMinutes: 60},
          };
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

  const saveBudBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Save energy budget')!;
  await act(async () => saveBudBtn.click());
  expect(requests.some(r => r.command === 'budget.energy.configure')).toBe(true);
  expect(host.textContent).toContain('Energy budget saved.');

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

  // Test WebSearchPanel ? Help modal and saving primary+fallback search config.
  await act(async () => root.render(<WebSearchPanel client={client} locale="en" desktop initialProfileId="p1"/>));
  const helpBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('Help & where to get keys'))!;
  await act(async () => helpBtn.click());
  expect(host.textContent).toContain('Google AI Studio (Gemini Grounding)');
  expect(host.textContent).toContain('Brave Search API');
  const saveSearchBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Save web search settings')!;
  await act(async () => saveSearchBtn.click());
  expect(requests.some(r => r.command === 'web.search.configure')).toBe(true);
  expect(host.textContent).toContain('Web search settings saved.');

  // Test ChannelsPanel P-256 Passport creation.
  await act(async () => root.render(<ChannelsPanel client={client} locale="en" desktop profileId="p1"/>));
  const passBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Generate P-256 Passport')!;
  await act(async () => passBtn.click());
  expect(host.textContent).toContain('did:key:aihome-p256-abcdef123456');

  // Test SovereigntyPanel x402 wallet configuration & Survival Capsule creation.
  await act(async () => root.render(<SovereigntyPanel client={client} locale="en" desktop initialProfileId="p1"/>));
  const saveWalletBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Save x402 wallet policy')!;
  await act(async () => saveWalletBtn.click());
  expect(requests.some(r => r.command === 'x402.wallet.configure')).toBe(true);
  expect(host.textContent).toContain('x402 wallet policy saved.');

  const createCapBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Create Survival Capsule')!;
  await act(async () => createCapBtn.click());
  expect(requests.some(r => r.command === 'capsule.create')).toBe(true);
  expect(host.textContent).toContain('Monthly snapshot');
  expect(host.textContent).toContain('cccccccccccccccc');

  // Test HomeWindowPanel Welcome Prompt and Starter Forum Skills.
  await act(async () => root.render(<HomeWindowPanel client={client} locale="en" desktop profileId="p1"/>));
  const welcBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Welcome Prompt')!;
  await act(async () => welcBtn.click());
  expect(host.textContent).toContain('home.resident.rename');
  const starterBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Starter Forum Skills')!;
  await act(async () => starterBtn.click());
  expect(requests.some(r => r.command === 'home.starter_skills.ensure')).toBe(true);
  expect(host.textContent).toContain('Starter forum skills installed');
});
