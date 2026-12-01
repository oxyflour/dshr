import assert from 'node:assert/strict';
import { appendFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

export const inject = ['agents', 'agentTeams', 'subagents', 'llm', 'tools', 'ptcRuntime', 'workflowEngine', 'sandboxPolicy', 'sessions'];

const sessionId = 'session-team-workflow-fixture';
const provider = 'fixture-local';
const model = 'fixture-text';
const answer = 'Fixture child acknowledged.';
const rootPrompt = 'Run the explicit parent tool fixture.';
const rootAnswer = 'Fixture parent tool completed.';

export async function apply(ctx, { installAnchor, trace, workspace, reopen }) {
  let handle;
  try {
    const require = createRequire(installAnchor);
    const { LlmAdapter, createUserMessage } = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-llm')));
    let rootTurn;
    class ScriptedAdapter extends LlmAdapter {
      async *stream({ messages, tools, signal }) {
        signal?.throwIfAborted();
        const isRoot = rootTurn !== undefined && messages.some(message => message.role === 'user'
          && message.content.some(block => block.type === 'text' && block.text === rootPrompt + ' ' + rootTurn.name));
        let text = answer;
        if (isRoot) {
          const id = 'call_fixture_root_' + rootTurn.name;
          const result = messages.findLast(message => message.role === 'tool' && message.toolCallId === id);
          if (result === undefined) {
            assert.ok(tools.some(tool => tool.name === rootTurn.name));
            const { name, args } = rootTurn;
            const argumentsText = JSON.stringify(args);
            yield { type: 'block-start', index: 0, blockType: 'tool-call' };
            yield { type: 'tool-call-delta', index: 0, id, name, argumentsDelta: argumentsText };
            yield { type: 'block-end', index: 0, block: { type: 'tool-call', id, name, arguments: argumentsText } };
            yield { type: 'finish', reason: { kind: 'tool-calls' } };
            return;
          }
          const output = JSON.stringify(result.content);
          assert.ok(!result.isError && rootTurn.resultIncludes.every(value => output.includes(value)), output);
          rootTurn.returned = true;
          text = rootAnswer;
        } else {
          assert.ok(JSON.stringify(messages).includes('Return the isolated child acknowledgement.'));
        }
        yield { type: 'block-start', index: 0, blockType: 'text' };
        yield { type: 'text-delta', index: 0, text };
        yield { type: 'block-end', index: 0, block: { type: 'text', text } };
        yield { type: 'finish', reason: { kind: 'stop' } };
      }
    }
    ctx.llm.registerAdapter([provider], new ScriptedAdapter());
    const agentOptions = { provider, model };
    if (!reopen) {
      // The loop may acquire its dependencies after this Loader row starts.
      for (let attempt = 0; ; attempt++) {
        try {
          handle = await ctx.agents.create({ sessionId, meta: { cwd: workspace }, agentOptions });
          break;
        } catch (error) {
          if (attempt >= 100 || !error.message.includes('no agent factory registered')) throw error;
          await delay(10);
        }
      }
    } else {
      handle = await ctx.agents.resume({ resumeSessionId: sessionId, agentOptions });
    }
    const { agent } = handle;
    await agent.whenIdle();
    const signalForCall = () => AbortSignal.timeout(12_000);
    async function withTools(signal, use) {
      const toolSet = await ctx.tools.resolve({ agent, modelSelection: agentOptions, signal });
      try { return await use(toolSet); }
      finally { toolSet.dispose(); }
    }
    const names = () => withTools(signalForCall(), toolSet => ctx.tools.definitions(agent, toolSet).map(tool => tool.name));
    let count = 0;
    async function call(name, args, signal = signalForCall()) {
      const id = 'call_fixture_' + ++count;
      const result = await withTools(signal, toolSet => ctx.tools.execute({ agent, signal, toolSet,
        calls: [{ type: 'tool-call', id, name, arguments: args }] }));
      assert.equal(result.results.length, 1);
      assert.equal(result.results[0].callId, id);
      return result.results[0].result;
    }
    const resultText = result => result.content.filter(item => item.type === 'text').map(item => item.text).join('\n');
    const successText = result => {
      assert.equal(result.isError, false, resultText(result));
      return resultText(result);
    };
    async function driveModelTool(name, args, resultIncludes) {
      rootTurn = { name, args, resultIncludes, returned: false };
      agent.followup(createUserMessage({
        content: [{ type: 'text', text: rootPrompt + ' ' + name }], source: { kind: 'user' },
      }));
      await agent.whenIdle();
      assert.equal(rootTurn.returned, true,
        JSON.stringify(agent.session.eventAt(agent.session.seq - 1)?.data));
    }
    const exercise = {};
    const executor = ctx.tools.selectExecutor(agent);
    const projected = await withTools(signalForCall(), toolSet =>
      executor.describe(ctx.tools.definitions(agent, toolSet)).schemas.map(tool => tool.name));
    if (reopen) {
      assert.ok(ctx.agentTeams.isEnabled(agent));
      assert.deepEqual(ctx.agentTeams.listTasks(agent).map(task => [task.subject, task.revision, task.ready]), [
        ['First task', 3, false], ['Second task', 1, true],
      ]);
      assert.ok(projected.includes('run_code'));
      await driveModelTool('run_code', {
        code: 'const board = await tools.team_task_list({ready: true}); return { value: 17 + 25, subject: board.tasks[0].subject };',
        description: 'Read the reopened fixture board from the isolated program.',
      }, ['42', 'Second task']);
      exercise.teamReopened = true;
      exercise.explicitPtcNestedToolReturned = true;
    } else {
      assert.equal(ctx.agentTeams.isEnabled(agent), false);
      const defaultNames = await names();
      assert.ok(!defaultNames.includes('team_task_create'));
      assert.ok(!projected.includes('run_code'));
      assert.ok(defaultNames.includes('list_agents'));
      assert.ok(defaultNames.includes('send_message'));
      assert.ok(!defaultNames.includes('interrupt_agent'));
      const tree = successText(await call('list_agents', {}));
      assert.ok(tree.includes('root agent'), tree);
      const missing = await call('send_message', { agent: 'missing-fixture-child', message: 'Fixture message.' });
      assert.equal(missing.isError, true);
      const waiting = new AbortController();
      const waitResult = call('wait_agent', { timeout_ms: 10_000 }, waiting.signal);
      await delay(50);
      waiting.abort(new Error('Fixture wait cancelled.'));
      assert.equal((await waitResult).isError, true);
      await ctx.agentTeams.setEnabled(agent, true);
      assert.ok((await names()).includes('team_task_create'));
      const first = JSON.parse(successText(await call('team_task_create', { subject: 'First task', description: 'Fixture prerequisite.' })));
      const second = JSON.parse(successText(await call('team_task_create', { subject: 'Second task',
        description: 'Fixture depends on the first task.', blocked_by: [first.id] })));
      assert.equal(second.ready, false);
      const owner = JSON.parse(successText(await call('team_task_update', {
        task_id: first.id, expected_revision: first.revision, action: 'claim',
      })));
      assert.equal(owner.revision, 2);
      const stale = await call('team_task_update', { task_id: first.id, expected_revision: 1, action: 'complete' });
      assert.equal(stale.isError, true);
      assert.equal(JSON.parse(successText(await call('team_task_get', { task_id: first.id }))).revision, 2);
      const completed = JSON.parse(successText(await call('team_task_update', {
        task_id: first.id, expected_revision: owner.revision, action: 'complete',
      })));
      assert.equal(completed.revision, 3);
      assert.equal(completed.status, 'completed');
      assert.equal(JSON.parse(successText(await call('team_task_list', { ready: true }))).tasks[0].id, second.id);
      exercise.teamToolModeAndCas = true;
      exercise.subagentControlDefaultMissingTargetAndCancelledWait = true;

      const runtime = ctx.ptcRuntime;
      const sandboxPolicy = ctx.sandboxPolicy.resolve({ session: agent.session });
      assert.equal(sandboxPolicy.mode, 'workspace-write');
      const direct = await runtime.run(runtime.resolve({ program: 'return 17 + 25;', bindings: [], sandboxPolicy,
        timeoutMs: 5000, signal: AbortSignal.timeout(8000) }));
      assert.equal(direct.error, undefined, JSON.stringify(direct.error));
      assert.equal(direct.value, 42);
      exercise.ptcProviderArithmetic = true;

      await driveModelTool('workflow', {
        meta: { name: 'fixture-child', description: 'Run a single in-memory child with a scripted model.' },
        script: 'phase("fixture-phase"); return { total: args.left + args.right, child: await agent("Return the isolated child acknowledgement.", { provider: "fixture-local", model: "fixture-text" }) };',
        args: { left: 17, right: 25 },
      }, ['42', answer]);
      exercise.workflowChildResult = true;

      const ready = Promise.withResolvers();
      const removePhaseListener = ctx.on('workflow/phase', ({ meta }, title) => {
        if (meta.name === 'fixture-cancel' && title === 'fixture-running') ready.resolve();
      });
      const cancelRun = ctx.workflowEngine.start({
        parent: agent, meta: { name: 'fixture-cancel', description: 'Wait for a cancellation in a local process.' },
        script: 'phase("fixture-running"); await new Promise(() => {});',
      });
      try {
        const timeout = AbortSignal.timeout(8_000);
        await Promise.race([ready.promise,
          cancelRun.result.then(result => { assert.fail('workflow settled before cancellation: ' + result.stopReason); }),
          new Promise((_, reject) => timeout.addEventListener('abort', () => reject(timeout.reason), { once: true }))]);
        cancelRun.cancel();
        const cancelled = await cancelRun.result;
        assert.match(cancelled.stopReason, /abort|cancel/);
      } finally {
        await removePhaseListener();
        await cancelRun.dispose();
      }
      exercise.runningWorkflowCancelAndDispose = true;
    }
    await ctx.sessions.flush(agent.session);
    await appendFile(trace, JSON.stringify(exercise) + '\n');
    ctx.effect(() => () => appendFile(trace, 'unloaded\n'));
  } catch (error) {
    await appendFile(trace, JSON.stringify({ fixtureError: error.message }) + '\n');
    throw error;
  } finally {
    await handle?.dispose();
  }
}
