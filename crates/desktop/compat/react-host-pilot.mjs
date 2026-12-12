import { compareHost } from './react-host-parity.mjs';
import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';

const cleanup = new AsyncDisposableStack();
try {
  const timer = setTimeout(() => { throw new Error('Desktop parity pilot timed out'); }, 120_000);
  cleanup.defer(() => clearTimeout(timer));
  const scale = Number(readFileSync(0, 'utf8'));
  assert.ok(Number.isFinite(scale) && scale > 0, 'missing GPUI window scale');
  const pilot = { sceneMs: {}, scale };
  const samples = await compareHost({ after: fn => cleanup.defer(fn) }, pilot);
  process.stdout.write(JSON.stringify({ pilot, samples }));
} finally {
  await cleanup.disposeAsync();
}
