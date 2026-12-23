import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createStyleEngine } from './react-css.mjs';
import {
  buildCssLayoutSpec,
  needsCssLayoutSolver,
  normalizeNodeLayout,
  parseGridTemplateShorthand,
  parseLinearLengthSpec,
} from './react-css-layout.mjs';

test('parseLinearLengthSpec handles px, %, rem, auto, and linear calc()', () => {
  assert.deepEqual(parseLinearLengthSpec('auto'), { kind: 'auto' });
  assert.deepEqual(parseLinearLengthSpec('0'), { kind: 'px', value: 0 });
  assert.deepEqual(parseLinearLengthSpec('24px'), { kind: 'px', value: 24 });
  assert.deepEqual(parseLinearLengthSpec('50%'), { kind: 'percent', value: 0.5 });
  assert.deepEqual(parseLinearLengthSpec('1.5rem'), { kind: 'px', value: 24 });
  assert.deepEqual(parseLinearLengthSpec('calc(100% - 24px)'), { kind: 'calc', percent: 1, px: -24 });
  assert.deepEqual(parseLinearLengthSpec('calc((100% - 40px) / 2)'), { kind: 'calc', percent: 0.5, px: -20 });
  assert.deepEqual(parseLinearLengthSpec('calc(12px + 8px)'), { kind: 'px', value: 20 });
  assert.equal(parseLinearLengthSpec('calc(100% * 50%)'), undefined);
  assert.equal(parseLinearLengthSpec('calc(100% / 0)'), undefined);
});

test('normalizeNodeLayout sets UA defaults for lists and tables without mutating explicit styles', () => {
  assert.deepEqual(normalizeNodeLayout('ul', {}), { flexDirection: 'column', fullWidth: true, minWidth: 0 });
  assert.deepEqual(normalizeNodeLayout('colgroup', {}), { hidden: true });
  assert.deepEqual(normalizeNodeLayout('table', {}), { flexDirection: 'column', fullWidth: true, minWidth: 0 });
  assert.deepEqual(normalizeNodeLayout('tr', {}), { flexDirection: 'row', fullWidth: true, flexNone: true });
  assert.deepEqual(normalizeNodeLayout('td', {}), { minWidth: 0 });
  assert.deepEqual(normalizeNodeLayout('tr', { flexDirection: 'column', width: 200 }), {
    flexDirection: 'column',
    width: 200,
    flexNone: true,
  });
});

test('buildCssLayoutSpec produces schema-aligned IR for grid areas, rows, and calc()', () => {
  const css = createStyleEngine();
  css.addSheet(`
    .shell {
      display: grid;
      grid-template-columns: 212px 1fr;
      grid-template-rows: 48px 1fr;
      grid-template-areas: "title header" "nav body";
      gap: 8px 12px;
      width: calc(100% - 24px);
      overflow-y: auto;
      order: 2;
      box-sizing: content-box;
    }
    .body {
      grid-area: body;
      grid-column: 2 / 3;
      grid-row: 2;
      aspect-ratio: 16 / 9;
    }
  `);
  const shellStyle = css.styleFor('shell');
  const bodyStyle = css.styleFor('body');

  assert.equal(needsCssLayoutSolver(shellStyle, [{ style: bodyStyle }]), true);
  assert.equal(needsCssLayoutSolver({ flexDirection: 'row', gap: 8 }, []), false);

  const shellSpec = buildCssLayoutSpec(shellStyle, 'div');
  assert.equal(shellSpec.display, 'grid');
  assert.equal(shellSpec.boxSizing, 'content-box');
  assert.equal(shellSpec.overflowY, 'scroll');
  assert.equal(shellSpec.order, 2);
  assert.deepEqual(shellSpec.width, { kind: 'calc', percent: 1, px: -24 });
  assert.deepEqual(shellSpec.gapRow, { kind: 'px', value: 8 });
  assert.deepEqual(shellSpec.gapColumn, { kind: 'px', value: 12 });
  assert.equal(shellSpec.gridTemplateColumns, '212px 1fr');
  assert.equal(shellSpec.gridTemplateRows, '48px 1fr');
  assert.equal(shellSpec.gridTemplateAreas, '"title header" "nav body"');

  const bodySpec = buildCssLayoutSpec(bodyStyle, 'div', { isLeaf: true });
  assert.equal(bodySpec.isLeaf, true);
  assert.equal(bodySpec.gridArea, 'body');
  assert.equal(bodySpec.gridColumn, '2 / 3');
  assert.equal(bodySpec.gridRow, '2');
  assert.ok(Math.abs(bodySpec.aspectRatio - 16 / 9) < 1e-4);
});

test('applyChildren delegates scroll shrink protection and constrainColumns through react-css-layout', () => {
  const css = createStyleEngine();
  const child = { id: 2, tag: 'div', style: { flexDirection: 'column', minWidth: 0 }, children: [] };
  const fixed = { id: 3, tag: 'div', style: { flexNone: true, width: 24 }, children: [] };
  const row = { id: 1, tag: 'div', style: { flexDirection: 'row' }, children: [fixed, child] };
  css.applyChildren([], [row], () => [], [], { positionAnchor: 'a', width: 320, scroll: true });
  assert.equal(row.style.fullWidth, true);
  assert.equal(child.style.flexGrow, true);

  const listItem = { id: 4, tag: 'div', style: { height: 40 }, children: [] };
  css.applyChildren([], [listItem], () => [], [], { scroll: true, flexDirection: 'column', fullWidth: true });
  assert.equal(listItem.style.flexNone, true);
});

test('parseGridTemplateShorthand parses named areas, tight quotes, and track lists', () => {
  assert.deepEqual(
    parseGridTemplateShorthand('"AnXs9G_title AnXs9G_header""AnXs9G_nav AnXs9G_options"minmax(0,1fr)/212px minmax(0,1fr)'),
    {
      gridTemplateAreas: '"AnXs9G_title AnXs9G_header" "AnXs9G_nav AnXs9G_options"',
      gridTemplateRows: 'auto minmax(0,1fr)',
      gridTemplateColumnsRaw: '212px minmax(0,1fr)',
    },
  );
  assert.deepEqual(
    parseGridTemplateShorthand('36px 1fr / 120px minmax(0, 1fr)'),
    {
      gridTemplateRows: '36px 1fr',
      gridTemplateColumnsRaw: '120px minmax(0, 1fr)',
    },
  );
  assert.equal(parseGridTemplateShorthand('none'), undefined);
});
