// The cloud and Remote Control rows of a ListAgents result (cloud_sessions.rs shows them).

/**
 * One session that runs somewhere else, as the daemon takes it.
 * @typedef {{name: string, ref?: string, id?: string, kind: 'cloud' | 'remote', status: string}} Row
 */

/**
 * A row of the tool's structured result. Every field may be missing.
 * @typedef {{name?: string, ref?: string, id?: string, type?: string, status?: string}} AgentRow
 */

/**
 * The tool's result: the text Claude reads, and the same rows as data.
 * @typedef {{listing?: string, sections?: {kind?: string, source?: string, rows?: AgentRow[]}[]}} Listing
 */

/** One printed row: `name [ref]  ·  cloud  ·  running`. */
const PRINTED = /^\s*(.+?) \[([^\]\s]+)\]\s+·\s+(cloud|remote control)\s+·\s+([^·]+?)\s*(?:·.*)?$/i;

/**
 * The kind a label names, or undefined for a session on this machine.
 * @param {string | undefined} label A row's type, such as `cloud` or `Remote Control`.
 * @returns {Row['kind'] | undefined} The kind the daemon knows.
 */
function kindOf(label) {
  const word = (label ?? '').toLowerCase().replace(/[^a-z]/g, '');
  if (word === 'cloud') return 'cloud';
  return word === 'remotecontrol' ? 'remote' : undefined;
}

/**
 * The sessions of a ListAgents result that run somewhere else, in its order (newest first). The
 * structured rows are used when they name a kind, else the printed ones.
 * @param {Listing | undefined} result The tool's result.
 * @returns {Row[]} The rows; empty when the session has no Remote Control connection.
 */
export function cloudRows(result) {
  /** @type {Row[]} */
  const rows = [];
  for (const section of result?.sections ?? []) {
    for (const { name, ref, id, type, status } of section.rows ?? []) {
      const kind = kindOf(type) ?? kindOf(section.kind) ?? kindOf(section.source);
      if (kind && name) rows.push({ name, ref, id, kind, status: status ?? 'idle' });
    }
  }
  if (rows.length > 0) return rows;
  for (const line of (result?.listing ?? '').split('\n')) {
    const [, name, ref, label, status] = PRINTED.exec(line) ?? [];
    const kind = kindOf(label);
    if (kind && name && status) rows.push({ name, ref, kind, status });
  }
  return rows;
}
