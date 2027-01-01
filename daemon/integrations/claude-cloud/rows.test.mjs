import test from 'node:test';
import assert from 'node:assert/strict';
import { cloudRows } from './hooks/rows.js';
import { relay } from './hooks/register.js';

const LISTING = `This session is a [1] — the name other sessions use to message it.

Peer sessions (4):
  ☁️ Agent Link [594167]  ·  cloud  ·  running
  Notes [v2] · draft [77aa01]  ·  cloud  ·  idle
  desk [0b0b0b]  ·  Remote Control  ·  offline
  here [776c95]  ·  interactive  ·  busy  ·  started 1m ago`;

/**
 * A mods API whose ListAgents answers `result`.
 * @param {object} result The tool's result.
 * @param {Map<string, unknown>} [store] The store shared between sessions.
 * @param {number} [now] The clock, in milliseconds.
 * @returns {{$: object, ran: {argv: string[]}[], store: Map<string, unknown>}} The API, and the commands it ran.
 */
function fake(result, store = new Map(), now = 1_000_000) {
  const ran = [];
  const $ = {
    clock: { now: async () => now },
    store: { get: async (k) => store.get(k), set: async (k, v) => store.set(k, v) },
    tool: { call: async () => ({ result }) },
    process: { run: async (argv, init) => ran.push({ argv, ...JSON.parse(init.stdin) }) },
  };
  return { $, ran, store };
}

test('printed rows: cloud and Remote Control only', () => {
  assert.deepEqual(cloudRows({ listing: LISTING }), [
    { name: '☁️ Agent Link', ref: '594167', kind: 'cloud', status: 'running' },
    { name: 'Notes [v2] · draft', ref: '77aa01', kind: 'cloud', status: 'idle' },
    { name: 'desk', ref: '0b0b0b', kind: 'remote', status: 'offline' },
  ]);
});

test('structured rows win, by row type or by section', () => {
  const sections = [
    { kind: 'sessions', source: 'peers', rows: [{ name: 'here', ref: '1', type: 'interactive' }] },
    {
      kind: 'sessions',
      rows: [{ name: 'a', ref: '2', id: 'session_x', type: 'cloud', status: 'idle' }],
    },
    { kind: 'remote-control', rows: [{ name: 'b', ref: '3', status: 'offline' }] },
  ];
  assert.deepEqual(cloudRows({ listing: LISTING, sections }), [
    { name: 'a', ref: '2', id: 'session_x', kind: 'cloud', status: 'idle' },
    { name: 'b', ref: '3', id: undefined, kind: 'remote', status: 'offline' },
  ]);
  assert.deepEqual(cloudRows(undefined), []);
});

test('one session relays; one that sees nothing stays quiet', async () => {
  const none = fake({ listing: 'No reachable agents' });
  assert.equal(await relay(none.$), 0);
  assert.equal(none.ran.length, 0);
  assert.equal(none.store.size, 0);

  const first = fake({ listing: LISTING });
  assert.equal(await relay(first.$), 3);
  assert.deepEqual(first.ran[0].argv, ['agentlink-hook', 'claude', 'CloudSessions']);
  const second = fake({ listing: LISTING }, first.store, 1_010_000);
  assert.equal(await relay(second.$), 0);
  const later = fake({ listing: LISTING }, first.store, 1_060_000);
  assert.equal(await relay(later.$), 3);
});
