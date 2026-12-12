// Only the upstream comparison can dispatch MCP and scheduled work via IPC.
import { pathToFileURL } from 'node:url';
import { run } from './host.mjs';

run({
  environment: resolve => ({
    DSHR_COMPAT_MCP_PIPELINE_MODULE: pathToFileURL(resolve('@deepseek-ai/dsh-tools/pipeline')).href,
  }),
  replies: ['dshr:mcp-request', 'dshr:mcp-cancel'],
  forward(message, send) {
    const { type, id, part, more, active, targetSessionId, request } = message;
    if (type === 'dshr:mcp-result') send({ type: 'mcpResult', id, part, more });
    else if (type === 'dshr:schedule-active') send({ type: 'scheduleActive', active });
    else if (type === 'dshr:schedule-changed') send({ type: 'scheduleChanged' });
    else if (type === 'dshr:turn' && message.operation === 'schedule') {
      send({ type: 'schedule', id, sessionId: targetSessionId, request });
    } else return false;
    return true;
  },
});
