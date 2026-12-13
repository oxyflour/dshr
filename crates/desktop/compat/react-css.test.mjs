import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createStyleEngine } from './react-css.mjs';

test('CSS resolves specificity, stylesheet order and isolated theme changes', () => {
  const view = { dark: false };
  const engine = createStyleEngine([':root{--ink:#123456}body.dark{--ink:#fedcba}'], () => view);
  engine.addSheet(`
    .one { width: 40px; height: 35px }
    .two { width: 28px; height: 30px }
    .one { height: 32px }
    .one.two.on { color: var(--ink); gap: 3px 7px }
    .on { color: #000000 }
  `);
  for (const names of ['one two on', 'on two one']) {
    const style = engine.styleFor(names);
    assert.deepEqual(style, { width: 28, height: 32, color: '#123456', gap: 3, columnGap: 7 });
  }
  view.dark = true;
  assert.equal(engine.styleFor('on two one').color, '#fedcba');
  assert.deepEqual(createStyleEngine().styleFor('on two one'), {});
});

test('CSS resolves inherited dimensions, local overrides and bounded arithmetic', () => {
  const css = createStyleEngine();
  css.addSheet(`
    .parent { --step: 8px }
    .cell { width: calc(3 * var(--step)); height: clamp(20px, calc(12px + 3px), 40px);
      max-width: min(100%, 360px); max-height:min(480px, 100dvh - 140px) }
    .local { --step: 9px; width: calc(var(--step) * 2) }
    .cycle { --x:var(--y); --y:var(--x); width:var(--x) }
  `);
  const { variables } = css.inherit(['parent'], {});
  const cell = css.styleFor('cell');
  assert.deepEqual(css.inherit(['cell'], cell, variables).style,
    { width: 24, height: 20, maxWidth: 360, maxHeight: 480, viewportInsetY: 140 });
  assert.equal(cell.width, undefined);
  assert.equal(css.inherit(['local'], css.styleFor('local'), variables).style.width, 18);
  assert.equal(css.styleFor('cycle').width, undefined);
});

test('media and container rules track independent width changes without reloading the sheet', () => {
  const view = { viewportWidth: 960, containerWidths: { bar: 599 } };
  const css = createStyleEngine([], () => view);
  css.addSheet(`
    .label { display:flex; padding:6px calc(var(--clearance) + 12px) 4px }
    @media (width<=720px) { .label { padding:4px 8px } }
    @container bar (width<600px) { .label { display:none } }
  `);
  assert.equal(css.styleFor('label').hidden, true);
  assert.deepEqual(css.styleFor('label').padding, [6, 0, 4]);
  view.viewportWidth = 720;
  view.containerWidths.bar = 600;
  assert.equal(css.styleFor('label').hidden, false);
  assert.deepEqual(css.styleFor('label').padding, [4, 8]);
  view.viewportWidth = 721;
  assert.deepEqual(css.styleFor('label').padding, [6, 0, 4]);
});

test('descendant display follows parent hover, compound state and specificity without mutating siblings', () => {
  const css = createStyleEngine();
  css.addSheet(`
    .actions { display:none }
    .row .icon { display:none }
    .row:hover .actions, .row.open .actions { display:inline-flex }
    .row:hover .time, .row.open .time { display:none }
    .row:hover .icon { display:flex }
    .row .actions { display:none }
  `);
  const original = css.styleFor('actions');
  for (const [names, hover, visible] of [[['row'], false, false], [['row'], true, true],
    [['open', 'row'], false, true], [['other'], true, false]]) {
    const rules = css.descendantDisplay(names, hover);
    assert.equal(css.resolveDisplay(['actions'], rules, original).hidden, !visible);
    assert.equal(!!css.resolveDisplay(['time'], rules, {}).hidden, visible);
    if (names[0] === 'row') assert.equal(css.resolveDisplay(['icon'], rules, {}).hidden, !hover);
  }
  assert.equal(original.hidden, true);
});

test('relational hover resolves local variables only with a matching rendered descendant', () => {
  const css = createStyleEngine();
  css.addSheet('.box{--paint:#123456}.box:has(.open):hover{background:var(--paint);color:#ffffff}');
  const { variables } = css.inherit(['box'], {});
  const style = css.resolveHover(['box'], [{ id: 1, children: [{ id: 2 }] }],
    id => id === 2 ? ['open'] : [], variables, {});
  assert.deepEqual(style, { hoverColor: 0x123456ff, hoverTextColor: 0xffffffff });
  assert.deepEqual(css.resolveHover(['box'], [], () => [], variables, {}), {});
});

test('bounded scroll columns give text the remaining row width without stretching icons or explicit widths', () => {
  const engine = createStyleEngine();
  const cell = style => ({ style, children: [] });
  const icon = cell({ flexNone: true, flexDirection: 'row' });
  const text = cell({ minWidth: 0, flexDirection: 'column' });
  const row = { style: { flexDirection: 'row' }, children: [icon, text] };
  const list = { style: { flexDirection: 'column' }, children: [row] };
  const fixed = cell({ width: 24, flexDirection: 'column' });
  engine.applyChildren([], [list, fixed], () => [], [], { positionAnchor: 'trigger', width: 310, scroll: true });
  assert.equal(list.style.fullWidth, true);
  assert.equal(row.style.fullWidth, true);
  assert.equal(text.style.flexGrow, true);
  assert.equal(icon.style.flexGrow, undefined);
  assert.equal(fixed.style.fullWidth, undefined);
});

test('implicit grid rows and percentage flex bases respect the parent axis', () => {
  const css = createStyleEngine();
  css.addSheet(`
    .form { display: grid }
    .week { display: grid; grid-template-columns: repeat(7, 1fr) }
    .detail { flex: 0 0 47% }
  `);
  assert.equal(css.styleFor('form').flexDirection, 'column');
  assert.equal(css.styleFor('week').gridColumns, 7);
  assert.equal(css.styleFor('week').flexDirection, 'row');
  const style = css.styleFor('detail');
  for (const [flexDirection, key] of [['row', 'widthFraction'], ['column', 'heightFraction']]) {
    const item = { style, children: [] };
    css.applyChildren([], [item], () => [], [], { flexDirection });
    assert.equal(item.style[key], 0.47);
    assert.equal(style[key], undefined);
  }
});
