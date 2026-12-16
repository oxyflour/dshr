import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

export const historyTime = 1795924800000;

export function completedTextHistory(turns) {
  const events = [];
  const add = (type, data, extra = {}) => events.push({
    type, seq: events.length, time: historyTime + events.length, data, ...extra,
  });
  for (let turn = 1; turn <= turns; turn++) {
    const coordinates = { turn, step: 1 };
    add('turn/start', { turn });
    add('step/start', coordinates);
    add('user/message', { id: `user-${turn}`, role: 'user', source: { kind: 'user' },
      content: [{ type: 'text', text: `第 ${turn} 轮的问题。支援 Unicode 😀` }] }, { surfaceOp: 'append' });
    add('assistant/message', { ...coordinates, stream: [],
      message: { id: `assistant-${turn}`, role: 'assistant', source: { kind: 'model', provider: 'fixture', model: 'test' },
        content: [{ type: 'text', text: ('保存并验证会话历史。' + turn).repeat(36) }] } }, { surfaceOp: 'append' });
    add('step/end', coordinates);
    add('turn/end', { turn, reason: { kind: 'completed' } });
  }
  return events;
}

export async function withDshHistory(install, root, compression, use) {
  const require = createRequire(resolve(install, 'package.json'));
  const load = name => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
  const [{ Context }, session, persistence] = await Promise.all([
    load('cordis'), load('dsh-session'), load('dsh-session-persistence-jsonl'),
  ]);
  const context = new Context();
  try {
    if (session.default) await context.plugin(session.default);
    await context.plugin(persistence, { root, compression });
    return await use(context.sessionPersistence);
  } finally {
    await context.fiber.dispose();
  }
}

export async function writeHistory(store, id, workspace, events) {
  const handle = await store.create({ id, cwd: workspace, version: 4, createdAt: historyTime,
    isSeeded: false, delegationDepth: 0 });
  try {
    for (let i = 0; i < events.length; i += 120) await handle.append(events.slice(i, i + 120));
  } finally {
    await handle.close();
  }
}
