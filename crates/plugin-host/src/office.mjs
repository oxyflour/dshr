import { isDeepStrictEqual } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';

export function createOfficeHandlers(ctx, load) {
  let active;
  let schemas;
  let attachmentDefaults;
  let toolFiber;
  let toolConfig;
  const session = {
    get id() { return active.sessionId; },
    requestHeader: () => ({ tools: schemas, config: active.route }),
  };
  const agent = { get id() { return session.id; }, session, get options() { return active.route; } };
  async function request(operation, args) {
    const reply = await active.callHost(`office/${operation}`, args);
    if (reply?.error) throw Object.assign(new Error(reply.error.message), { code: reply.error.code });
    return reply;
  }
  ctx.provide('agents', { get: id => id === agent.id ? agent : undefined, list: () => [agent] });
  ctx.provide('subagents', {
    rootOf(caller) {
      if (caller !== agent) throw Error('Office tool requested an unknown delegation caller');
      return active.outputOwner === session.id ? agent : { session: { id: active.outputOwner } };
    },
  });
  ctx.provide('workingDirectory', { ensure: async () => active.cwd });
  ctx.provide('fs', {
    resolve: displayPath => ({ displayPath }),
    async stat(target) {
      const info = await request('stat', { path: target.displayPath });
      target.path = info?.path;
      return info ?? undefined;
    },
    processPath: target => target.path,
    processPathFromHostPath: path => path,
    async readByteRange(target, { offset, length }, signal) {
      signal.throwIfAborted();
      const data = await request('read', { path: target.displayPath, offset, length });
      return Buffer.from(data, 'base64');
    },
    async readBytes(target, signal, maxBytes) {
      const stat = await request('stat', { path: target.displayPath });
      if (stat.size > maxBytes) throw Object.assign(new Error('Office source exceeds the byte limit'), { code: 'FS_TOO_LARGE' });
      const data = Buffer.alloc(stat.size);
      for (let offset = 0; offset < data.length;) {
        signal.throwIfAborted();
        const length = Math.min(128 * 1024, data.length - offset);
        const chunk = Buffer.from(await request('read', { path: target.displayPath, offset, length }), 'base64');
        if (chunk.length !== length) throw Error('Office source changed during read');
        chunk.copy(data, offset);
        offset += chunk.length;
      }
      return data;
    },
  });
  ctx.provide('llm', {
    resolveModelInfo: async () => ({ inputModalities: active.imageLimits ? ['text', 'image'] : ['text'] }),
  });
  ctx.provide('attachments', {
    get imageLimits() {
      return { ...attachmentDefaults, maxImageBytes: Math.min(attachmentDefaults.maxImageBytes, active.imageLimits.maxImageBytes) };
    },
    async saveImages(images) {
      const refs = [];
      for (const { data, name, mediaType } of images) {
        await request('image-open', { name, mediaType, bytes: data.byteLength });
        for (let offset = 0; offset < data.byteLength; offset += 128 * 1024) {
          await request('image-chunk', Buffer.from(data.subarray(offset, offset + 128 * 1024)).toString('base64'));
        }
        refs.push(await request('image-save', null));
      }
      return refs;
    },
    isAttachmentError: error => typeof error?.code === 'string',
  });
  async function mountTool(config) {
    if (toolFiber && isDeepStrictEqual(toolConfig, config)) return;
    await toolFiber?.dispose();
    toolFiber = undefined;
    const pkg = await load(load.registryRelease ? 'dsh-tool-document' : 'dsh-tool-office');
    const fiber = ctx.plugin(pkg.default ?? pkg, config);
    try {
      await fiber;
      const { projectToolSchema } = await load('dsh-tools');
      const actual = load.registryRelease ? ctx.tools.getAll(agent).map(tool => projectToolSchema(tool, false))
        : ctx.tools.schemas();
      if (!isDeepStrictEqual(JSON.parse(JSON.stringify(actual)), schemas)) {
        throw Error('Office tool schemas differ from the locked Desktop definitions');
      }
      toolFiber = fiber;
      toolConfig = config;
    } catch (error) {
      await fiber.dispose();
      throw error;
    }
  }
  return {
    async open(settings) {
      if (settings.schemas === null) {
        const pkg = await load('dsh-office-kit');
        await ctx.plugin(pkg.default ?? pkg, settings.kit);
        return;
      }
      const attachments = await load('dsh-attachment-local');
      attachmentDefaults = {
        maxImageBytes: attachments.DEFAULT_MAX_IMAGE_BYTES,
        maxImagesPerMessage: attachments.DEFAULT_MAX_IMAGES_PER_MESSAGE,
        maxMessageImageBytes: attachments.DEFAULT_MAX_MESSAGE_IMAGE_BYTES,
        maxImagePixels: attachments.DEFAULT_MAX_IMAGE_PIXELS,
        maxImageDimension: attachments.DEFAULT_MAX_IMAGE_DIMENSION,
      };
      for (const name of ['dsh-system-prompt', 'dsh-tools', 'dsh-tool-executor-native', 'dsh-office-kit']) {
        const pkg = await load(name);
        await ctx.plugin(pkg.default ?? pkg, name === 'dsh-office-kit' ? settings.kit : undefined);
      }
      schemas = settings.schemas;
    },
    async execute(args, callHost) {
      active = { ...args, callHost };
      const operation = new AbortController();
      const done = new AbortController();
      const cancellation = (async () => {
        try {
          while (!done.signal.aborted) {
            if (await request('cancelled', null)) {
              operation.abort(Error('Office call cancelled'));
              return;
            }
            await delay(80, undefined, { signal: done.signal });
          }
        } catch (error) {
          if (!done.signal.aborted) operation.abort(error);
        }
      })();
      try {
        const { signal } = operation;
        if (!args.preview) await mountTool(args.tool);
        if (args.preview) {
          const { extension, bytes } = args.preview;
          const version = args.callId;
          const { pdf } = await ctx.officeKit.convert({ extension, priority: 'foreground',
            source: { key: version, version, bytes, async read(upstream, maxBytes) {
              if (bytes > maxBytes) throw Error('Office preview exceeds the source limit');
              const buffer = Buffer.alloc(bytes);
              for (let offset = 0; offset < bytes;) {
                upstream.throwIfAborted();
                const length = Math.min(128 * 1024, bytes - offset);
                const chunk = Buffer.from(await request('read', { offset, length }), 'base64');
                if (chunk.length !== length) throw Error('Incomplete Office preview source');
                chunk.copy(buffer, offset);
                offset += length;
              }
              return { bytes: buffer, version };
            } },
          }, signal);
          for (let offset = 0; offset < pdf.length; offset += 128 * 1024) {
            signal.throwIfAborted();
            await request('page-data', Buffer.from(pdf.subarray(offset, offset + 128 * 1024)).toString('base64'));
          }
          return { callId: args.callId, result: { bytes: pdf.length } };
        }
        // The Rust step has already admitted these schemas. The original when
        // handler also sees them in the request header of this execution view.
        const toolSet = load.registryRelease ? undefined : await ctx.tools.resolve({ agent, signal, selection: args.route });
        try {
          const batch = await ctx.tools.execute({ agent, signal, toolSet,
            calls: [{ type: 'tool-call', id: args.callId, name: args.name, arguments: args.arguments }] });
          if (batch.results.length !== 1 || batch.concluded || batch.additionalContexts.length) {
            throw Error('unexpected Office tool result');
          }
          return batch.results[0];
        } finally { toolSet?.dispose(); }
      } finally {
        done.abort();
        await cancellation;
        active = undefined;
      }
    },
    dispose: () => ctx.fiber.dispose(),
  };
}
