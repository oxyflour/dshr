import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  analyzeCssInto,
  classifyAtRule,
  classifySelector,
  detectValueDrops,
  parseCss,
  splitTopLevelList,
} from './css-coverage-audit.mjs';

test('parseCss handles comments, quoted strings with braces/semicolons, nested at-rules, and selector commas', () => {
  const css = `
    /* ignore { broken: true; } */
    .card::before { content: "{ a: 1; }"; color: var(--ink); }
    @media (width <= 720px) {
      .item:not(.a, .b), .row[data-state="open"] {
        padding: calc(100% - 24px) clamp(8px, 2vw, 16px) !important;
      }
    }
    @supports (anchor-name: --x) {
      .tip { position-anchor: --x; }
    }
    @keyframes pulse {0%,to{opacity:0.4}50%{opacity:1}}
  `;
  const items = parseCss(css);
  const rules = items.filter(i => i.kind === 'rule');
  assert.equal(rules.length, 3);
  assert.deepEqual(rules[0].selectors, ['.card::before']);
  assert.equal(rules[0].decls[0].value, '"{ a: 1; }"');

  assert.deepEqual(rules[1].selectors, ['.item:not(.a, .b)', '.row[data-state="open"]']);
  assert.equal(rules[1].decls[0].prop, 'padding');
  assert.equal(rules[1].decls[0].value, 'calc(100% - 24px) clamp(8px, 2vw, 16px)');
  assert.equal(rules[1].decls[0].important, true);
  assert.equal(rules[1].atContext.length, 1);
  assert.equal(rules[1].atContext[0].name, 'media');

  assert.deepEqual(rules[2].selectors, ['.tip']);
  assert.equal(rules[2].atContext[0].name, 'supports');

  const atRules = items.filter(i => i.kind === 'at-rule');
  assert.equal(atRules.length, 3);
  assert.equal(classifyAtRule(atRules[0]).status, 'supported');
  assert.equal(classifyAtRule(atRules[1]).status, 'unsupported');
  assert.equal(classifyAtRule(atRules[2]).status, 'supported');
  assert.equal(classifyAtRule({ name: 'keyframes', header: '@keyframes x', body: '0%, to { opacity: 0.4; } 50% { opacity: 1; }' }).status, 'unsupported');

  assert.deepEqual(
    splitTopLevelList('.a:not(.x, .y), .b[data-x="a,b"], .c', ','),
    ['.a:not(.x, .y)', '.b[data-x="a,b"]', '.c'],
  );
});

test('classifySelector distinguishes full, partial, and dropped selectors', () => {
  assert.equal(classifySelector('.card').status, 'full');
  assert.equal(classifySelector('.card.active[data-variant=compact]').status, 'full');
  assert.equal(classifySelector('.list > .row').status, 'full');
  assert.equal(classifySelector('.root:not(.hero) > .dock').status, 'full');
  assert.equal(classifySelector('.option[aria-selected="true"]').status, 'full');
  assert.equal(classifySelector('.a > .b > .c').status, 'full');
  assert.equal(classifySelector('.parent .child').status, 'full');
  assert.equal(classifySelector('.btn:disabled').status, 'full');

  assert.equal(classifySelector('.btn:hover').status, 'partial');
  assert.equal(classifySelector('.card:before').status, 'partial');
  assert.equal(classifySelector('.card::before').status, 'dropped');

  const hasSel = classifySelector('.row:has(.toggle)');
  assert.equal(hasSel.status, 'dropped');
  assert.equal(hasSel.bucket, ':has(...)');

  const nthSel = classifySelector('.row:nth-child(2)');
  assert.equal(nthSel.status, 'dropped');
  assert.equal(nthSel.bucket, ':last-child / :nth-child / :only-child');
});

test('detectValueDrops flags remaining unsupported expressions and units after Batch 1', () => {
  assert.deepEqual(detectValueDrops('padding', '1rem 0.5rem'), []);
  assert.deepEqual(detectValueDrops('margin-left', '8px'), []);
  assert.deepEqual(detectValueDrops('border-radius', '8px 8px 0 0'), []);
  assert.deepEqual(detectValueDrops('border-radius', '50%'), []);
  assert.deepEqual(detectValueDrops('font-weight', '600'), []);
  assert.deepEqual(detectValueDrops('color', 'color-mix(in srgb, #000 50%, transparent)'), []);
  assert.deepEqual(detectValueDrops('box-shadow', 'inset 0 0 0 1px #0003'), []);

  assert.ok(detectValueDrops('width', 'calc(100% - 24px)').includes('expr:calc/min/max/clamp-with-%'));
  assert.ok(detectValueDrops('box-shadow', 'inset 0 1px 2px #0003').includes('box-shadow:inset-blur/offset'));
  assert.ok(detectValueDrops('position', 'sticky').includes('position:sticky'));
  assert.ok(detectValueDrops('max-height', '40vh').includes('unit:vh/dvh'));
});

test('analyzeCssInto aggregates declarations and selectors accurately', () => {
  const stats = {
    packages: 1,
    stylesheets: 0,
    atRules: { total: 0, supported: 0, unsupported: 0, supportedByBucket: new Map(), unsupportedByBucket: new Map() },
    selectors: { total: 0, full: 0, partial: 0, dropped: 0, partialByReason: new Map(), droppedByBucket: new Map() },
    declarations: { total: 0, customVars: 0, supported: 0, unsupported: 0, importantCount: 0, unsupportedProps: new Map(), valueDrops: new Map() },
  };
  analyzeCssInto(stats, 'demo', `
    .box { --pad: 8px; padding: var(--pad); font-weight: 700; outline: 2px solid red; }
    .box:has(.off) { margin-left: 12px !important; }
  `);
  assert.equal(stats.selectors.total, 2);
  assert.equal(stats.selectors.full, 1);
  assert.equal(stats.selectors.dropped, 1);
  assert.equal(stats.declarations.total, 5);
  assert.equal(stats.declarations.customVars, 1);
  assert.equal(stats.declarations.supported, 3);
  assert.equal(stats.declarations.unsupported, 1);
  assert.equal(stats.declarations.importantCount, 1);
  assert.equal(stats.declarations.valueDrops.get('spacing:contains-var()').count, 1);
});
