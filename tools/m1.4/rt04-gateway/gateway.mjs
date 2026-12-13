import { createRequire } from 'node:module';
const Gateway = createRequire(process.cwd() + '/package.json')('@musistudio/llms').default;
const [port, upstream] = process.argv.slice(2);
const key = process.env.DSHR_BENCHMARK_MODEL_KEY;
if (!key || !/^http:\/\/127\.0\.0\.1:\d+$/.test(upstream)) throw Error('isolated service required');
const app = new Gateway({
  logger: false, useJsonFile: false, useEnvironmentVariables: false,
  initialConfig: {
    HOST: '127.0.0.1', PORT: port, API_TIMEOUT_MS: 480000,
    providers: [{ name: 'cpu', api_base_url: upstream + '/v1/chat/completions',
      api_key: key, models: ['deepseek-flash', 'deepseek-v4-flash'] }],
  },
});
app.addHook('onRequest', async (req, res) => {
  if (req.url !== '/v1/messages' || req.method !== 'POST' ||
    (req.headers['x-api-key'] !== key && req.headers.authorization !== 'Bearer ' + key)) {
    return res.code(403).send();
  }
});
app.addHook('preHandler', async req => {
  req.body.model = 'cpu,' + req.body.model;
});
await app.start();
