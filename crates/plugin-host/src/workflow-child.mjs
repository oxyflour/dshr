import { setTimeout as delay } from 'node:timers/promises';

export async function createWorkflowActivation(load) {
  const { assertObjectJsonSchema, validateJsonSchemaValue } = await load('dsh-tools');
  return async function activate(request, cwd, callHost) {
    request.signal.throwIfAborted();
    if (request.provider !== 'spawn' || request.delivery !== 'caller' || request.cwd !== cwd
      || request.prompt.length !== 1 || request.prompt[0].type !== 'text') throw Error('invalid workflow child request');
    const schema = request.outputSchema;
    if (schema !== undefined) assertObjectJsonSchema(schema);
    const { childId } = await callHost('workflow/startChild', {
      label: request.label, prompt: request.prompt[0].text, cwd,
      selection: request.agentOptions, schema,
    });
    if (typeof childId !== 'string' || !childId) throw Error('workflow child ID is missing');
    const disposed = new AbortController();
    const signal = AbortSignal.any([request.signal, disposed.signal]);
    const result = (async () => {
      for (;;) {
        signal.throwIfAborted();
        const { settled } = await callHost('workflow/pollChild', { childId });
        if (settled) {
          const { structuredJson, ...value } = settled;
          if (structuredJson !== undefined) {
            if (schema === undefined || value.stopReason !== 'completed') throw Error('unexpected structured child result');
            const structured = JSON.parse(structuredJson);
            if (validateJsonSchemaValue(schema, structured).length > 0) return { ...value, stopReason: 'error' };
            return { ...value, structured };
          }
          return value;
        }
        await delay(40, undefined, { signal });
      }
    })();
    void result.catch(() => {});
    let disposal;
    return { childId, result, dispose() {
      disposed.abort();
      return disposal ??= callHost('workflow/disposeChild', { childId });
    } };
  };
}
