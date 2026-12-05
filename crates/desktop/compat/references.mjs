import { realpath, stat } from 'node:fs/promises';
import { isAbsolute, relative, sep } from 'node:path';

const fileEndpoint = 'fileReferences/list';
const sessionEndpoint = 'sessionReferenceResolver/candidates';
const unavailable = (endpoint, message) => Object.assign(new Error(message), {
  isDSHRemoteError: true, code: 'gateway/service-unavailable', details: { endpoint },
});

export function mountReferences(ctx, selected, directories, candidates) {
  const owner = Object.freeze({ id: selected });
  const gateway = ctx.typertGateway;
  const resolve = gateway.resolveParameter;
  async function resolveReference(parameter, args, endpoint) {
    if (![fileEndpoint, sessionEndpoint].includes(endpoint)
      || parameter.source !== 'lookup' || parameter.lookup !== 'agent' || parameter.wire !== 'agentId') {
      return resolve.call(this, parameter, args, endpoint);
    }
    if (args.agentId !== selected) {
      throw Object.assign(new Error('当前窗口的会话已更改。'), {
        isDSHRemoteError: true, code: 'gateway/lookup-not-found', details: { endpoint, field: 'agentId' },
      });
    }
    return owner;
  }
  gateway.resolveParameter = resolveReference;
  ctx.effect(() => () => {
    if (gateway.resolveParameter === resolveReference) gateway.resolveParameter = resolve;
  }, 'DSHR selected reference identity');

  ctx.inject(['sessionReferenceResolver'], scope => {
    scope.effect(() => {
      const service = scope.sessionReferenceResolver;
      const original = service.remoteExportCandidates;
      const lifetime = new AbortController();
      async function listSessions(agent, query, signal) {
        if (agent !== owner) return original.call(this, agent, query, signal);
        signal = AbortSignal.any([signal, lifetime.signal]);
        const result = await candidates(query, service.config.candidateLimit, signal);
        signal.throwIfAborted();
        if (!Array.isArray(result)) throw unavailable(sessionEndpoint, '当前会话的引用候选暂不可用。');
        return result;
      }
      service.remoteExportCandidates = listSessions;
      return () => {
        lifetime.abort();
        if (service.remoteExportCandidates === listSessions) service.remoteExportCandidates = original;
      };
    }, 'DSHR session reference candidates');
  });
  ctx.inject(['sessionFileReferences', 'fileReferences'], scope => {
    scope.effect(() => {
      const service = scope.sessionFileReferences;
      const provider = scope.fileReferences;
      if (provider.constructor.name !== 'LocalFileReferenceService') return;
      const original = service.list;
      const lifetime = new AbortController();
      let search;
      let searchRoot;
      function invalidate(message) {
        if (message?.type === 'dshr:journal' && message.sessionId === selected
          && message.event?.type === 'tool/result') search?.invalidate();
      }
      process.on('message', invalidate);
      async function listFiles(agent, query, signal) {
        if (agent !== owner) return original.call(this, agent, query, signal);
        signal = AbortSignal.any([signal, lifetime.signal]);
        const { workspace, current } = await directories();
        const root = await referenceDirectory(workspace, current);
        const { WorkspaceFileSearch } = await import(process.env.DSHR_COMPAT_FILE_REFERENCE_SEARCH_MODULE);
        signal.throwIfAborted();
        if (searchRoot !== root) {
          search?.dispose();
          search = new WorkspaceFileSearch(root, provider.config);
          searchRoot = root;
        }
        return search.list(query, signal);
      }
      service.list = listFiles;
      return () => {
        lifetime.abort();
        process.off('message', invalidate);
        search?.dispose();
        if (service.list === listFiles) service.list = original;
      };
    }, 'DSHR workspace file reference candidates');
  });
}

async function referenceDirectory(workspace, current) {
  if (!workspace || !isAbsolute(workspace)) throw unavailable(fileEndpoint, '当前会话没有可用的工作区。');
  const root = await realpath(workspace);
  if (!current || !isAbsolute(current)) return root;
  const directory = await realpath(current).catch(() => undefined);
  if (directory) {
    const fromRoot = relative(root, directory);
    if (fromRoot !== '..' && !fromRoot.startsWith('..' + sep) && !isAbsolute(fromRoot)
      && (await stat(directory).catch(() => undefined))?.isDirectory()) return directory;
  }
  return root;
}
