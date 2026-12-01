import assert from 'node:assert/strict';
import { Socket } from 'node:net';

const port = Number(process.env.DSHR_FIXTURE_PORT);
assert.ok(Number.isInteger(port) && port > 0 && port <= 65535, 'expected the fixture TCP port');

const connect = Socket.prototype.connect;
Socket.prototype.connect = function (...args) {
  const first = args[0];
  const options = Array.isArray(first) ? first[0] : first;
  const host = typeof options === 'object' ? options?.host : args[1];
  const destination = typeof options === 'object' ? options?.port : options;
  assert.ok(host === '127.0.0.1' && Number(destination) === port,
    'test process may only connect to the loopback fixture');
  return Reflect.apply(connect, this, args);
};
