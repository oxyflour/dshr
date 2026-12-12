import { createInterface } from 'node:readline';
import { desktopBootEntries } from '../../../tools/dsh/desktop-plugin-graph.mjs';
import { createClientRuntime } from './react-runtime.mjs';

// Read the archive bytes directly when Node is launched by Electron.
process.noAsar = true;

async function connectInput({ url: address, signal }) {
  const url = new URL(address);
  if (url.protocol !== 'http:' || !['127.0.0.1', '[::1]', 'localhost'].includes(url.hostname)) {
    throw new Error('Expected a loopback Desktop Host');
  }
  const start = await fetch(url, { redirect: 'manual', signal });
  const next = new URL(start.headers.get('location'), url);
  const cookie = start.headers.getSetCookie().map(value => value.split(';', 1)[0]).join('; ');
  if (!start.headers.has('location') || next.origin !== url.origin || !cookie) {
    throw new Error('Desktop Host authentication failed');
  }
  await start.body?.cancel();
  const page = await fetch(next, { headers: { cookie }, redirect: 'error', signal });
  if (!page.ok) throw new Error('Desktop Client catalog unavailable');
  const enabled = new Set(desktopBootEntries(await page.text()).map(({ id }) => id));
  return {
    enabled,
    async call(method, args, cancellation) {
      const response = await fetch(new URL('/api/' + method, url), {
        method: 'POST', redirect: 'error',
        signal: cancellation ? AbortSignal.any([signal, cancellation]) : signal,
        headers: { cookie, origin: url.origin, 'content-type': 'application/json' },
        body: JSON.stringify({ type: 'client-request', method, rpcId: method, payload: { args } }),
      });
      if (!response.ok) throw new Error(method + ': HTTP ' + response.status);
      return (await response.json()).result;
    },
  };
}

const mode = process.argv[3] ?? 'approval';
const send = message => process.stdout.write(JSON.stringify(message) + '\n');
const runtime = createClientRuntime(process.argv[2], connectInput);
const client = runtime.open(mode, send);
const input = createInterface({ input: process.stdin });
input.on('line', line => {
  try {
    client.receive(JSON.parse(line));
  } catch (error) {
    client.error(error);
  }
});
input.on('close', runtime.close);
