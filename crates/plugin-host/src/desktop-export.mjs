// The formatter receives immutable input for one export. No session service,
// controller, HTTP listener, or file destination is available to it.
async function exportSession(args, callHost, signal) {
  const exporter = await import(moduleUrl('dsh-session-log-export'));
  signal.throwIfAborted();
  const scope = root.isolate('attachments');
  let fiber;
  try {
    if (args.attachment) {
      const plugin = await import(moduleUrl('dsh-attachment-local'));
      signal.throwIfAborted();
      fiber = await scope.plugin(plugin.default ?? plugin, args.attachment);
    }
    return await streamExport(exporter, scope, args, callHost, signal);
  } finally {
    await fiber?.dispose();
  }
}

async function streamExport(exporter, scope, args, callHost, signal) {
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
    attachments: scope.get('attachments'),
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
}
