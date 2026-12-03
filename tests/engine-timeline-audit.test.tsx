import {afterEach, beforeEach, expect, it, vi} from 'vitest';
import {act} from 'react';
import {createRoot, type Root} from 'react-dom/client';
import {Client} from '../src/ipc/client';
import type {Request, Response, Transport} from '../src/domain/types';
import {HomeWindowPanel} from '../src/ui/HomeWindowPanel';

let host: HTMLDivElement, root: Root;
let events: unknown[], mail: unknown[];
const transport: Transport = {
  mode: 'desktop', subscribe: async () => () => {},
  async dispatch<T>(r: Request): Promise<Response<T>> {
    let result: unknown;
    switch (r.command) {
      case 'home.overview.get': result = {overview: {residentName: 'Resident', humanName: 'Edward', capabilities: {}}}; break;
      case 'budget.energy.get': result = {budget: {dailyRemainingPct: 90}}; break;
      case 'home.initiative.get': result = {initiative: {selfInitiativeEnabled: false}}; break;
      case 'session.context.status': return {contractVersion: 1, requestId: r.requestId, ok: false,
        error: {code: 'RESOURCE_UNAVAILABLE', messageKey: 'error.resource_unavailable', retryable: false}};
      case 'actor.inbox.list': result = {items: events}; break;
      case 'email.message.list': result = {items: mail}; break;
      default: result = {items: []};
    }
    return {contractVersion: 1, requestId: r.requestId, ok: true, result: result as T};
  },
};
const queued = (id: string) => ({id: 'queued-' + id, eventKind: 'tool_result', createdAt: '2026-12-03T10:00:00Z',
  summary: 'Search queued ' + id, data: {turnId: 'turn', result: {action: 'web_search_async', taskId: id, ack: true, status: 'queued'}}});
const completed = (id: string, ok: boolean) => ({id: 'done-' + id, eventKind: 'async_task_result', createdAt: '2026-12-03T10:01:00Z',
  summary: ok ? 'Search finished' : 'Search failed', data: {turnId: 'turn', taskId: id, ok,
    ...(ok ? {results: [{title: 'Actual source', url: 'https://example.test/source'}, {title: 'Unsafe source', url: 'javascript:alert(1)'}]}
      : {error: 'SEARCH_PROVIDER_UNAVAILABLE'})}});
beforeEach(() => {
  vi.useFakeTimers(); vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  events = []; mail = []; host = document.createElement('div'); document.body.append(host); root = createRoot(host);
});
afterEach(async () => {await act(async () => root.unmount()); host.remove(); vi.useRealTimers(); vi.unstubAllGlobals();});
const render = async () => {await act(async () => root.render(<HomeWindowPanel client={new Client(transport)} locale="en" desktop profileId="p"/>));};
it('replaces queued task cards with actual async success and failure while preserving a message draft', async () => {
  events = [queued('success'), queued('failure')]; await render();
  expect(host.querySelectorAll('[data-task-id]')).toHaveLength(2);
  expect(host.textContent).toContain('Waiting for a result');
  const draft = host.querySelector('textarea')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(draft, 'Keep my draft');
    draft.dispatchEvent(new Event('input', {bubbles: true}));
  });
  // Deliberately newest-first: completion wins independent of event ordering.
  events = [completed('success', true), completed('failure', false), queued('success'), queued('failure'),
    {id: 'continuation', eventKind: 'async_task_result', summary: 'Internal continuation', data: {turnAcks: []}}];
  await act(async () => vi.advanceTimersByTimeAsync(3000));
  expect(host.querySelectorAll('[data-task-id]')).toHaveLength(2);
  const success = host.querySelector('[data-task-id="success"]')!;
  expect(success.textContent).toContain('Search finished');
  expect(success.querySelector('a')?.href).toBe('https://example.test/source');
  expect(success.querySelectorAll('a')).toHaveLength(1);
  expect(host.querySelector('[data-task-id="failure"]')?.textContent).toContain('SEARCH_PROVIDER_UNAVAILABLE');
  expect(host.textContent).not.toContain('Search queued');
  expect(host.textContent).not.toContain('Internal continuation');
  expect(draft.value).toBe('Keep my draft');
});
it('distinguishes SMTP acceptance, failure and uncertainty and displays the actual transport reason on both cards and mail', async () => {
  const cases = [
    ['accepted_by_service', 'Mail server accepted the message', '250 queued as ABC'],
    ['failed', 'Not sent', 'Authentication rejected'],
    ['uncertain', 'Unable to confirm sending', 'Connection closed after DATA; outcome unknown'],
  ];
  events = cases.map(([status, , detail]) => ({id: 'tool-' + status, eventKind: 'tool_result', createdAt: '2026-12-03',
    summary: 'Email operation', data: {result: {action: 'email_send', status, ack: status === 'accepted_by_service', detail, subject: 'Tool ' + status}}}));
  mail = cases.map(([deliveryStatus, , statusDetail]) => ({id: deliveryStatus, direction: 'outbound',
    deliveryStatus, statusDetail, subject: 'Mail ' + deliveryStatus, body: 'Body', peerAddress: 'controlled@example.test', createdAt: '2026-12-03'}));
  await render();
  for (const [status, label, detail] of cases) {
    for (const prefix of ['Tool ', 'Mail ']) {
      const card = [...host.querySelectorAll('li')].find(x => x.textContent?.includes(prefix + status))!;
      expect(card.textContent).toContain(label); expect(card.textContent).toContain(detail);
      if (status === 'uncertain') expect(card.textContent).not.toContain('Action failed');
    }
  }
});
