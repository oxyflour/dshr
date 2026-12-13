import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { join } from 'node:path';
import { deliveryHistory } from './desktop-delivery-history.mjs';
import { withDshHistory } from '../m0.5/session-history-fixture.mjs';

const [resources, root] = process.argv.slice(2);
await withDshHistory(join(resources, 'app.asar', 'dsh'), root, 'zstd', async store => {
  const handle = await store.open('desktop-history-benchmark', 'read');
  try {
    const { events } = await handle.read();
    const mcp = process.argv[4] === 'mcp';
    const expected = deliveryHistory(3, mcp || process.argv[4] === 'question');
    assert.deepEqual(events.slice(0, expected.length), expected);
    const appended = events.slice(expected.length);
    const writes = [];
    for (const { type, data, seq } of appended) {
      const messages = type === 'user/message' ? [data] : type === 'agent/inbox/spliced' ? data.inserted : [];
      for (const message of messages ?? []) {
        if (message.source?.kind !== 'schedule') continue;
        const text = message.content.map(part => part.text).join('');
        writes.push({ type, seq, id: message.id, hasPrompt: text.includes(process.argv[5] ?? 'Read report'),
          textHash: createHash('sha256').update(text).digest('hex') });
      }
    }
    const catalog = {};
    if (['model', 'question'].includes(process.argv[4])) {
      catalog.toolNames = appended.filter(e => e.type === 'request/header')
        .map(e => (e.data.header.tools ?? []).map(t => t.name));
      catalog.attempts = appended.filter(e => e.type === 'assistant/message')
        .map(e => ({ streamLength: e.data.stream?.length, types: e.data.message.content.map(p => p.type) }));
      catalog.replies = appended.filter(e => e.type === 'assistant/message')
        .map(e => e.data.message.content.filter(p => p.type === 'text').map(p => p.text).join(''));
    }
    if (process.argv[4] === 'question') {
      const changes = appended.filter(e => e.type === 'working-directory/change');
      if (changes.length) catalog.directories = changes.map(e => e.data.cwd);
      catalog.retryCodes = appended.filter(e => e.type === 'llm/retry').map(e => e.data.failure?.code);
      catalog.toolEvents = appended.filter(e => e.type.startsWith('tool/')).map(e => e.data);
      catalog.calls = appended.filter(e => e.type === 'assistant/message')
        .flatMap(e => e.data.message.content.filter(p => p.type === 'tool-call'));
    }
    if (mcp || process.argv[4] === 'mcp-legacy') {
      catalog.presetSelections = events.filter(e => e.type === 'agent-preset/selected')
        .map(e => e.data.agentPreset);
      const headers = appended.filter(e => e.type === 'request/header');
      assert.equal(headers.length, 1);
      const tools = headers[0].data.header.tools;
      catalog.toolNames = tools.map(t => t.name);
      const canonical = (_, value) => value && typeof value === 'object' && !Array.isArray(value)
        ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => a.localeCompare(b, 'en'))) : value;
      catalog.fileParameters = Object.fromEntries(tools.filter(t =>
        ['read_image', 'working_directory'].includes(t.name)).map(t => [t.name, t.parameters]));
      catalog.mcpSchemas = Object.fromEntries(tools.filter(t => t.name.startsWith('mcp__')).map(t =>
        [t.name, createHash('sha256').update(JSON.stringify(t.parameters, canonical)).digest('hex')]));
    }
    console.log(JSON.stringify({ verified: expected.length, ...catalog,
      errorCodes: appended.filter(e => e.type === 'turn/end' && e.data.reason.kind === 'error')
        .map(e => e.data.reason.error?.code),
      endings: appended.filter(e => e.type === 'turn/end').map(e => e.data.reason.kind),
      appended: appended.map(e => e.type), writes }));
  } finally {
    await handle.close();
  }
});
