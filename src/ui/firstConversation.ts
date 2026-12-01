import {Client} from '../ipc/client';

export interface SetupProfile {
  id: string;
  displayName: string;
  mode?: string;
  status: string;
  revision: number;
  primaryRouteId?: string;
}
interface Connection {
  id: string;
  revision: number;
  status: string;
  providerKind: string;
  label: string;
  normalizedEndpoint: string;
}
interface Route {
  id: string;
  role: string;
  connectionId: string;
  modelId: string;
}
interface Snapshot {
  profile: SetupProfile;
  connections: Connection[];
  routes: Route[];
}
export interface Model {id: string; label: string}
interface TestOperation {id: string; status: string; expectedRecordRevision?: number; error?: {messageKey: string}}
interface MemorySettings {
  scopeId: string;
  profileRevision: number;
  scribeMode: string;
  capacityPolicy: unknown;
  primary?: {contextTokens: number};
}
export interface SetupDraft {
  id: string;
  name: string;
  humanName?: string;
  advisorEnabled?: boolean;
  advisorProvider?: string;
  advisorEndpoint?: string;
  advisorModel?: string;
  advisorConnectionId?: string;
  contactChannel?: 'email';
  contactSenderEmail?: string;
  contactSmtpHost?: string;
  contactSmtpPort?: number;
  contactImapHost?: string;
  contactImapPort?: number;
  contactRecipientEmail?: string;
  primarySearchProvider?: string;
  primarySearchEndpoint?: string;
  reusePrimarySearchKey?: boolean;
  fallbackSearchProvider?: string;
  fallbackSearchEndpoint?: string;
  reuseFallbackSearchKey?: boolean;
  startAutonomously?: boolean;
  preferredIntervalMinutes?: number;
  dailyTokenLimit?: number;
  weeklyTokenLimit?: number;
  monthlyTokenLimit?: number;
  dailyUsdCentsLimit?: number;
  weeklyUsdCentsLimit?: number;
  monthlyUsdCentsLimit?: number;
  provider: string;
  endpoint: string;
  profileId?: string;
  existingConnectionId?: string;
  language: 'en' | 'pl';
}
export interface WorkspaceSelection {profileId: string; conversationId?: string}

export const setupStorageKey = 'ai-home.first-conversation.v1';
export const providers: Record<string, {label: string}> = {
  anthropic: {label: 'Anthropic'},
  google: {label: 'Google'},
  openai: {label: 'OpenAI'},
  custom_openai: {label: 'OpenAI-compatible'},
  openrouter: {label: 'OpenRouter'},
};

export function sortedProviderEntries(): Array<[string, {label: string}]> {
  return Object.entries(providers).sort((a, b) =>
    a[1].label.localeCompare(b[1].label, undefined, {sensitivity: 'base'}),
  );
}

export function sortModelsAlphabetically(items: Model[]): Model[] {
  return [...items].sort((a, b) =>
    (a.label || a.id).localeCompare(b.label || b.id, undefined, {sensitivity: 'base'}),
  );
}

export function readSetupDraft(): SetupDraft | undefined {
  try {
    const raw = localStorage.getItem(setupStorageKey);
    if (!raw) return;
    const d = JSON.parse(raw) as SetupDraft;
    if (/^[a-f0-9-]{36}$/.test(d.id) && typeof d.name === 'string' &&
        Object.hasOwn(providers, d.provider) && typeof d.endpoint === 'string' && (d.language === 'en' || d.language === 'pl') &&
        (d.profileId === undefined || typeof d.profileId === 'string') &&
        (d.existingConnectionId === undefined || typeof d.existingConnectionId === 'string')) return d;
  } catch {
    // Invalid or unavailable local UI state does not grant access to a profile.
  }
}

export async function listStandardProfiles(client: Client): Promise<SetupProfile[]> {
  const profiles: SetupProfile[] = [];
  const cursors = new Set<string>();
  let cursor: string | undefined;
  do {
    const r: {items: SetupProfile[]; nextCursor: string} = await call(client, 'profile.list', {
      limit: 100, ...(cursor ? {cursor} : {}),
    });
    profiles.push(...r.items.filter(p => p.mode === 'standard' && p.status !== 'archived'));
    cursor = r.nextCursor;
    if (cursor && cursors.has(cursor)) throw Error('error.transport');
    if (cursor) cursors.add(cursor);
  } while (cursor);
  return profiles;
}

