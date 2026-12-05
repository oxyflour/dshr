import { randomUUID } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';

export function mountJobs(ctx, sessionId, relay, lifetime) {
  const controller = ctx.jobController;
  const original = { list: controller.list, follow: controller.follow, kill: controller.kill };

  function remoteError(code, message, details) {
    return Object.assign(Error(message), { isDSHRemoteError: true, code, details });
  }

  function assertSession(request, invocation, operation) {
    const access = invocation && ctx.remoteAccess.decide({
      principal: invocation.peer.principal, action: 'job/' + operation, args: { request },
      resources: [{ kind: 'session', id: sessionId }],
    });
    if (request?.sessionId !== sessionId || access?.kind === 'deny') {
      throw remoteError('gateway/arguments-invalid', '当前窗口的会话已更改。');
    }
  }

  function notFound(jobId) {
    return remoteError('job/not-found', '该作业已不可用。', { sessionId, jobId });
  }

  async function send(command, signal) {
    const receipt = await relay(command, signal);
    if (signal.aborted) signal.throwIfAborted();
    if (!receipt || !Object.hasOwn(receipt, 'job')) {
      throw remoteError('gateway/service-unavailable', '作业宿主暂时不可用。');
    }
    return receipt.job;
  }

  async function* stream(operation, request, signal) {
    signal = AbortSignal.any([lifetime, signal]);
    const stream = randomUUID();
    const list = operation === 'list';
    let opened = false;
    let emptySent = false;
    try {
      while (!signal.aborted) {
        const result = await send(opened
          ? { operation: 'next', stream }
          : list ? { operation, stream } : { operation, stream, jobId: request.jobId, from: request.from }, signal)
          .catch(error => {
            if (error.code === 'gateway/service-unavailable' && (list || opened)) return { missing: true };
            throw error;
          });
        if (result === null || result.missing) {
          if (!list) {
            if (result?.missing && opened) return;
            throw notFound(request.jobId);
          }
          opened = false;
          if (!emptySent) {
            emptySent = true;
            yield { type: 'rows', jobs: [] };
          }
          await delay(250, undefined, { signal });
          continue;
        }
        opened = true;
        emptySent = false;
        if (result.error) {
          if (['JOB_NOT_FOUND', 'JOB_FORBIDDEN', 'job/not-found'].includes(result.error)) throw notFound(request.jobId);
          throw remoteError('gateway/service-unavailable', '无法读取作业状态。');
        }
        if (result.done) return;
        if (result.frame) {
          yield result.frame;
          if (result.frame.type === 'status') return;
        } else {
          await delay(list ? 200 : 60, undefined, { signal });
        }
      }
    } catch (error) {
      if (!signal.aborted) throw error;
    } finally {
      if (!lifetime.aborted && opened) {
        await send({ operation: 'close', stream }, lifetime).catch(() => {});
      }
    }
  }

  controller.list = function (request, signal) {
    assertSession(request, this.ctx.invocation, 'list');
    return stream('list', request, signal);
  };
  controller.follow = function (request, signal) {
    assertSession(request, this.ctx.invocation, 'follow');
    return stream('follow', request, signal);
  };
  controller.kill = async function (request) {
    assertSession(request, this.ctx.invocation, 'kill');
    const result = await send({ operation: 'kill', jobId: request.jobId }, lifetime);
    if (!result || result.error === 'job/not-found') throw notFound(request.jobId);
    if (result.error) throw remoteError('gateway/service-unavailable', '无法停止后台作业。');
    return result;
  };
  return () => Object.assign(controller, original);
}
