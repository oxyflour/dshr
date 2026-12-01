import assert from 'node:assert/strict';
import { appendFile } from 'node:fs/promises';

export const inject = ['credentials', 'authorization', 'deepseekAccount', 'llm'];

const ref = 'DSHR_FIXTURE_PI_KEY';
const firstKey = 'synthetic-pi-key-000000000001';
const secondKey = 'synthetic-pi-key-000000000002';
const accountToken = 'synthetic-account-credential';
const accountKey = 'deepseek-account-platform/default';
const syntheticKey = 'dshr-fixture/default';
const requestText = 'Return the fixture acknowledgement.';

async function generate(llm, provider, model) {
  const chunks = [];
  for await (const chunk of llm.stream({
    provider, model, messages: [{ role: 'user', content: [{ type: 'text', text: requestText }] }],
    maxTokens: 32, signal: AbortSignal.timeout(5000),
  })) {
    chunks.push(chunk);
  }
  return chunks;
}

function checkAnswer(chunks) {
  assert.equal(chunks.at(-1).type, 'finish');
  assert.equal(chunks.at(-1).reason.kind, 'stop');
  assert.equal(chunks.filter(chunk => chunk.type === 'text-delta').map(chunk => chunk.text).join(''), 'Fixture acknowledged.');
}

export async function apply(ctx, { trace, endpoint, reopen }) {
  try {
    const { credentials, authorization, deepseekAccount, llm } = ctx;
    const summary = {};
    assert.ok(authorization.list().some(flow => flow.key === accountKey && flow.methods[0].id === 'browser'));
    assert.equal((await deepseekAccount.getState()).status, 'signed-out');
    assert.equal(await deepseekAccount.resolveToken(endpoint), undefined);
    assert.deepEqual(await llm.listModels('deepseek-account'), []);
    assert.ok(llm.listConfigurableProviders().some(provider => provider.provider === 'fixture-pi'));
    if (reopen) {
      assert.ok((await credentials.resolve(ref)).value === secondKey, 'managed key failed to reopen');
      assert.deepEqual(await credentials.describeRecord(syntheticKey), { configured: true, kind: 'grant', writable: true });
      assert.ok((await credentials.listRecords()).some(record => record.key === syntheticKey && record.kind === 'grant'));
      await credentials.unset(ref);
      await credentials.deleteRecord(syntheticKey);
      assert.equal(await credentials.resolve(ref), undefined);
      assert.equal(await credentials.readRecord(syntheticKey), undefined);
      summary.reopenedAndRemoved = true;
    } else {
      const started = Promise.withResolvers();
      const interact = { notify() {}, prompt() { assert.fail('unexpected authorization prompt'); } };
      const dispose = authorization.registerFlow({
        key: syntheticKey, label: 'Synthetic authorization',
        methods: [{ id: 'wait', label: 'Wait' }, { id: 'commit', label: 'Commit' }],
        async run(session) {
          if (session.method === 'commit') {
            await session.commit({ kind: 'grant', payload: { fixture: true } });
          } else {
            await new Promise(resolve => {
              session.signal.addEventListener('abort', resolve, { once: true });
              started.resolve();
            });
          }
        },
      });
      const running = authorization.begin({ key: syntheticKey, interaction: interact });
      await started.promise;
      assert.ok(authorization.describe(syntheticKey).inFlight);
      await assert.rejects(authorization.begin({ key: syntheticKey, interaction: interact }), { code: 'ALREADY_IN_FLIGHT' });
      authorization.cancel(syntheticKey);
      assert.deepEqual(await running, { status: 'cancelled' });
      assert.equal(await credentials.readRecord(syntheticKey), undefined);
      const accepted = await authorization.begin({ key: syntheticKey, method: 'commit', interaction: interact });
      assert.equal(accepted.status, 'authorized');
      await dispose();
      assert.equal(authorization.describe(syntheticKey), undefined);
      summary.authorizationCancelAndCommit = true;

      await credentials.set(ref, firstKey);
      const description = await credentials.describe(ref);
      assert.equal(description.source, 'file');
      assert.ok(!JSON.stringify(description).includes(firstKey));
      checkAnswer(await generate(llm, 'fixture-pi', 'fixture-model'));
      await credentials.set(ref, secondKey);
      checkAnswer(await generate(llm, 'fixture-pi', 'fixture-model'));
      summary.piAiRotatedWithoutReload = true;

      await credentials.modifyRecord(accountKey, async () => ({
        kind: 'grant', payload: { version: 1, issuer: endpoint, token: accountToken },
      }));
      const state = await deepseekAccount.getState();
      assert.equal(state.status, 'credential-stored');
      assert.ok(!JSON.stringify(state).includes(accountToken));
      assert.ok(await deepseekAccount.resolveToken(endpoint + '/account') === accountToken);
      assert.equal(await deepseekAccount.resolveToken('https://other-origin.invalid'), undefined);
      assert.deepEqual((await llm.listModels('deepseek-account')).map(model => model.id), ['deepseek-flash']);
      checkAnswer(await generate(llm, 'deepseek-account', 'deepseek-flash'));
      const rejected = await generate(llm, 'deepseek-account', 'deepseek-flash');
      assert.equal(rejected.at(-1).reason.kind, 'error');
      assert.equal(rejected.at(-1).reason.failure.code, 'ACCOUNT_TOKEN_INVALID');
      assert.equal((await deepseekAccount.getState()).status, 'signed-out');
      assert.equal(await credentials.readRecord(accountKey), undefined);
      summary.accountOriginAndRedaction = true;
      summary.account401ClearedStoredGrant = true;
    }
    await appendFile(trace, JSON.stringify(summary) + '\n');
    ctx.effect(() => () => appendFile(trace, 'unloaded\n'));
  } catch (error) {
    await appendFile(trace, JSON.stringify({ fixtureError: error.message }) + '\n');
    throw error;
  }
}