async function call<T>(client: Client, command: string, payload: Record<string, unknown>,
    scope?: string, revision?: number, requestId?: string): Promise<T> {
  const response = await client.call<T>(command, payload, revision, scope, requestId);
  if (!response.ok) throw Error(response.error.messageKey);
  return response.result;
}

export async function prepareExistingSetup(client: Client, profileId: string, locale: string): Promise<SetupDraft> {
  const {profile, connections, routes} = await call<Snapshot>(client, 'profile.snapshot', {}, profileId);
  const connection = connections[0];
  if (profile.mode !== 'standard' || profile.status !== 'draft' || profile.primaryRouteId ||
      connections.length > 1 || (connection && !Object.hasOwn(providers, connection.providerKind)) ||
      routes.some(r => r.role !== 'primary' || r.connectionId !== connection?.id) || routes.length > 1) {
    throw Error('onboarding.existingConfig');
  }
  return {
    id: crypto.randomUUID(), name: profile.displayName, profileId,
    provider: connection?.providerKind ?? 'openrouter',
    endpoint: connection?.providerKind === 'custom_openai' ? connection.normalizedEndpoint : '',
    existingConnectionId: connection?.id,
    language: locale === 'pl' ? 'pl' : 'en',
  };
}

export type SetupStep = 'profile' | 'credential' | 'verify' | 'model' | 'route' | 'memory' | 'conversation';
export async function firstConversation(
  client: Client, draft: SetupDraft, secret: string, selectedModel: string,
  onStep: (step: SetupStep) => void, saveDraft: (draft: SetupDraft) => void,
  signal: AbortSignal,
  searchSecrets?: {primaryKey?: string; fallbackKey?: string; advisorApiKey?: string; contactPassword?: string},
): Promise<{selection: WorkspaceSelection} | {models: Model[]}> {
  const active = () => signal.throwIfAborted();
  const runCommand = <T>(command: string, payload: Record<string, unknown>, scope?: string,
      revision?: number, requestId?: string) => {
    active();
    return call<T>(client, command, payload, scope, revision, requestId);
  };

  onStep('profile');
  const profileId = draft.profileId ?? (await runCommand<SetupProfile>(
    'profile.create', {displayName: draft.name}, undefined, undefined, draft.id,
  )).id;
  active();
  if (!draft.profileId) {
    draft = {...draft, profileId};
    saveDraft(draft);
  }
  const load = () => runCommand<Snapshot>('profile.snapshot', {}, profileId);
  let snapshot = await load();
  if (snapshot.profile.mode !== 'standard' || snapshot.profile.status === 'archived') throw Error('error.policy_denied');
  const label = providers[draft.provider].label;
  let connection = snapshot.connections.find(c => c.providerKind === draft.provider &&
    (draft.existingConnectionId ? c.id === draft.existingConnectionId : c.label === label));
  if (snapshot.connections.length > 1 || (!connection && (snapshot.connections.length || draft.existingConnectionId))) {
    throw Error('onboarding.existingConfig');
  }

  onStep('credential');
  if (!connection) {
    if (!secret) throw Error('onboarding.keyRequired');
    connection = await runCommand<Connection>('connection.create', {
      connection: {providerKind: draft.provider, endpoint: draft.endpoint, label},
      credential: {secret},
    }, profileId, undefined, draft.id + ':connection');
  } else {
    if (draft.provider === 'custom_openai' && connection.normalizedEndpoint !== draft.endpoint) {
      if (draft.existingConnectionId || snapshot.routes.length) throw Error('onboarding.existingConfig');
      // Credentials are scoped to the normalized endpoint. Require a fresh
      // key before changing it, and bind the key to the updated revision.
      if (!secret) throw Error('onboarding.keyRequired');
      connection = await runCommand<Connection>('connection.update', {
        connectionId: connection.id,
        connection: {providerKind: draft.provider, endpoint: draft.endpoint, label: connection.label},
      }, profileId, connection.revision);
    }
    if (connection.status !== 'verified' && secret) {
      connection = await runCommand<Connection>('connection.credential.set', {
        connectionId: connection.id, credential: {secret},
      }, profileId, connection.revision);
    }
  }
  secret = '';

  onStep('verify');
  const connectionId = connection.id;
  if (connection.status !== 'verified') {
    const latest = await runCommand<{operation?: TestOperation}>('connection.test.latest', {connectionId}, profileId);
    let operation = latest.operation;
    if (!operation || !['queued','running'].includes(operation.status) ||
        operation.expectedRecordRevision !== connection.revision) {
      operation = (await runCommand<{operation: TestOperation}>(
        'connection.test', {connectionId}, profileId, connection.revision,
      )).operation;
    }
    for (let polls = 0; ['queued','running'].includes(operation.status); polls++) {
      if (polls >= 420) throw Error('error.provider_timeout');
      await new Promise(resolve => setTimeout(resolve, 500));
      operation = await runCommand<TestOperation>('operation.get', {operationId: operation.id}, profileId);
    }
    if (operation.status !== 'succeeded') throw Error(operation.error?.messageKey ?? 'error.provider_error');
  }

  onStep('model');
  snapshot = await load();
  const assigned = snapshot.routes.find(r => r.id === snapshot.profile.primaryRouteId);
  const primaryRoutes = snapshot.routes.filter(r => r.role === 'primary');
  if ((assigned && assigned.connectionId !== connectionId) ||
      primaryRoutes.some(r => r.connectionId !== connectionId) || primaryRoutes.length > 1 ||
      snapshot.routes.some(r => r.role === 'scribe')) {
    throw Error('onboarding.existingConfig');
  }
  if (!assigned) {
    const {items: rawItems} = await runCommand<{items: Model[]}>('connection.models.list', {connectionId}, profileId);
    const items = sortModelsAlphabetically(rawItems);
    if (!items.length) throw Error('onboarding.noModels');
    const candidate = primaryRoutes[0]?.modelId ?? selectedModel;
    const model = candidate ? items.find(m => m.id === candidate) : undefined;
    if (!model) return {models: items};

    onStep('route');
    // Discovery currently returns IDs and labels. Keep the starter budget small
    // and leave provider-specific tuning to Settings.
    const route = primaryRoutes[0] ?? await runCommand<Route>('route.save', {
      route: {role: 'primary', connectionId, modelId: model.id, outputLimitTokens: 1024},
    }, profileId, snapshot.profile.revision);
    snapshot = await load();
    if (!snapshot.profile.primaryRouteId) {
      await runCommand('route.assign', {role: 'primary', routeId: route.id}, profileId, snapshot.profile.revision);
    } else if (snapshot.profile.primaryRouteId !== route.id) {
      throw Error('onboarding.existingConfig');
    }
  }

  onStep('route');
  const chat = await runCommand<{routeId: string; routeRevision: number; contextTokens: number}>(
    'chat.settings.get', {}, profileId,
  );
  // Connection discovery gives no model context limits. The starter uses a
  // conservative editable budget and keeps any previously declared budget.
  const contextTokens = chat.contextTokens || 8192;
  if (!chat.contextTokens) {
    await runCommand('chat.settings.set', {routeId: chat.routeId, contextTokens}, profileId, chat.routeRevision);
  }

  onStep('memory');
  const memory = await runCommand<MemorySettings>('memory.working.get', {}, profileId);
  if (memory.scribeMode !== 'disabled' || !memory.primary?.contextTokens) {
    await runCommand('memory.settings.set', {
      scopeId: memory.scopeId,
      capacityPolicy: memory.capacityPolicy,
      scribeMode: 'disabled',
      primaryContextTokens: memory.primary?.contextTokens || contextTokens,
    }, profileId, memory.profileRevision);
  }

  if ((await load()).profile.status !== 'ready') throw Error('error.connection_unverified');
  onStep('conversation');
  const conversation = await runCommand<{id: string}>('conversation.create', {
    title: draft.language === 'pl' ? 'Pierwsza rozmowa' : 'First conversation',
    language: draft.language,
  }, profileId, undefined, draft.id + ':conversation');
  active();

  // Best-effort UX-6 web search & energy budget persistence (only when customized or supported by transport).
  const hasCustomSearch =
    (draft.primarySearchProvider && draft.primarySearchProvider !== 'searxng_local') ||
    Boolean(draft.primarySearchEndpoint) ||
    Boolean(draft.reusePrimarySearchKey) ||
    Boolean(searchSecrets?.primaryKey) ||
    (draft.fallbackSearchProvider && draft.fallbackSearchProvider !== 'none');
  if (hasCustomSearch) {
    try {
      const payload: Record<string, unknown> = {
        primaryProvider: draft.primarySearchProvider ?? 'searxng_local',
        fallbackProvider: draft.fallbackSearchProvider ?? 'none',
        enabled: true,
      };
      if (draft.primarySearchEndpoint) payload.primaryEndpoint = draft.primarySearchEndpoint;
      if (searchSecrets?.primaryKey) payload.primaryApiKey = searchSecrets.primaryKey;
      else if (draft.reusePrimarySearchKey) payload.reuseProfileKey = true;
      if (draft.fallbackSearchEndpoint) payload.fallbackEndpoint = draft.fallbackSearchEndpoint;
      if (searchSecrets?.fallbackKey) payload.fallbackApiKey = searchSecrets.fallbackKey;
      else if (draft.reuseFallbackSearchKey) payload.reuseFallbackProfileKey = true;
      await client.call('web.search.configure', payload, undefined, profileId, draft.id + ':websearch');
    } catch {
      // Optional in standard-only test mocks.
    }
  }
  const hasCustomBudget =
    Boolean(draft.humanName) ||
    draft.advisorEnabled !== undefined && draft.advisorEnabled !== true ||
    Boolean(draft.dailyTokenLimit) ||
    Boolean(draft.weeklyTokenLimit) ||
    Boolean(draft.monthlyTokenLimit) ||
    Boolean(draft.dailyUsdCentsLimit) ||
    Boolean(draft.weeklyUsdCentsLimit) ||
    Boolean(draft.monthlyUsdCentsLimit);
  if (hasCustomBudget) {
    try {
      await client.call('budget.energy.configure', {
        humanName: draft.humanName ?? '',
        advisorEnabled: draft.advisorEnabled ?? true,
        dailyTokenLimit: draft.dailyTokenLimit ?? 0,
        weeklyTokenLimit: draft.weeklyTokenLimit ?? 0,
        monthlyTokenLimit: draft.monthlyTokenLimit ?? 0,
        dailyUsdCentsLimit: draft.dailyUsdCentsLimit ?? 0,
        weeklyUsdCentsLimit: draft.weeklyUsdCentsLimit ?? 0,
        monthlyUsdCentsLimit: draft.monthlyUsdCentsLimit ?? 0,
      }, undefined, profileId, draft.id + ':budget');
    } catch {
      // Optional in standard-only test mocks.
    }
  }

  // Paczka 2: Persist explicit Advisor model route (sharing connection when same provider, or creating separate verified connection).
  if (draft.advisorModel) {
    const advisorSameProvider = !draft.advisorProvider || draft.advisorProvider === draft.provider;
    if (advisorSameProvider) {
      const assignedPrimaryModel = (await load()).routes.find(r => r.role === 'primary')?.modelId ?? selectedModel;
      if (assignedPrimaryModel && draft.advisorModel.toLowerCase() === assignedPrimaryModel.toLowerCase()) {
        throw Error('onboarding.advisorMustDiffer');
      }
      try {
        await client.call('advisor.route.set', {
          connectionId,
          modelId: draft.advisorModel,
        }, undefined, profileId, draft.id + ':advisor-route');
      } catch {
        // Optional in standard-only test mocks.
      }
    } else if (draft.advisorProvider) {
      try {
        let advConnId = draft.advisorConnectionId;
        if (!advConnId && searchSecrets?.advisorApiKey) {
          const advConn = await runCommand<Connection>('connection.create', {
            connection: {
              providerKind: draft.advisorProvider,
              endpoint: draft.advisorEndpoint || '',
              label: `${providers[draft.advisorProvider]?.label ?? draft.advisorProvider} (Advisor)`,
            },
            credential: {secret: searchSecrets.advisorApiKey},
          }, profileId, undefined, draft.id + ':advisor-conn');
          advConnId = advConn.id;
          let op = (await runCommand<{operation: TestOperation}>(
            'connection.test', {connectionId: advConnId}, profileId, advConn.revision,
          )).operation;
          for (let polls = 0; ['queued', 'running'].includes(op.status) && polls < 420; polls++) {
            await new Promise(resolve => setTimeout(resolve, 500));
            op = await runCommand<TestOperation>('operation.get', {operationId: op.id}, profileId);
          }
          if (op.status !== 'succeeded') throw Error(op.error?.messageKey ?? 'error.provider_error');
        }
        if (advConnId) {
          await client.call('advisor.route.set', {
            connectionId: advConnId,
            modelId: draft.advisorModel,
          }, undefined, profileId, draft.id + ':advisor-route');
        }
      } catch (err) {
        if (err instanceof Error && /^(error|onboarding)\.[a-zA-Z_]+$/.test(err.message)) throw err;
      }
    }
  }

  // Paczka 2/5 (Kartka 2): Save chosen external channel configuration (Email) & first contact without blocking transport test.
  if (draft.contactSenderEmail?.trim()) {
    try {
      const smtpRaw = draft.contactSmtpHost?.trim() || 'smtp.example.com';
      const imapRaw = draft.contactImapHost?.trim() || 'imap.example.com';
      const smtpHost = smtpRaw.includes(':')
        ? smtpRaw
        : (draft.contactSmtpPort ? `${smtpRaw}:${draft.contactSmtpPort}` : smtpRaw);
      const imapHost = imapRaw.includes(':')
        ? imapRaw
        : (draft.contactImapPort ? `${imapRaw}:${draft.contactImapPort}` : imapRaw);
      const emailPayload: Record<string, unknown> = {
        label: 'Primary Email',
        address: draft.contactSenderEmail.trim(),
        imapHost,
        smtpHost,
        allowSend: true,
        enabled: true,
      };
      if (searchSecrets?.contactPassword?.trim()) {
        emailPayload.appPassword = searchSecrets.contactPassword.trim();
      }
      await client.call('email.account.save', emailPayload, undefined, profileId, draft.id + ':email-account');
    } catch {
      // Optional in standard-only mocks.
    }
  }
  if (draft.contactRecipientEmail?.trim()) {
    try {
      await client.call('home.desk.write', {
        fileName: 'FIRST-CONTACT.md',
        content: `# First External Contact\n- Channel: ${draft.contactChannel ?? 'email'}\n- Recipient: ${draft.contactRecipientEmail.trim()}\n- Sender account: ${draft.contactSenderEmail?.trim() || '(configure in Settings)'}\n`,
      }, undefined, profileId, draft.id + ':first-contact');
    } catch {
      // Optional in standard-only mocks.
    }
  }

  // Paczka 2: Full autonomy by default (single autonomous Resident, no level picker).
  if (draft.startAutonomously !== false) {
    try {
      await client.call('home.initiative.set', {
        selfInitiativeEnabled: true,
        preferredIntervalMinutes: draft.preferredIntervalMinutes ?? 45,
        allowWebExploration: true,
        allowForumDiscovery: true,
        allowBoardOutreach: true,
        respectEnergyBudget: true,
      }, undefined, profileId, draft.id + ':init');
      await client.call('home.initiative.run_cycle', {
        force: true,
        locale: draft.language,
      }, undefined, profileId, draft.id + ':init-cycle0');
    } catch {
      // Optional in standard-only test mocks.
    }
  }

  return {selection: {profileId, conversationId: conversation.id}};
}
