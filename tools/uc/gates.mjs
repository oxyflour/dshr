import { isDeepStrictEqual as same } from 'node:util';
import { digest } from './source.mjs';

export const scenarios = {
  'session.fork': ['create', 'append', 'fork', 'close', 'reopen', 'inspect'],
  'tool.cancel': ['request', 'awaitApproval', 'abort', 'checkWrites', 'reopen'],
  'client.lifecycle': ['mount', 'switch', 'unload', 'reload', 'close'],
  'profile.activate': ['compose', 'activate', 'listServices', 'unload'],
};
const roles = ['officialActive', 'officialCandidate', 'localActive', 'localCandidate'];
const hash = value => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);

export function differential(input, traces) {
  if (!Array.isArray(input) || !input.length || !traces) return { status: 'missing' };
  const observations = [];
  for (const role of roles) {
    const run = traces[role];
    if (!run || !hash(run.binary) || !same(run.steps?.map(s => s.action), input)
      || !run.steps.every(s => Array.isArray(s.events) && Array.isArray(s.effects)
        && Object.hasOwn(s, 'result'))) return { status: 'incomplete', role };
    observations.push(run.steps);
  }
  const [a, b, c, d] = observations;
  return { status: same(a, c) && same(b, d) ? 'matched' : 'different',
    upstreamChanged: !same(a, b), activeMatches: same(a, c), candidateMatches: same(b, d),
    localChanged: !same(c, d) };
}

export const dataPairs = ['officialActive-localCandidate', 'officialCandidate-localCandidate',
  'localCandidate-officialCandidate', 'localActive-localCandidate', 'localCandidate-localActive',
  'localCandidate-localCandidate'];
const required = {
  G1: ['desktop.active', 'desktop.candidate', 'npm.dependencies'],
  G2: ['dynamicRegistrations', 'unparsedSources'],
  G3: ['impactReview'],
  G4: ['functionalRegression'],
  G5: [...dataPairs, 'tailRecovery', 'singleWriter', 'migrationFailure'],
  G6: ['processLifetime', 'coreOwnership', 'interaction', 'recovery'],
  G7: ['startup', 'session', 'memory', 'tool', 'client'],
  G8: ['build', 'install', 'upgrade', 'rollback'],
};

export function binding(context) {
  return digest(JSON.stringify({ context, scenarios, required }));
}

export function evaluate(context, evidence, rows, data, artifacts) {
  const current = evidence?.binding === binding(context);
  const accepted = current ? evidence : {};
  const gates = {};
  for (const [id, checks] of Object.entries(required)) {
    gates[id] = checks.filter(key => {
      const record = accepted[id]?.[key];
      if (record?.passed !== true || !hash(record.report)) return true;
      if (id !== 'G7') return false;
      const { samples, budget } = record;
      return !Number.isFinite(budget) || budget <= 0 ||
        roles.some(role => !Array.isArray(samples?.[role]) || samples[role].length < 3 ||
          samples[role].some(x => !Number.isFinite(x) || x < 0)) ||
        Math.max(...samples.localCandidate) > budget;
    });
  }
  if (!artifacts.every(Boolean) || artifacts.length < 2) gates.G1.push('cliIntegrity');
  const reviews = accepted.reviews ?? {};
  const unreviewed = rows.filter(r => (r.risk === 'Unknown' || ['P0', 'P1'].includes(r.risk))
    && !hash(reviews[r.subject]));
  if (unreviewed.length) gates.G3.push('unreviewed=' + unreviewed.length);
  const diff = {};
  for (const [key, steps] of Object.entries(scenarios)) {
    diff[key] = differential(steps, accepted.traces?.[key]);
    if (diff[key].status !== 'matched') gates.G4.push(key);
  }
  if (!data.results || data.results.length < 2 || !data.results.every(r => r.ok)) gates.G5.push('fixtureRoundtrip');
  return { current, diff, gates, readyForReview: Object.values(gates).every(items => !items.length) };
}
