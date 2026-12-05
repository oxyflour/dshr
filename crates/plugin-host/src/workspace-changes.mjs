import { mkdir, mkdtemp, rename, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

export async function openWorkspaceChanges(ctx, loadDsh, settings) {
  const original = await loadDsh('dsh-workspace-changes');
  const subprocess = await loadDsh('dsh-subprocess-local');
  ctx.provide('fs', { processPath: path => path });
  await ctx.plugin(subprocess.default ?? subprocess);
  await ctx.plugin(original.default ?? original, settings.config);
  const service = ctx.get('workspaceChanges');
  if (!service) throw Error('The original workspace recorder did not activate');
  let announced;
  const turn = settings.turn;
  const session = { id: settings.session, header: { cwd: settings.workspace },
    append(type, data) {
      if (type !== 'workspace/changes' || data.turn !== turn || announced) throw Error('Unexpected workspace announcement');
      announced = { type, data, seq: 0 };
      return announced;
    },
  };
  const agent = { session };
  ctx.emit('session/event', session, { type: 'turn/start', data: { turn } });
  await ctx.waterfall('tools/pre-execute', { agent }, async () => {});
  return {
    dispose: () => ctx.fiber.dispose(),
    async capture(path) {
      const actor = { agent };
      await ctx.waterfall('tools/pre-execute', actor, () => ctx.waterfall('fs/write-intent', path, actor, async () => undefined));
    },
    async finish({ lastResult, root, archive }) {
      if (!/^[0-9a-f-]{36}$/.test(archive)) throw Error('Invalid workspace archive identifier');
      try {
        ctx.emit('session/event', session, { type: 'tool/result', seq: lastResult, data: { turn } });
        await ctx.parallel('agent/turn-stopping', { agent, turn });
        if (!announced) return false;
        const summary = service.summary(session.id, announced.seq);
        if (!summary?.files.length) return false;
        await mkdir(root, { recursive: true });
        const stage = await mkdtemp(join(root, '.recording-'));
        try {
          const signal = AbortSignal.timeout(90_000);
          for (let index = 0; index < summary.files.length; index += 1) {
            const diff = await service.diff(session.id, announced.seq, index, signal);
            if (diff !== undefined) await writeFile(join(stage, `${index}.json`), JSON.stringify(diff));
          }
          await writeFile(join(stage, 'summary.json'), JSON.stringify({
            session: session.id, workspace: settings.workspace, summary,
          }));
          await rename(stage, join(root, archive));
          return true;
        } finally {
          await rm(stage, { recursive: true, force: true });
        }
      } finally {
        await ctx.fiber.dispose();
      }
    },
  };
}
