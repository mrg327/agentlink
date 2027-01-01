// Passes the cloud and Remote Control sessions this Claude Code session can see to agentlinkd,
// once a minute. No model turn: the timer calls the built-in ListAgents tool itself.
import { cloudRows } from './rows.js';

/** Between two looks at the list. */
const EVERY_MS = 60_000;

/** Another session passed the list on this recently: this one need not. */
const FRESH_MS = 45_000;

/** When any session last passed the list on ($.store is shared between them). */
const STAMP = 'relayed_at';

/**
 * The part of the mods API used here (https://code.claude.com/docs/en/plugins/mods/reference).
 * @typedef {object} Mods
 * @property {{now: () => Promise<number>, after: (ms: number, fn: () => unknown) => unknown, every: (ms: number, fn: () => unknown) => unknown}} clock Timers.
 * @property {{get: (key: string) => Promise<unknown>, set: (key: string, value: unknown) => Promise<unknown>}} store Values shared between sessions.
 * @property {{call: (input: {tool: string}) => Promise<{deny?: string, result?: object}>}} tool Tool calls.
 * @property {{run: (argv: string[], init: {stdin: string, timeoutMs: number}) => Promise<unknown>}} process Commands.
 */

/**
 * Looks once, and passes on what runs somewhere else. A session without Remote Control sees none
 * and says nothing, so it never hides what another one reports.
 * @param {Mods} $ The mods API.
 * @returns {Promise<number>} The rows passed on.
 */
export async function relay($) {
  const now = await $.clock.now();
  const last = Number(await $.store.get(STAMP)) || 0;
  if (now >= last && now - last < FRESH_MS) return 0;
  const { result } = await $.tool.call({ tool: 'ListAgents' });
  const rows = cloudRows(result);
  if (rows.length === 0) return 0;
  await $.store.set(STAMP, now);
  await $.process.run(['agentlink-hook', 'claude', 'CloudSessions'], {
    stdin: JSON.stringify({ rows }),
    timeoutMs: 5000,
  });
  return rows.length;
}

/**
 * The mod's entry point: starts the timer with the session.
 * @param {(event: string, hook: ($: Mods, e: unknown, next: (e: unknown) => unknown) => unknown) => void} on Adds a hook.
 */
export const register = (on) => {
  on('session.start', ($, e, next) => {
    // soon after the start, when Remote Control has had time to connect
    $.clock.after(10_000, () => relay($));
    $.clock.every(EVERY_MS, () => relay($));
    return next(e);
  });
};
