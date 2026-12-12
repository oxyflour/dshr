// The formatter receives immutable input for one export. No session service,
// controller, HTTP listener, or file destination is available to it.
const exporter = await import(moduleUrl('dsh-session-log-export'));
await serveExecutor(async (operation, args, callHost, signal = new AbortController().signal) => {
  if (operation === 'hello') {
    if (args.attachment) {
      const plugin = await import(moduleUrl('dsh-attachment-local'));
      await root.plugin(plugin.default ?? plugin, args.attachment);
    }
    return { dsh, cordis };
  }
  if (operation !== 'session/export') throw Error('Unexpected session export operation');
  const send = async data => {
    for (let i = 0; i < data.length; i += 128 * 1024) {
      await callHost('export/chunk', Buffer.from(data.subarray(i, i + 128 * 1024)).toString('base64'));
    }
  };
  const [selected, ...children] = args.logs;
  if (args.markdown) {
    await send(Buffer.from(exporter.formatSessionMarkdown(selected.events)));
    return true;
  }
  const byId = new Map(children.map(log => [log.header.id, log]));
  const lineage = { descendants: [] };
  const nodes = new Map([[selected.header.id, lineage]]);
  for (const { header } of children) {
    const node = { session: { header }, descendants: [] };
    nodes.get(header.parentSession).descendants.push(node);
    nodes.set(header.id, node);
  }
  const deps = {
    attachments: root.get('attachments'),
    sessionQuery: { traceSession: () => lineage },
    sessionPersistence: {
      async open(id, access) {
        if (access !== 'read' || !byId.has(id)) throw Error('Invalid export scope');
        const { header, events } = byId.get(id);
        return {
          header, async read() { return { events }; },
          async close() {}, async [Symbol.asyncDispose]() {},
        };
      },
    },
  };
  const content = exporter.serializeSessionLog(selected.header, selected.events);
  const stream = exporter.streamSessionLogZip(deps, content, selected.header.id, true, args.level, signal);
  for await (const chunk of stream) await send(chunk);
  return true;
}, () => root.fiber.dispose());
