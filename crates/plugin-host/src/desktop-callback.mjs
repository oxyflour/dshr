import { createServer as createCallbackListener } from 'node:http';

// A single loopback callback for a Core-selected method. There is no document
// root, gateway, profile loader or listener while the service is idle.
export function callbackEndpoint(ctx, grant) {
  let current;
  function close(slot) {
    if (current !== slot) return;
    current = undefined;
    clearTimeout(slot.timer);
    slot.server.close();
    slot.server.closeAllConnections();
  }
  ctx.effect(() => () => { if (current) close(current); });

  async function origin() {
    if (current) return current.ready;
    const slot = {};
    current = slot;
    const server = slot.server = createCallbackListener({ requestTimeout: 10000, headersTimeout: 5000 },
      (req, res) => {
        if (!slot.handler || req.method !== 'GET' || req.headers.host !== slot.authority ||
            req.url.split('?')[0] !== grant.path) {
          res.writeHead(404, { 'cache-control': 'no-store' }).end();
          return;
        }
        slot.handler(req, res);
      });
    slot.ready = new Promise((resolve, reject) => {
      server.on('error', error => { close(slot); reject(error); });
      server.listen(0, '127.0.0.1', () => {
        if (current !== slot) return reject(Error('Expired callback'));
        slot.authority = '127.0.0.1:' + server.address().port;
        // Bound the gap between invocation and registration. Once registered,
        // the original service owns the attempt deadline and disposer.
        slot.timer = setTimeout(() => close(slot), 15000);
        resolve('http://' + slot.authority);
      });
    });
    return slot.ready;
  }

  return {
    service: {
      register({ kind, path, handler }) {
        const slot = current;
        if (!slot?.authority || slot.handler || kind !== 'exact' || path !== grant.path ||
            typeof handler !== 'function') throw Error('Unbound callback');
        clearTimeout(slot.timer);
        slot.handler = handler;
        return () => close(slot);
      },
    },
    async argumentsFor(method, params) {
      if (method !== grant.method) return params;
      const args = [...params];
      args.splice(grant.index, 0, await origin());
      return args;
    },
  };
}
