import { test } from 'node:test';
import { compareHost } from './react-host-parity.mjs';

test('stock DSH ReactDOM and GPUI agree on plugin layout, theme and actions', {
  skip: !process.env.DSHR_TEST_CHROME && 'requires DSHR_TEST_CHROME', timeout: 60000,
}, compareHost);
