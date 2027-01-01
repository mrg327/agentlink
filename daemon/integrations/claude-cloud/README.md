# daemon/integrations/claude-cloud

A Claude Code [mod](https://code.claude.com/docs/en/plugins/mods/overview) that shows your Claude
Code cloud sessions, and your sessions with Remote Control on other machines, on your AgentLink
devices. A trial (issue 20270101-d9bc).

The hooks of those sessions never reach this PC. A local Claude Code session can list them with its
built-in `ListAgents` tool, so the mod calls that tool once a minute and passes the rows to
`agentlink-hook claude CloudSessions`. It starts no model turn, reads no login token and sends
nothing to any service; the titles go to the daemon on this PC only.

## Use

```sh
claude --plugin-dir daemon/integrations/claude-cloud    # from the repository root
```

Then type `/remote-control` in that session and leave it open. `/list-agents` shows what the mod can
see. It needs a claude.ai sign-in, `agentlinkd` running and `agentlink-hook` on `PATH`. With more
than one such session open, one of them relays.

## Limits

- The list is up to a minute old, and goes when the last session that relays it ends (4 minutes).
- It has a title and a status word only: no repository, branch, last message or permission prompt.
  A finished turn and one that asks something look the same.
- No replies from the device.

## Build and test

```sh
scripts/check daemon                     # includes: node --test daemon/integrations/claude-cloud
claude plugin validate daemon/integrations/claude-cloud
```

| File | Concern |
|---|---|
| `hooks/register.js` | The mod: the timer, the one relaying session, the call to the hook |
| `hooks/rows.js` | The cloud and Remote Control rows of a `ListAgents` result |
| `rows.test.mjs` | `node:test` tests of both, with a fake mods API |

Follow [js.md](../../../docs/conventions/js.md).
