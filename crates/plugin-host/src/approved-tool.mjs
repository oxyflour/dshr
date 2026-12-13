// Each approved CLI operation has a fresh executor. Use the same Cordis
// call frames as Desktop, with only the imports selected by Core.
let abi;

// Cordis traces service access through the caller. Keep the original receiver
// without exposing the owner's Context, registry or ungranted methods.
export function grantedPort(service, { methods = [], snapshot = {} }) {
  const port = Object.create(null);
  function bind(method) {
    if (Object.hasOwn(port, method) || typeof service[method] !== 'function') {
      throw Error('Invalid service grant');
    }
    return service[method].bind(service);
  }
  for (const method of methods) port[method] = bind(method);
  for (const [method, params] of Object.entries(snapshot)) {
    const value = Object.freeze(bind(method)(...params));
    port[method] = () => value;
  }
  return Object.freeze(port);
}

async function invokeApprovedTool(context, operation) {
  const { schema, callId, arguments: args, providers } = operation;
  const matches = tool => tool && isDeepStrictEqual({
    name: tool.name, description: tool.description, parameters: tool.parameters,
  }, schema);
  const unavailable = () => fail('PLUGIN_TOOL_UNAVAILABLE', 'The selected profile needs the locked tool definition.');
  if (!matches(context.get('tools')?.get(schema.name))) return unavailable();

  abi ??= await import(locked('cordis', cordis));
  const resources = [];
  const services = new Map();
  const events = Object.create(null);
  async function mount(entry, plugin) {
    const required = Object.keys(abi.Inject.resolve(plugin.inject));
    if (!isDeepStrictEqual(required.slice().sort(), entry.requires.slice().sort())) {
      throw Error('Unexpected service dependencies');
    }
    const inputs = new Map(required.map(key => {
      if (!services.has(key)) throw Error('Missing granted service');
      return [key, services.get(key)];
    }));
    const frame = callFrame(inputs, events);
    resources.push(frame);
    await frame.run(plugin, entry);
    if (entry.provides) {
      const value = frame.outputs.get(entry.provides);
      if (!value || services.has(entry.provides)) throw Error('Invalid service registration');
      services.set(entry.provides, value);
    }
  }
  try {
    for (const entry of providers) {
      const module = await import(locked(entry.name.slice('@deepseek-ai/'.length)));
      await mount(entry, entry.symbol ? module[entry.symbol] : module.default ?? module);
    }
    for (const [key, grant] of Object.entries(operation.imports)) {
      const service = context.get(key);
      if (!service || services.has(key)) return unavailable();
      services.set(key, grantedPort(service, grant));
    }
    const name = operation.package;
    const [scope, pkg] = name.split('/');
    if (scope !== '@deepseek-ai') return unavailable();
    locked(pkg);
    const module = await import(pathToFileURL(require.resolve(name)));
    await mount({ name, requires: ['tools', ...Object.keys(operation.imports)] }, module.default ?? module);
    const definition = services.get('tools').get(schema.name);
    if (!matches(definition)) return unavailable();
    const text = await definition.execute(args, { callId, signal: new AbortController().signal });
    if (typeof text !== 'string') throw Error('Invalid tool result');
    return { ok: true, text };
  } catch (error) {
    const code = typeof error?.code === 'string' && /^[A-Z][A-Z0-9_]{0,63}$/.test(error.code)
      ? error.code : 'TOOL_EXECUTION_FAILED';
    return fail(code, 'The locked tool rejected the operation.');
  } finally {
    let failure;
    for (const frame of resources.reverse()) {
      try { await frame.dispose(); } catch (error) { failure ??= error; }
    }
    if (failure) throw failure;
  }
}
