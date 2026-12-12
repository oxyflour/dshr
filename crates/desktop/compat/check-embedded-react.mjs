// Reuse the stock interaction cases, changing only the test transport.
import { execFileSync } from 'node:child_process';
import { useEmbeddedFixture } from './react-test-worker.mjs';

const build = execFileSync('cargo', ['test', '--locked', '-p', 'dshr-desktop', '--bin', 'dshr',
  '--no-run', '--message-format=json'], { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
const fixture = build.trim().split('\n').map(line => JSON.parse(line))
  .find(row => row.target?.name === 'dshr' && row.profile?.test && row.executable);
if (!fixture) throw new Error('Missing embedded Client test binary');
useEmbeddedFixture(fixture.executable);
for (const name of ['cordis', 'tool-cards', 'workspace', 'composer', 'questions', 'approval']) {
  await import('./react-' + name + '.test.mjs');
}
