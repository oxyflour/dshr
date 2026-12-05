import { readFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';

export function waitForWorkspaceChange(address, wait) {
  if (!address?.startsWith('/api/changes.')) return;
  const { pathname, searchParams } = new URL(address, 'http://127.0.0.1');
  if (!['/api/changes.summary', '/api/changes.diff', '/api/changes.open'].includes(pathname)) return;
  const session = searchParams.get('sessionId');
  const seq = searchParams.get('seq');
  if (session && /^\d+$/.test(seq ?? '') && Number.isSafeInteger(Number(seq))) return wait(session, Number(seq));
}

export function mountWorkspaceChanges(service, root, lookup) {
  const { summary, diff } = service;
  function find(session, seq) {
    const record = lookup(session, seq);
    const archive = record?.event.data.dshrArchive;
    if (!root || !/^[0-9a-f-]{36}$/.test(archive ?? '')) return undefined;
    const directory = join(root, archive);
    try {
      const saved = JSON.parse(readFileSync(join(directory, 'summary.json'), 'utf8'));
      if (saved.session === session && saved.workspace === record.workspace && saved.summary?.turn === record.event.data.turn) {
        return { directory, summary: saved.summary };
      }
    } catch {
      return undefined;
    }
  }
  const findSummary = (session, seq) => find(session, seq)?.summary ?? summary.call(service, session, seq);
  const findDiff = async (session, seq, index, signal) => {
    const record = find(session, seq);
    if (!record) return diff.call(service, session, seq, index, signal);
    if (!Number.isSafeInteger(index) || index < 0 || index >= record.summary.files.length) return undefined;
    try {
      return JSON.parse(await readFile(join(record.directory, `${index}.json`), { encoding: 'utf8', signal }));
    } catch (error) {
      if (error.code !== 'ENOENT') throw error;
    }
  };
  service.summary = findSummary;
  service.diff = findDiff;
  return () => {
    if (service.summary === findSummary) service.summary = summary;
    if (service.diff === findDiff) service.diff = diff;
  };
}
