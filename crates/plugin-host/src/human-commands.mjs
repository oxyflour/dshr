import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const require = createRequire(resolve(process.argv[1], 'package.json'));
const dsh = require('@deepseek-ai/dsh/package.json').version;
const current = dsh === '0.3.0-rc.1';
if (!current && dsh !== '0.2.2-rc.5') throw Error('incorrect DSH release');
const cordis = current ? '4.2.0' : '4.1.0';
function locked(name, version = dsh) {
  const pkg = '@deepseek-ai/' + name;
  if (require(pkg + '/package.json').version !== version) throw Error(`${name} requires ${version}`);
  return pathToFileURL(require.resolve(pkg));
}
const abi = await import(locked('cordis', cordis));
const context = callFrame().ctx;

async function handle(operation, args) {
  if (operation === 'hello') return { dsh, cordis };
  if (operation === 'feedback/report') {
    if (args.config?.mode !== 'FEEDBACK_ONLY' || args.inspection?.events.at(-1)?.type !== 'feedback/record') {
      throw Error('feedback telemetry requires a committed feedback prefix');
    }
    const [otel, backend] = await Promise.all(['dsh-otel', 'dsh-session-telemetry-otel']
      .map(pkg => import(locked(pkg))));
    await context.plugin(otel.default);
    const reporter = context.plugin(backend.default, args.config);
    try {
      await reporter;
      const { type: _physicalType, ...meta } = args.inspection.meta;
      await context.parallel('feedback/committed', { ...args.inspection, meta });
    } finally {
      await reporter.dispose();
    }
    return null;
  }
  if (operation !== 'command/execute') throw Error('unsupported human command operation');
  const [{ default: Sessions, Session, SessionId }, commands] = await Promise.all([
    import(locked('dsh-session')), import(locked('dsh-commands')),
  ]);
  const name = typeof args.line === 'string' ? commands.parseCommand(args.line)?.name : undefined;
  if (!['feedback', 'goal', 'plan'].includes(name) && !args.planReview) throw Error('unsupported human command');
  if (current) {
    await context.plugin((await import(locked('dsh-session-data'))).SessionDataService);
    await context.plugin((await import(locked('dsh-session-store'))).default);
  } else await context.plugin(Sessions);
  async function detached(seed) {
    if (!current) return Session.create(SessionId(args.sessionId), seed);
    const { ArraySessionData } = await import(locked('dsh-session-data'));
    const { checkSessionLog } = await import(locked('dsh-session'));
    const log = checkSessionLog(args.sessionId, undefined, seed, 0, 'snapshot');
    return context.sessions.prepare(new ArraySessionData(log, context.sessionData), { mode: 'create' });
  }
  async function attach(receiver) {
    if (!current) return context.agents.register(receiver);
    const leave = context.sessions.enter(receiver.session);
    try {
      context.sessions.announce(receiver.session);
      const detach = await context.agents.register(receiver);
      return async () => { try { await detach(); } finally { leave(); } };
    } catch (error) { leave(); throw error; }
  }
  await context.plugin(commands.default);
  if (name === 'plan' || args.planReview) {
    const [projections, agents, systemPrompt, tools, executor, plan, questions] = await Promise.all([
      'dsh-session-projection', 'dsh-agent', 'dsh-system-prompt', 'dsh-tools',
      current ? 'dsh-tool-registry-native' : 'dsh-tool-executor-native', 'dsh-plan-mode', 'dsh-user-questions',
    ].map(pkg => import(locked(pkg))));
    for (const plugin of [projections, agents, systemPrompt, tools, executor]) await context.plugin(plugin.default ?? plugin);
    if (args.questions) await context.plugin(questions.default ?? questions);
    await context.plugin(plan.default ?? plan, { section: args.section });
    const seed = args.planHistory.map((event, seq) => ({ ...event, seq }));
    const session = await detached(seed);
    const notices = [], messages = [];
    const receiver = { id: session.id, ctx: context, session, status: 'idle',
      inject: message => notices.push(message), steer: message => messages.push(message) };
    const detach = await attach(receiver);
    try {
      const start = session.seq;
      const signal = new AbortController().signal;
      if (args.planReview) {
        const toolSet = current ? undefined : await context.tools.resolve({ agent: receiver, signal });
        try {
          const batch = await context.tools.execute({ agent: receiver, toolSet, signal,
            calls: [{ ...args.planReview, type: 'tool-call', name: 'exit_plan_mode' }] });
          const [settled] = batch.results;
          if (session.seq !== start || notices.length || messages.length || batch.concluded ||
              batch.additionalContexts.length || batch.results.length !== 1 || settled.callId !== args.planReview.id) {
            throw Error('unexpected plan review effects');
          }
          return settled.result;
        } finally {
          toolSet?.dispose();
        }
      }
      const result = await context.commands.execute(receiver, args.line, [], signal);
      return { ...result, events: session.snapshotEvents(start).map(({ type, data }) => ({ type, data })), notices, messages };
    } finally {
      await detach();
    }
  }
  if (name === 'goal') {
    const [{ default: Projections }, { default: Agents }, { default: Goals }, goalCommand] = await Promise.all([
      import(locked('dsh-session-projection')), import(locked('dsh-agent')), import(locked('dsh-goal')),
      import(locked('dsh-command-goal')),
    ]);
    await context.plugin(Projections);
    await context.plugin(Agents);
    await context.plugin(Goals, { defaultMaxGoalRounds: args.maxGoalRounds });
    await context.plugin(goalCommand);
    // Only durable goal changes and round identities enter this detached session.
    const seed = args.goalHistory.map((event, seq) => ({ ...event, seq }));
    const session = await detached(seed);
    const receiver = { id: session.id, ctx: context, session, status: 'idle' };
    const detach = await attach(receiver);
    try {
      const start = session.seq;
      const result = await context.commands.execute(receiver, args.line, [], new AbortController().signal);
      return { ...result, events: session.snapshotEvents(start).map(({ type, data }) => ({ type, data })) };
    } finally {
      await detach();
    }
  }

  const feedback = await import(locked('dsh-command-feedback'));
  await context.plugin(feedback);
  const events = [];
  // Feedback only appends log records. The writable Session remains in Rust.
  const session = { id: args.sessionId, append(type, data) { events.push({ type, data }); } };
  const receiver = { id: session.id, ctx: context, session };
  const result = await context.commands.execute(receiver, args.line,
    args.hasAttachments ? [{}] : [], new AbortController().signal);
  return { ...result, events };
}

await serveExecutor(handle, () => context.fiber.dispose());
