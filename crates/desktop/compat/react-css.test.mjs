import assert from 'node:assert/strict';
import { test } from 'node:test';
import { color, createStyleEngine } from './react-css.mjs';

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

test('CSS parses short/alpha hex, CSS Color 4 syntax, borders and multi-layer box-shadow', () => {
  assert.equal(color('#fff'), 0xffffffff);
  assert.equal(color('#0003'), 0x00000033);
  assert.equal(color('#0000001f'), 0x0000001f);
  assert.equal(color('rgb(38 49 72 / 0.06)'), (38 << 24 | 49 << 16 | 72 << 8 | 15) >>> 0);
  const css = createStyleEngine([':root{--border:#0000001f;--lv3:0 0 1px 0 #0003, 0 12px 32px 0 rgba(0, 0, 0, 0.08)}'], () => ({}));
  css.addSheet(`
    .card { border: 1px solid var(--border); border-bottom: 2px solid #12345680; box-shadow: var(--lv3) }
  `);
  const style = css.styleFor('card');
  assert.equal(style.borderWidth, 1);
  assert.equal(style.borderColor, '#0000001f');
  assert.equal(style.bottomBorderWidth, 2);
  assert.equal(style.bottomBorderColor, '#12345680');
  assert.deepEqual(style.boxShadow, [
    { x: 0, y: 0, blur: 1, spread: 0, color: 0x00000033 },
    { x: 0, y: 12, blur: 32, spread: 0, color: 20 },
  ]);
});

test('CSS resolves DSH elevation shadows with local stroke-color overrides', () => {
  const css = createStyleEngine([
    ':root{--dsw-alias-border-l2:rgba(0,0,0,0.1);--dsw-alias-border-l4:rgba(0,0,0,0.16)}',
    'body{--dsw-elevation-stroke-color:var(--dsw-alias-border-l4)}',
    'body[data-ds-dark-theme] [data-menu-material]{--dsw-elevation-stroke-color:rgba(255,0,0,0.5)}',
    'body,body *{--dsw-elevation-stroke:0 0 0 0.5px var(--dsw-elevation-stroke-color);--dsw-elevation-soft:var(--dsw-elevation-stroke), 0 4px 16px 0 rgba(0,0,0,0.03), 0 0 24px 0 rgba(0,0,0,0.03)}',
  ], () => ({ dark: true }));
  css.addSheet(`
    .composerCard { border: 0; --dsw-elevation-stroke-color: var(--dsw-alias-border-l2); box-shadow: var(--dsw-elevation-soft); }
  `);
  const style = css.styleFor('composerCard');
  assert.deepEqual(style.boxShadow, [
    { x: 0, y: 0, blur: 0, spread: 0.5, color: 26 },
    { x: 0, y: 4, blur: 16, spread: 0, color: 8 },
    { x: 0, y: 0, blur: 24, spread: 0, color: 8 },
  ]);
});

test('CSS supports side padding, auto margin, text-align center, row-gap, top border, white-space reset, and dynamic grids', () => {
  const view = { viewportWidth: 960 };
  const css = createStyleEngine([':root{--line:#11223344}'], () => view);
  css.addSheet(`
    .box { padding: 8px 16px; padding-right: 4px; padding-left: 12px; margin-right: auto;
      text-align: center; row-gap: 6px; column-gap: 10px; border-top: 1px solid var(--line); white-space: normal }
    .shorthand { padding-right: 4px; padding: 10px }
    .cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(268px, 1fr)) }
    .reasoning { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) auto }
  `);
  const box = css.styleFor('box');
  assert.deepEqual(box.padding, [8, 16]);
  assert.equal(box.paddingRight, 4);
  assert.equal(box.paddingLeft, 12);
  assert.equal(box.marginRightAuto, true);
  assert.equal(box.textCenter, true);
  assert.equal(box.rowGap, 6);
  assert.equal(box.columnGap, 10);
  assert.equal(box.topBorderWidth, 1);
  assert.equal(box.topBorderColor, '#11223344');
  assert.equal(box.noWrap, false);

  const shorthand = css.styleFor('shorthand');
  assert.deepEqual(shorthand.padding, [10]);
  assert.equal(shorthand.paddingRight, undefined);

  const cards = css.styleFor('cards');
  assert.equal(cards.gridColumns, 2);
  assert.equal(cards.fullWidth, true);

  const reasoning = css.styleFor('reasoning');
  assert.equal(reasoning.flexDirection, 'row');
  assert.equal(reasoning.gridColumns, undefined);
  assert.equal(reasoning.fullWidth, true);
  const items = [
    { tag: 'div', style: {}, children: [] },
    { tag: 'div', style: {}, children: [] },
    { tag: 'button', style: {}, children: [] },
  ];
  css.applyChildren(['reasoning'], items, () => [], [], reasoning);
  assert.equal(items[0].style.flexGrow, true);
  assert.equal(items[0].style.minWidth, 0);
  assert.equal(items[1].style.flexGrow, true);
  assert.equal(items[2].style.flexNone, true);

  const section = { tag: 'section', style: { flexDirection: 'column' }, children: [] };
  const btn = { tag: 'button', style: {}, children: [] };
  css.applyChildren([], [section, btn], () => [], [], { scroll: true, fullWidth: true, flexDirection: 'column' });
  assert.equal(section.style.fullWidth, true);
  assert.equal(btn.style.fullWidth, undefined);

  css.addSheet(`
    .scrollArea { display: grid; grid-template-columns: 4px minmax(0, 1fr) 6px; grid-template-rows: 8px max-content; }
    .wideRow { padding: 5px 12px; padding-right: 38px; }
  `);
  const scrollArea = css.styleFor('scrollArea');
  assert.equal(scrollArea.gridColumns, undefined);
  const scrollItems = [{ tag: 'nav', style: {}, children: [] }];
  css.applyChildren(['scrollArea'], scrollItems, () => [], [], scrollArea);
  assert.equal(scrollItems[0].style.width, undefined);
  const overridden = css.computeStyle('button', { className: 'wideRow', style: { padding: [5, 8] } });
  assert.deepEqual(overridden.padding, [5, 8]);
  assert.equal(overridden.paddingRight, undefined);
});

test('CSS supports height auto, vw/clamp length reduction, direct-child combinators, margin auto centering, and grid li stretch', () => {
  const view = { viewportWidth: 1200 };
  const css = createStyleEngine([], () => view);
  css.addSheet(`
    .recommendation { height: auto; padding: 12px; width: 100%; }
    .page { --inset: clamp(24px, 4vw, 48px); display: flex; flex-direction: column; height: 100%; padding: 0 var(--inset); }
    .page > * { flex: none; width: 100%; max-width: 960px; }
    .page > .pageBody { flex: 1; min-height: 0; max-width: none; width: calc(100% + 2 * var(--inset)); margin-inline: calc(-1 * var(--inset)); padding: 0 var(--inset) 48px; overflow: hidden auto; }
    .pageScroll { flex: 1; min-height: 0; overflow: auto; }
    .pageContent { max-width: calc(960px + 2 * clamp(24px, 4vw, 48px)); margin: 0 auto; padding: 0 clamp(24px, 4vw, 48px) 48px; }
    .grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); }
  `);

  const rec = css.styleFor('recommendation');
  const mergedBtn = { height: 36, ...rec };
  assert.equal(mergedBtn.height, undefined);

  const page = css.styleFor('page');
  assert.equal(page.heightFraction, 1);
  assert.equal(page.minHeight, 0);
  const body = { id: 2, tag: 'div', style: {}, children: [] };
  const bodyVars = css.inherit(['page'], page).variables;
  css.applyChildren(['page'], [body], id => id === 2 ? ['pageBody'] : [], ['page'], page, bodyVars);
  assert.equal(body.style.flexGrow, true);
  assert.equal(body.style.flexNone, undefined);
  assert.equal(body.style.maxWidth, undefined);
  assert.equal(body.style.scroll, true);
  assert.deepEqual(body.style.padding, [0, 48, 48]);
  assert.deepEqual(page.padding, [0, 0, 0, 0]);

  const scroll = css.styleFor('pageScroll');
  assert.equal(scroll.flexDirection, 'column');
  assert.equal(scroll.fullWidth, true);

  const content = css.styleFor('pageContent');
  assert.equal(content.maxWidth, 1056);
  assert.equal(content.alignSelf, 'center');
  assert.equal(content.fullWidth, true);
  assert.deepEqual(content.padding, [0, 48, 48]);

  const grid = css.styleFor('grid');
  assert.equal(grid.gridColumns, 2);
  assert.equal(grid.fullWidth, true);
  const li = { id: 3, tag: 'li', style: {}, children: [] };
  css.applyChildren(['grid'], [li], () => [], [], grid);
  assert.equal(li.style.flexDirection, 'column');
  assert.equal(li.style.fullWidth, true);

  css.addSheet(`
    .searchField > :first-child { flex: 1; padding: 0; border: 0; background: 0 0; }
    .heading h1 { color: #123456; margin: 0; }
  `);
  const input = { id: 4, tag: 'div', style: { backgroundColor: 0xffffffff, borderWidth: 1 }, children: [] };
  css.applyChildren(['searchField'], [input], () => [], [], {});
  assert.equal(input.style.backgroundColor, 0);
  assert.equal(input.style.borderWidth, 0);
  const h1 = { id: 5, tag: 'h1', style: {}, children: [] };
  css.applyChildren(['heading'], [h1], () => [], [], {});
  assert.equal(h1.style.color, 0x123456ff);

  css.addSheet(`
    .cappedFull { max-width: 100%; }
    .cappedPartial { max-width: 85%; }
  `);
  assert.equal(css.styleFor('cappedFull').maxWidthFraction, undefined);
  assert.equal(css.styleFor('cappedPartial').maxWidthFraction, 0.85);

  const whenRow = { id: 6, tag: 'span', style: { flexDirection: 'row' }, children: [] };
  css.applyChildren([], [whenRow], () => [], [], { flexDirection: 'column' });
  assert.equal(whenRow.style.fullWidth, true);

  const icon = { id: 7, tag: 'svg', style: { flexNone: true, width: 14 }, children: [] };
  const label = { id: 8, text: '工作日 10:00', style: {}, children: [] };
  css.applyChildren([], [icon, label], () => [], [], { flexDirection: 'row' });
  assert.equal(label.style.flexGrow, true);
  assert.equal(label.style.minWidth, 0);

  const heading = { id: 9, tag: 'h1', style: { minWidth: 0 }, children: [{ id: 10, text: '自动化任务' }] };
  const actions = { id: 11, tag: 'div', style: { flexNone: true }, children: [] };
  css.applyChildren([], [heading, actions], () => [], [], { flexDirection: 'row', flexWrap: 'wrap' });
  assert.equal(heading.style.flexGrow, true);
  assert.equal(heading.style.minWidth, 0);

  const actionButton = { id: 12, tag: 'button', style: {}, children: [{ id: 13, text: '恢复默认' }] };
  const sizedButton = { id: 14, tag: 'button', style: { width: 80 }, children: [{ id: 15, text: '固定宽度' }] };
  const growButton = { id: 16, tag: 'button', style: { flexGrow: true }, children: [{ id: 17, text: '拉伸按钮' }] };
  css.applyChildren([], [actionButton, sizedButton, growButton], () => [], [], { flexDirection: 'row', flexWrap: 'wrap' });
  assert.equal(actionButton.style.noWrap, true);
  assert.equal(actionButton.style.flexNone, true);
  assert.equal(sizedButton.style.noWrap, undefined);
  assert.equal(growButton.style.flexNone, undefined);
});

test('structured matcher handles [attr], :not(), :is(), :where(), combinators, and sibling pseudos', () => {
  const view = { reducedMotion: false };
  const css = createStyleEngine([':root{--accent:#224466}'], () => view);
  css.addSheet(`
    .root:not(.hero) > .dock { min-height: 22px; padding-block: 4px 8px; }
    .seat[aria-expanded="true"] { background-color: #112233; }
    .item[data-state=done] { color: #00aa55; }
    .seat:not(:disabled):hover { background: var(--accent); color: white; }
    :where(.card) .title { color: #999999; font-weight: 700; }
    :is(.card) .title { color: #333333; }
    .card > .inner > .label { font-style: italic; text-decoration: underline; }
    .group + .group { margin-top: 12px; }
    .row:last-child { border-bottom: 1px solid #eeeeee; }
    .only:only-child { opacity: 0.75; }
    .a .b:hover { background-color: #445566; }
    @media (prefers-reduced-motion: reduce) {
      .anim { opacity: 0.5; }
    }
    @media (prefers-reduced-motion: no-preference) {
      .anim { opacity: 1; }
    }
  `);

  const heroRoot = { id: 1, tag: 'div', classes: ['root', 'hero'], attrs: {}, disabled: false, hovered: false };
  const normalRoot = { id: 2, tag: 'div', classes: ['root'], attrs: {}, disabled: false, hovered: false };
  const dockEl = { id: 3, tag: 'div', classes: ['dock'], attrs: {}, disabled: false, hovered: false };

  assert.equal(css.matchRules(dockEl, [heroRoot], [dockEl], 0, 1).minHeight, undefined);
  const dockStyle = css.matchRules(dockEl, [normalRoot], [dockEl], 0, 1);
  assert.equal(dockStyle.minHeight, 22);
  assert.equal(dockStyle.paddingTop, 4);
  assert.equal(dockStyle.paddingBottom, 8);

  const seatEnabled = { id: 4, tag: 'button', classes: ['seat'], attrs: { 'aria-expanded': 'true' }, disabled: false, hovered: false };
  const seatEnabledStyle = css.matchRules(seatEnabled, [], [seatEnabled], 0, 1);
  assert.equal(seatEnabledStyle.backgroundColor, '#112233');
  assert.equal(seatEnabledStyle.hoverColor, '#224466');
  assert.equal(seatEnabledStyle.hoverTextColor, 'white');

  const seatDisabled = { id: 5, tag: 'button', classes: ['seat'], attrs: { disabled: '' }, disabled: true, hovered: false };
  assert.equal(css.matchRules(seatDisabled, [], [seatDisabled], 0, 1).hoverColor, undefined);

  const doneItem = { id: 6, tag: 'div', classes: ['item'], attrs: { 'data-state': 'done' }, disabled: false, hovered: false };
  assert.equal(css.matchRules(doneItem, [], [doneItem], 0, 1).color, '#00aa55');

  const card = { id: 7, tag: 'div', classes: ['card'], attrs: {}, disabled: false, hovered: false };
  const inner = { id: 8, tag: 'div', classes: ['inner'], attrs: {}, disabled: false, hovered: false };
  const title = { id: 9, tag: 'span', classes: ['title'], attrs: {}, disabled: false, hovered: false };
  const titleStyle = css.matchRules(title, [card], [title], 0, 1);
  assert.equal(titleStyle.color, '#333333');
  assert.equal(titleStyle.fontWeight, 700);

  const label = { id: 10, tag: 'span', classes: ['label'], attrs: {}, disabled: false, hovered: false };
  const labelStyle = css.matchRules(label, [card, inner], [label], 0, 1);
  assert.equal(labelStyle.italic, true);
  assert.equal(labelStyle.underline, true);

  const g1 = { id: 11, tag: 'div', classes: ['group'], attrs: {}, disabled: false, hovered: false };
  const g2 = { id: 12, tag: 'div', classes: ['group'], attrs: {}, disabled: false, hovered: false };
  assert.equal(css.matchRules(g1, [], [g1, g2], 0, 2).marginTop, undefined);
  assert.equal(css.matchRules(g2, [], [g1, g2], 1, 2).marginTop, 12);

  const r1 = { id: 13, tag: 'div', classes: ['row'], attrs: {}, disabled: false, hovered: false };
  const r2 = { id: 14, tag: 'div', classes: ['row'], attrs: {}, disabled: false, hovered: false };
  assert.equal(css.matchRules(r1, [], [r1, r2], 0, 2).bottomBorderWidth, undefined);
  assert.equal(css.matchRules(r2, [], [r1, r2], 1, 2).bottomBorderWidth, 1);

  const only = { id: 15, tag: 'div', classes: ['only'], attrs: {}, disabled: false, hovered: false };
  assert.equal(css.matchRules(only, [], [only], 0, 1).opacity, 0.75);
  assert.equal(css.matchRules(only, [], [only, r1], 0, 2).opacity, undefined);

  const a = { id: 16, tag: 'div', classes: ['a'], attrs: {}, disabled: false, hovered: false };
  const b = { id: 17, tag: 'div', classes: ['b'], attrs: {}, disabled: false, hovered: false };
  assert.equal(css.matchRules(b, [a], [b], 0, 1).hoverColor, '#445566');

  const anim = { id: 18, tag: 'div', classes: ['anim'], attrs: {}, disabled: false, hovered: false };
  assert.equal(css.matchRules(anim, [], [anim], 0, 1).opacity, 1);
  view.reducedMotion = true;
  assert.equal(css.matchRules(anim, [], [anim], 0, 1).opacity, 0.5);
});

test('CSS handles inline color-mix, currentColor, margins, side borders, multi-radii, flex, and units', () => {
  const view = { viewportWidth: 1000, viewportHeight: 800 };
  const css = createStyleEngine([':root{--warn:#ff0000}'], () => view);
  css.addSheet(`
    .mix {
      border: 1px solid currentColor;
      color: #123456;
      background: color-mix(in srgb, var(--warn) 20%, transparent);
    }
    .spacing {
      margin-left: -6px;
      margin-block: 4px 10px;
      padding-inline-start: 12px;
      padding-inline-end: 16px;
      border-left: 2px solid #112233;
      border-right: 1px dashed #445566;
      border-inline: 3px solid #778899;
      border-radius: 8px 8px 0 0;
    }
    .pill {
      border-radius: 50%;
      width: min(640px, 100%);
      max-height: 50vh;
      padding: 1rem 0.5rem;
      font-weight: bold;
      text-decoration: line-through;
      flex: 0 1 auto;
      box-shadow: inset 0 0 0 1px #abcdef;
    }
    .inherited { color: inherit; }
  `);

  const mix = css.styleFor('mix');
  assert.equal(mix.color, '#123456');
  assert.equal(mix.borderColor, '#123456');
  assert.equal(color(mix.backgroundColor), 0xff000033);

  const spacing = css.styleFor('spacing');
  assert.equal(spacing.marginLeft, -6);
  assert.equal(spacing.marginTop, 4);
  assert.equal(spacing.marginBottom, 10);
  assert.equal(spacing.paddingLeft, 12);
  assert.equal(spacing.paddingRight, 16);
  assert.equal(spacing.leftBorderWidth, 3);
  assert.equal(spacing.leftBorderColor, '#778899');
  assert.equal(spacing.rightBorderWidth, 3);
  assert.equal(spacing.rightBorderColor, '#778899');
  assert.deepEqual(spacing.corners, [8, 8, 0, 0]);

  const pill = css.styleFor('pill');
  assert.equal(pill.radius, 9999);
  assert.equal(pill.fullWidth, true);
  assert.equal(pill.maxWidth, 640);
  assert.equal(pill.maxHeight, 400);
  assert.deepEqual(pill.padding, [16, 8]);
  assert.equal(pill.fontWeight, 700);
  assert.equal(pill.lineThrough, true);
  assert.equal(pill.flexGrow, undefined);
  assert.equal(pill.flexNone, undefined);
  assert.equal(pill.borderWidth, 1);
  assert.equal(pill.borderColor, 0xabcdefff);

  assert.equal(css.styleFor('inherited').color, undefined);
});

test('explicit cloneElement style overrides beat matched CSS properties including shorthand padding', () => {
  const css = createStyleEngine([], () => ({}));
  css.addSheet(`
    .wtg9ga_logoRow { height: 60px; padding: 8px 0 8px 8px; }
  `);
  const matched = css.matchRules({
    tag: 'div',
    classes: ['wtg9ga_logoRow'],
    attrs: {},
    disabled: false,
    hovered: false,
  });
  assert.equal(matched.height, 60);
  assert.deepEqual(matched.padding, [8, 0, 8, 8]);

  const initialStyle = { ...matched };
  const clonedNodeStyle = { ...initialStyle, height: 28, padding: [0], margin: [0] };
  const cloneOverrides = {};
  for (const [k, v] of Object.entries(clonedNodeStyle)) {
    const eq = Object.is(v, initialStyle[k])
      || (Array.isArray(v) && Array.isArray(initialStyle[k])
        && v.length === initialStyle[k].length && v.every((x, i) => Object.is(x, initialStyle[k][i])));
    if (!eq) cloneOverrides[k] = v;
  }
  const merged = { ...matched, ...cloneOverrides };
  assert.equal(merged.height, 28);
  assert.deepEqual(merged.padding, [0]);
  assert.deepEqual(merged.margin, [0]);
});

test(':empty hides empty containers while preserving non-empty or native-slotted elements', () => {
  const css = createStyleEngine([], () => ({}));
  css.addSheet(`
    .hero .dock:empty { display: none; }
    .hero .header:empty { display: none; }
  `);
  const hero = { id: 1, tag: 'div', classes: ['hero'], attrs: {}, empty: false };
  const emptyDock = { id: 2, tag: 'div', classes: ['dock'], attrs: {}, empty: true };
  const filledDock = { id: 3, tag: 'div', classes: ['dock'], attrs: {}, empty: false };
  assert.equal(css.matchRules(emptyDock, [hero], [emptyDock], 0, 1).hidden, true);
  assert.equal(css.matchRules(filledDock, [hero], [filledDock], 0, 1).hidden, undefined);
});

test('resolveHoverDisplay moves parent hover display rules to GPUI and keeps hoverSources narrow', () => {
  const ctx = { dark: false, viewportWidth: 1200, fontSize: 14, reducedMotion: false };
  const css = createStyleEngine([], () => ctx);
  css.addSheet(`
    .wnFoaW_rowActions { display: none }
    .wnFoaW_rowResting { display: inline-flex }
    .wnFoaW_sessionRow:hover .wnFoaW_rowActions,
    .wnFoaW_sessionRow.wnFoaW_menuOpen .wnFoaW_rowActions { display: inline-flex }
    .wnFoaW_sessionRow:hover .wnFoaW_rowResting,
    .wnFoaW_sessionRow.wnFoaW_menuOpen .wnFoaW_rowResting { display: none }
    .wnFoaW_sessionRow:hover .wnFoaW_title { text-overflow: clip }
    .wnFoaW_projectRow .wnFoaW_chevron { display: none }
    .wnFoaW_projectRow:hover .wnFoaW_chevron { display: inline-flex }
    .wnFoaW_projectRow:hover .wnFoaW_folder { display: none }
    .V7pFBG_rowOpen:hover .V7pFBG_rowOpenIcon { color: #112233 }
  `);
  assert.equal(css.hoverSources.has('wnFoaW_sessionRow'), false);
  assert.equal(css.hoverSources.has('wnFoaW_projectRow'), false);
  assert.equal(css.hoverSources.has('V7pFBG_rowOpen'), true);

  const restDisplays = css.descendantDisplay(['wnFoaW_sessionRow'], false, undefined);
  const hoverDisplays = css.descendantDisplay(['wnFoaW_sessionRow'], true, undefined, 42);
  const actionsShow = css.resolveHoverDisplay(['wnFoaW_rowActions'], restDisplays, hoverDisplays, { hidden: true });
  assert.equal(actionsShow.hidden, false);
  assert.equal(actionsShow.flexDirection, 'row');
  assert.deepEqual(actionsShow.hoverDisplay, { source: 42, showWhenHovered: true });

  const restingHide = css.resolveHoverDisplay(['wnFoaW_rowResting'], restDisplays, hoverDisplays, { flexDirection: 'row' });
  assert.equal(restingHide.hidden, false);
  assert.deepEqual(restingHide.hoverDisplay, { source: 42, showWhenHovered: false });

  // Static menuOpen override keeps actions visible even when not hovered.
  const openRest = css.descendantDisplay(['wnFoaW_sessionRow', 'wnFoaW_menuOpen'], false, undefined);
  const openHover = css.descendantDisplay(['wnFoaW_sessionRow', 'wnFoaW_menuOpen'], true, undefined, 42);
  const openActions = css.resolveHoverDisplay(['wnFoaW_rowActions'], openRest, openHover, { hidden: true });
  assert.equal(openActions.hidden, false);
  assert.equal(openActions.hoverDisplay, undefined);
});

test('matchRulesWithVars cache invalidates on theme and viewport changes without leaking mutations', () => {
  const ctx = { dark: false, viewportWidth: 1200, fontSize: 14, reducedMotion: false };
  const css = createStyleEngine([':root{--fg:#111111}:root.dark{--fg:#eeeeee}'], () => ctx);
  css.addSheet(`
    .card { color: var(--fg); padding: 4px 8px }
    @media (max-width: 720px) { .card { padding: 2px 4px } }
  `);
  const node = { id: 1, tag: 'div', classes: ['card'], attrs: {} };
  const first = css.matchRulesWithVars(node, [], [node], 0, 1);
  assert.equal(first.style.color, '#111111');
  assert.deepEqual(first.style.padding, [4, 8]);
  first.style.color = '#999999';

  const second = css.matchRulesWithVars(node, [], [node], 0, 1);
  assert.equal(second.style.color, '#111111');

  ctx.dark = true;
  ctx.viewportWidth = 640;
  const updated = css.matchRulesWithVars(node, [], [node], 0, 1);
  assert.equal(updated.style.color, '#eeeeee');
  assert.deepEqual(updated.style.padding, [2, 4]);
});

test('border-inline resolves color from color token only and matches :global([data-windows-titlebar]) root', () => {
  const css = createStyleEngine([':root{--inset:3px;--tint:#123456}'], () => ({}));
  css.addSheet(`
    .row { border-inline: var(--inset) solid transparent; }
    .tinted { border-inline: var(--inset) solid var(--tint); }
    :global([data-windows-titlebar]) .root .logoRow { height: 40px; }
  `);

  const row = css.styleFor('row');
  assert.equal(row.leftBorderWidth, 3);
  assert.equal(row.rightBorderWidth, 3);
  assert.equal(row.leftBorderColor, 'transparent');
  assert.equal(row.rightBorderColor, 'transparent');

  const tinted = css.styleFor('tinted');
  assert.equal(tinted.leftBorderColor, '#123456');
  assert.equal(tinted.rightBorderColor, '#123456');

  const html = { id: 0, tag: 'html', classes: [], attrs: { 'data-windows-titlebar': '' } };
  const root = { id: 1, tag: 'div', classes: ['root'], attrs: {} };
  const logoRow = { id: 2, tag: 'div', classes: ['logoRow'], attrs: {} };
  assert.equal(css.matchRules(logoRow, [root], [logoRow], 0, 1).height, undefined);
  assert.equal(css.matchRules(logoRow, [html, root], [logoRow], 0, 1).height, 40);
});

test('matchRulesWithVars reuses cache across fresh override objects with identical values and invalidates on env/value changes', () => {
  const ctx = { dark: false, viewportWidth: 1200, fontSize: 14, reducedMotion: false, cssVariables: { '--bg': '#ffffff' } };
  const css = createStyleEngine([], () => ctx);
  css.addSheet(`
    .item { color: var(--tint); background: var(--bg); }
  `);
  const node = { id: 1, tag: 'div', classes: ['item'], attrs: {} };
  css.beginFrame();
  try {
    const first = css.matchRulesWithVars(node, [], [node], 0, 1, { '--tint': '#112233' });
    assert.equal(first.style.color, '#112233');
    assert.equal(first.style.backgroundColor, '#ffffff');
    // Fresh object reference with identical entries simulates next publish() frame.
    const second = css.matchRulesWithVars(node, [], [node], 0, 1, { '--tint': '#112233' });
    assert.equal(second.style.color, '#112233');
    assert.equal(second.style.backgroundColor, '#ffffff');
    // Different override value must not hit stale cache.
    const third = css.matchRulesWithVars(node, [], [node], 0, 1, { '--tint': '#445566' });
    assert.equal(third.style.color, '#445566');
  } finally {
    css.endFrame();
  }
  ctx.cssVariables = { '--bg': '#000000' };
  const fourth = css.matchRulesWithVars(node, [], [node], 0, 1, { '--tint': '#112233' });
  assert.equal(fourth.style.color, '#112233');
  assert.equal(fourth.style.backgroundColor, '#000000');
});

test('AnXs9G_panel height tracks viewportHeight and invalidates cache on viewportHeight change', () => {
  const ctx = {
    dark: false,
    viewportWidth: 1289,
    viewportHeight: 741,
    fontSize: 14,
    reducedMotion: false,
    cssVariables: { '--dsh-frame-overlay-top': '60px' },
  };
  const css = createStyleEngine([], () => ctx);
  css.addSheet('.AnXs9G_panel{width:824px;height:min(800px, calc(100vh - 2 * max(24px, var(--dsh-frame-overlay-top,24px))));overflow:hidden}');
  const node = { id: 1, tag: 'div', classes: ['AnXs9G_panel'], attrs: {} };
  css.beginFrame();
  try {
    assert.equal(css.matchRulesWithVars(node, [], [node], 0, 1).style.height, 621);
  } finally {
    css.endFrame();
  }
  ctx.viewportHeight = 960;
  css.beginFrame();
  try {
    assert.equal(css.matchRulesWithVars(node, [], [node], 0, 1).style.height, 800);
  } finally {
    css.endFrame();
  }
});

test('CSS decodes hex-escaped class selectors like .-\\34 GESq_entry', () => {
  const ctx = { dark: false, viewportWidth: 1280, viewportHeight: 800, fontSize: 14, reducedMotion: false };
  const css = createStyleEngine([], () => ctx);
  css.addSheet('.-\\34 GESq_entry{display:flex;align-items:center;width:100%;min-height:56px}.-\\34 GESq_entry .-\\34 GESq_trigger{width:20px;height:20px;flex:none}.-\\34 GESq_standalone{border-radius:4px;flex:none;width:20px;height:20px;padding:0}');
  const standalone = css.styleFor('-4GESq_standalone');
  assert.equal(standalone.width, 20);
  assert.equal(standalone.height, 20);
  assert.equal(standalone.radius, 4);
  assert.deepEqual(standalone.padding, [0]);
  const entry = { id: 1, tag: 'div', classes: ['-4GESq_entry'], attrs: {} };
  const trigger = { id: 2, tag: 'button', classes: ['-4GESq_trigger'], attrs: {} };
  css.beginFrame();
  try {
    const entryStyle = css.matchRulesWithVars(entry, [], [entry], 0, 1).style;
    assert.equal(entryStyle.flexDirection, 'row');
    assert.equal(entryStyle.alignItems, 'center');
    assert.equal(entryStyle.fullWidth, true);
    assert.equal(entryStyle.minHeight, 56);
    const triggerStyle = css.matchRulesWithVars(trigger, [entry], [trigger], 0, 1).style;
    assert.equal(triggerStyle.width, 20);
    assert.equal(triggerStyle.height, 20);
    assert.equal(triggerStyle.flexNone, true);
  } finally {
    css.endFrame();
  }
});

test('CSS audit reports skipped selectors, dropped properties, unparsed values, and unresolved vars', () => {
  const ctx = { dark: false, viewportWidth: 1280, viewportHeight: 800, fontSize: 14, reducedMotion: false };
  const normal = createStyleEngine([], () => ctx);
  assert.equal(normal.getAuditReport(), null);

  const audited = createStyleEngine([], () => ctx, { audit: true });
  audited.addSheet([
    '.card::before{content:"";position:absolute}',
    '.card{float:left;aspect-ratio:16/9;cursor:pointer;user-select:none;backdrop-filter:blur(8px);width:calc(100% * 50%);color:var(--missing-token)}',
  ].join(''));
  const node = { id: 1, tag: 'div', classes: ['card'], attrs: {} };
  audited.beginFrame();
  try {
    audited.matchRulesWithVars(node, [], [node], 0, 1);
  } finally {
    audited.endFrame();
  }
  const report = audited.getAuditReport();
  assert.equal(report.sheetsScanned, 1);
  assert.ok(report.skippedSelectors.some(item => item.reason === 'pseudo-element'));
  assert.ok(report.droppedProperties.some(item => item.property === 'float' && item.category === 'layout'));
  assert.ok(!report.droppedProperties.some(item => item.property === 'aspect-ratio'));
  assert.ok(!report.droppedProperties.some(item => item.property === 'cursor'));
  assert.ok(report.droppedProperties.some(item => item.property === 'backdrop-filter' && item.category === 'visual'));
  assert.ok(report.droppedProperties.some(item => item.property === 'user-select' && item.category === 'benign'));
  assert.ok(report.unparsedValues.some(item => item.property === 'width'));
  assert.ok(report.unresolvedVars.some(item => item.name === '--missing-token'));
});

test('CSS handles multi-value inset, logical properties, flex weights, max-width 100%, mask-image padding, and ~ combinator', () => {
  const ctx = { dark: false, viewportWidth: 1280, viewportHeight: 800, containerWidth: 420, fontSize: 14, reducedMotion: false };
  const css = createStyleEngine([], () => ctx);
  css.addSheet([
    '.box{inset:4px 8px auto 14px;margin-inline:6px 12px;inset-inline-end:2px;max-width:100%;max-height:100%;flex-grow:0.5;word-break:break-word;white-space:pre;line-clamp:2;place-self:center;grid-template-columns:minmax(0,1fr)}',
    '.clampedCard{width:380px;max-width:100%}',
    '.srOnly{clip:rect(0 0 0 0)}.srOnlyPath{clip-path:inset(50%)}.cqwWidth{width:100cqw}',
    '.tabTitle{padding:0 10px;mask-image:linear-gradient(90deg,#000 calc(100% - 30px),#0000 calc(100% - 14px))}',
    '.flexPx{flex:0 180px}.flexPct{flex:100%}',
    '@container (width<=460px){.icon~.label{display:none}}',
  ].join(''));
  const box = { id: 1, tag: 'div', classes: ['box'], attrs: {} };
  const clampedCard = { id: 7, tag: 'div', classes: ['clampedCard'], attrs: {} };
  const srOnly = { id: 8, tag: 'span', classes: ['srOnly'], attrs: {} };
  const srOnlyPath = { id: 9, tag: 'span', classes: ['srOnlyPath'], attrs: {} };
  const cqwWidth = { id: 10, tag: 'div', classes: ['cqwWidth'], attrs: {} };
  const title = { id: 2, tag: 'div', classes: ['tabTitle'], attrs: {} };
  const flexPx = { id: 3, tag: 'div', classes: ['flexPx'], attrs: {} };
  const flexPct = { id: 4, tag: 'div', classes: ['flexPct'], attrs: {} };
  const icon = { id: 5, tag: 'span', classes: ['icon'], attrs: {} };
  const label = { id: 6, tag: 'span', classes: ['label'], attrs: {} };
  css.beginFrame();
  try {
    const s = css.matchRulesWithVars(box, [], [box], 0, 1).style;
    assert.equal(s.top, 4);
    assert.equal(s.right, 2); // inset-inline-end overrides inset right
    assert.equal(s.bottom, undefined);
    assert.equal(s.left, 14);
    assert.equal(s.marginLeft, 6);
    assert.equal(s.marginRight, 12);
    assert.equal(s.maxWidthFraction, undefined);
    assert.equal(s.maxHeightFraction, 1);
    assert.equal(s.flexGrow, 0.5);
    assert.equal(s.flattenText, true);
    assert.equal(s.noWrap, true);
    assert.equal(s.lineClamp, 2);
    assert.equal(s.alignSelf, 'center');
    assert.equal(s.fullWidth, true);
    assert.equal(s.gridColumns, undefined);

    const t = css.matchRulesWithVars(title, [], [title], 0, 1).style;
    assert.equal(t.paddingRight, 22);
    assert.equal(t.clip, true);

    const c = css.matchRulesWithVars(clampedCard, [], [clampedCard], 0, 1).style;
    assert.equal(c.fullWidth, true);
    assert.equal(c.maxWidth, 380);
    assert.equal(c.width, undefined);
    assert.equal(c.maxWidthFraction, undefined);

    const flexPxStyle = css.matchRulesWithVars(flexPx, [], [flexPx], 0, 1).style;
    assert.equal(flexPxStyle.flexNone, true);
    assert.equal(flexPxStyle.flexBasisPx, 180);
    const rowChild = { id: 30, tag: 'div', style: { ...flexPxStyle }, children: [] };
    css.applyChildren([], [rowChild], () => [], [], { flexDirection: 'row' });
    assert.equal(rowChild.style.width, 180);
    assert.equal(rowChild.style.flexBasisPx, undefined);
    const colChild = { id: 31, tag: 'div', style: { ...flexPxStyle }, children: [] };
    css.applyChildren([], [colChild], () => [], [], { flexDirection: 'column' });
    assert.equal(colChild.style.height, 180);
    assert.equal(colChild.style.flexBasisPx, undefined);
    assert.equal(css.matchRulesWithVars(flexPct, [], [flexPct], 0, 1).style.flexBasisFraction, 1);
    assert.equal(css.matchRulesWithVars(srOnly, [], [srOnly], 0, 1).style.screenReaderOnly, true);
    assert.equal(css.matchRulesWithVars(srOnlyPath, [], [srOnlyPath], 0, 1).style.screenReaderOnly, true);
    assert.equal(css.matchRulesWithVars(cqwWidth, [], [cqwWidth], 0, 1).style.fullWidth, true);

    assert.equal(css.matchRulesWithVars(label, [], [icon, label], 1, 2).style.hidden, true);
    ctx.containerWidth = 500;
  } finally {
    css.endFrame();
  }
  css.beginFrame();
  try {
    assert.equal(css.matchRulesWithVars(label, [], [icon, label], 1, 2).style.hidden, undefined);
  } finally {
    css.endFrame();
  }
});

test('column children with horizontal margin keep width auto instead of fullWidth', () => {
  const css = createStyleEngine();
  const withMargin = { tag: 'div', style: { flexDirection: 'row', margin: [0, 4, 6] }, children: [] };
  const withMarginLeft = { tag: 'div', style: { flexDirection: 'row', marginLeft: 4 }, children: [] };
  const withoutMargin = { tag: 'div', style: { flexDirection: 'row', margin: [0, 0, 6] }, children: [] };
  css.applyChildren([], [withMargin, withMarginLeft, withoutMargin], () => [], [], { flexDirection: 'column' });
  assert.equal(withMargin.style.fullWidth, undefined);
  assert.equal(withMarginLeft.style.fullWidth, undefined);
  assert.equal(withoutMargin.style.fullWidth, true);
});

test('nested var() fallback with clamp/calc evaluates upstream composer max-width dynamically', () => {
  const view = { viewportWidth: 1266, cssVariables: { '--dsh-conversation-column-width': '986px' } };
  const css = createStyleEngine([], () => view);
  css.addSheet(`
    .body {
      --dsh-chat-content-width-resolved: var(--dsh-chat-user-width, clamp(680px, calc(var(--dsh-conversation-column-width) * .64), 880px));
      --dsh-chat-content-width: var(--dsh-chat-content-width-resolved);
      --dsh-composer-card-max-width: calc(var(--dsh-chat-content-width) + 32px);
    }
    .card { width: 100%; max-width: var(--dsh-composer-card-max-width); }
  `);
  assert.equal(css.findClassDeclaring('--dsh-chat-content-width-resolved'), 'body');
  const { customVars } = css.matchRulesWithVars({ tag: 'div', classes: ['body'], attrs: {} });
  assert.equal(css.matchRulesWithVars({ tag: 'div', classes: ['card'], attrs: {} }).style.maxWidth, undefined);
  assert.equal(css.matchRulesWithVars({ tag: 'div', classes: ['card'], attrs: {} }, [], [], 0, 1, customVars).style.maxWidth, 712);
  view.cssVariables['--dsh-conversation-column-width'] = '1289px';
  assert.equal(css.matchRulesWithVars({ tag: 'div', classes: ['card'], attrs: {} }, [], [], 0, 1, customVars).style.maxWidth, 856.96);
});

test('CSS supports grid-template shorthand, max-height none, overflow visible, and clamp width range', () => {
  const css = createStyleEngine();
  css.addSheet(`
    .panel { display: grid; grid-template: "title header""nav options"minmax(0,1fr)/212px minmax(0,1fr); }
    .body { max-height: 400px; overflow: auto; }
    .expanded { max-height: none; overflow: visible; }
    .details { width: clamp(320px, 38%, 440px); }
  `);
  const panel = css.matchRules({ tag: 'div', classes: ['panel'], attrs: {} });
  assert.equal(panel.gridTemplateAreas, '"title header" "nav options"');
  assert.equal(panel.gridTemplateRows, 'auto minmax(0,1fr)');
  assert.equal(panel.gridTemplateColumnsRaw, '212px minmax(0,1fr)');

  const expanded = css.matchRules({ tag: 'div', classes: ['body', 'expanded'], attrs: {} });
  assert.equal(expanded.maxHeight, undefined);
  assert.equal(expanded.scroll, false);
  assert.equal(expanded.clip, false);

  css.addSheet(`.cappedVh { max-height: min(400px, 50vh); overflow-y: auto; }`);
  const cappedVh = css.matchRules({ tag: 'div', classes: ['cappedVh'], attrs: {} });
  assert.equal(cappedVh.maxHeight, 400);
  assert.equal(cappedVh.scroll, true);

  const details = css.matchRules({ tag: 'div', classes: ['details'], attrs: {} });
  assert.equal(details.minWidth, 320);
  assert.equal(details.widthFraction, 0.38);
  assert.equal(details.maxWidth, 440);
  assert.equal(details.width, undefined);
});

test('CSS Phase 1 & 2 handle FileDiff max-content tracks, font shorthand, em/ch/lh, and P1 layout properties', () => {
  const view = { dark: false, viewportWidth: 1000, viewportHeight: 800, fontSize: 14, reducedMotion: false };
  const css = createStyleEngine([':root{--mono:700 13px/22px ui-monospace, monospace}'], () => view);
  css.addSheet(`
    .diffBody { display: grid; grid-template-columns: minmax(max-content, 100%); font: var(--mono); }
    .diffLine { display: grid; grid-template-columns: 3.5em 3.5em 1.2em minmax(0, 1fr); overflow-x: scroll; }
    .flow { display: flex; flex-flow: column wrap; }
    .autoCols { display: grid; grid-auto-flow: column; grid-auto-columns: 1fr; }
    .clampText { display: -webkit-box; }
    .sizing { width: max-content; min-width: 100%; height: fit-content; }
    .pctPos { position: absolute; left: 50%; }
    .shrinkable { flex-shrink: 2; flex-basis: 10em; }
    .mdH1 { font-size: calc(21px + var(--dsh-content-font-delta)); }
  `);
  const diffBody = css.matchRules({ tag: 'div', classes: ['diffBody'], attrs: {} });
  assert.equal(diffBody.gridTemplateColumnsRaw, 'minmax(max-content, 100%)');
  assert.equal(diffBody.fontWeight, 700);
  assert.equal(diffBody.fontSize, 13);
  assert.equal(diffBody.lineHeight, 22);
  assert.equal(diffBody.monospace, true);

  const diffLine = css.matchRules({ tag: 'div', classes: ['diffLine'], attrs: {} });
  assert.equal(diffLine.gridTemplateColumnsRaw, '49px 49px 16.8px minmax(0, 1fr)');
  assert.equal(diffLine.horizontalScroll, true);

  const flow = css.matchRules({ tag: 'div', classes: ['flow'], attrs: {} });
  assert.equal(flow.flexDirection, 'column');
  assert.equal(flow.flexWrap, 'wrap');

  const autoCols = css.matchRules({ tag: 'div', classes: ['autoCols'], attrs: {} });
  assert.equal(autoCols.gridAutoColumns, '1fr');

  const clampText = css.matchRules({ tag: 'div', classes: ['clampText'], attrs: {} });
  assert.equal(clampText.displayMode, 'flex');
  assert.equal(clampText.flexDirection, 'column');

  const sizing = css.matchRules({ tag: 'div', classes: ['sizing'], attrs: {} });
  assert.equal(sizing.width, undefined);
  assert.equal(sizing.fullWidth, undefined);
  assert.equal(sizing.minWidthFraction, 1);
  assert.equal(sizing.height, undefined);

  const pctPos = css.matchRules({ tag: 'div', classes: ['pctPos'], attrs: {} });
  assert.equal(pctPos.leftFraction, 0.5);

  const shrinkable = css.matchRules({ tag: 'div', classes: ['shrinkable'], attrs: {} });
  assert.equal(shrinkable.flexShrink, 2);
  assert.equal(shrinkable.flexNone, undefined);
  assert.equal(shrinkable.flexBasisPx, 140);

  const mdH1 = css.matchRules({ tag: 'h1', classes: ['mdH1'], attrs: {} });
  assert.equal(mdH1.fontSize, 21);

  // Nested calc with 100vw & pure-percent cancellation
  css.addSheet(`
    .modal { max-width: min(440px, 100vw - 24px); }
    .spacer { width: max(0px, calc((100% - 100%) / 2)); }
    .indent { padding-left: 2.5em; margin-inline-end: 1ch; min-height: 1lh; }
  `);
  assert.equal(css.matchRules({ tag: 'div', classes: ['modal'], attrs: {} }).maxWidth, 440);
  assert.equal(css.matchRules({ tag: 'div', classes: ['spacer'], attrs: {} }).width, 0);
  const indent = css.matchRules({ tag: 'div', classes: ['indent'], attrs: {} });
  assert.equal(indent.paddingLeft, 35);
  assert.ok(Math.abs(indent.marginRight - 8.4) < 0.01);
  assert.ok(Math.abs(indent.minHeight - 19.6) < 0.01);
});

test('1-column grid, :has() selectors, and calc(100cqw + ...) behave per CSS spec', () => {
  const css = createStyleEngine([':root{--plugin-page-inset:24px}']);
  css.addSheet(`
    .columns { grid-template-columns: minmax(0, 1fr) 260px; align-items: start; display: grid; }
    .columns[data-compact="true"] { grid-template-columns: minmax(0, 1fr); }
    .pageBody { padding: 0 var(--plugin-page-inset); width: calc(100cqw + 2 * var(--plugin-page-inset)); }
    .pageBody:has(>.myWorkspace, >.tabPanel) { overflow: hidden; padding-bottom: 0; }
    .card:has(button) { border: 1px solid #334455; }
  `);

  const compactCols = css.matchRules({
    tag: 'div',
    classes: ['columns'],
    attrs: { 'data-compact': 'true' },
  });
  assert.equal(compactCols.flexDirection, 'column', '1-column grid must stay column flex even when grid-template-columns precedes display: grid');
  assert.equal(compactCols.fullWidth, true);
  assert.equal(compactCols.gridTemplateColumnsRaw, 'minmax(0, 1fr)', '1-column grid must keep gridTemplateColumnsRaw for cssLayout');

  const pageBody = css.matchRules({
    tag: 'div',
    classes: ['pageBody'],
    attrs: {},
    getChildren: () => [{ tag: 'div', classes: ['myWorkspace'], attrs: {}, children: [] }],
  });
  assert.equal(pageBody.fullWidth, true, 'width: calc(100cqw + ...) must map to fullWidth');
  assert.equal(pageBody.clip, true, ':has(>.myWorkspace, >.tabPanel) must match direct child');
  assert.equal(pageBody.paddingBottom, 0);

  const plainBody = css.matchRules({
    tag: 'div',
    classes: ['pageBody'],
    attrs: {},
    getChildren: () => [{ tag: 'div', classes: ['other'], attrs: {}, children: [] }],
  });
  assert.equal(plainBody.paddingBottom, undefined, ':has() must not match when child does not match');

  const cardWithBtn = css.matchRules({
    tag: 'div',
    classes: ['card'],
    attrs: {},
    getChildren: () => [{
      tag: 'div', classes: ['inner'], attrs: {},
      children: [{ tag: 'button', classes: [], attrs: {}, children: [] }],
    }],
  });
  assert.equal(cardWithBtn.borderWidth, 1, 'descendant :has(button) must match nested button');

  const cardWithoutBtn = css.matchRules({
    tag: 'div',
    classes: ['card'],
    attrs: {},
    getChildren: () => [{ tag: 'span', classes: [], attrs: {}, children: [] }],
  });
  assert.equal(cardWithoutBtn.borderWidth, undefined);

  css.addSheet(`
    .section:not(:has(>.body>[data-activities])) { display: none; }
    .mask:has(+.shortcut) { opacity: 0.5; }
  `);
  const activeSection = css.matchRules({
    tag: 'section',
    classes: ['section'],
    attrs: {},
    getChildren: () => [{
      tag: 'div', classes: ['body'], attrs: {},
      children: [{ tag: 'div', classes: [], attrs: { 'data-activities': '' }, children: [] }],
    }],
  });
  assert.equal(activeSection.hidden, undefined, 'multi-step :has(>.body>[data-activities]) must keep section visible');
  const emptySection = css.matchRules({
    tag: 'section',
    classes: ['section'],
    attrs: {},
    getChildren: () => [{
      tag: 'div', classes: ['body'], attrs: {},
      children: [{ tag: 'div', classes: [], attrs: {}, children: [] }],
    }],
  });
  assert.equal(emptySection.hidden, true, ':not(:has(>.body>[data-activities])) must hide section when missing');
  const renderTimeSection = css.matchRules({
    tag: 'section',
    classes: ['section'],
    attrs: {},
  });
  assert.equal(renderTimeSection.hidden, undefined, 'render-time match without children must defer :has() rules so elements are not unmounted prematurely');
  const mask = css.matchRules({
    tag: 'span',
    classes: ['mask'],
    attrs: {},
    getChildren: () => [{ tag: 'span', classes: ['shortcut'], attrs: {}, children: [] }],
  });
  assert.equal(mask.opacity, undefined, 'sibling relative :has(+.shortcut) must not match descendants');
});

test('synthetic grid fullWidth clears on 0fr override and flex-row parents while preserving explicit width: 100%', () => {
  const css = createStyleEngine([], () => ({ viewportWidth: 1280 }));
  css.addSheet(`
    .collapse { display: grid; grid-template-columns: 1fr; overflow-x: clip; }
    .collapse[data-collapsed] { grid-template-columns: 0fr; }
    .explicit { display: grid; width: 100%; grid-template-columns: 1fr; }
    .explicit[data-collapsed] { grid-template-columns: 0fr; }
  `);

  const expanded = css.matchRules({ tag: 'span', classes: ['collapse'], attrs: {} });
  assert.equal(expanded.fullWidth, true);
  assert.equal(expanded.gridTemplateColumnsRaw, '1fr');

  const collapsed = css.matchRules({ tag: 'span', classes: ['collapse'], attrs: { 'data-collapsed': '' } });
  assert.equal(collapsed.fullWidth, undefined, '0fr override must clear synthetic grid fullWidth');
  assert.equal(collapsed.gridTemplateColumnsRaw, '0fr');

  const explicitCollapsed = css.matchRules({ tag: 'span', classes: ['explicit'], attrs: { 'data-collapsed': '' } });
  assert.equal(explicitCollapsed.fullWidth, true, 'explicit width: 100% must survive 0fr override');

  const autoGridChild = {
    id: 1,
    tag: 'span',
    style: {
      ...expanded,
      cssLayout: {
        tag: 'span',
        display: 'grid',
        gridTemplateColumns: '1fr',
        width: { kind: 'percent', value: 1 },
      },
    },
    children: [],
  };
  const explicitGridChild = {
    id: 2,
    tag: 'span',
    style: {
      ...css.matchRules({ tag: 'span', classes: ['explicit'], attrs: {} }),
      cssLayout: {
        tag: 'span',
        display: 'grid',
        gridTemplateColumns: '1fr',
        width: { kind: 'percent', value: 1 },
      },
    },
    children: [],
  };
  const mutated = [];
  css.applyChildren([], [autoGridChild, explicitGridChild], () => [], [], { flexDirection: 'row' }, undefined, mutated);
  assert.equal(autoGridChild.style.fullWidth, undefined, 'flex-row parent must strip synthetic fullWidth');
  assert.equal(autoGridChild.style.cssLayout.width, undefined, 'flex-row parent must strip synthetic cssLayout.width');
  assert.equal(explicitGridChild.style.fullWidth, true, 'flex-row parent must preserve explicit width: 100%');
  assert.deepEqual(explicitGridChild.style.cssLayout.width, { kind: 'percent', value: 1 });
  assert.equal(mutated.includes(autoGridChild), true);
  assert.equal(mutated.includes(explicitGridChild), false);

  const innerSpan = { id: 3, tag: 'span', style: { displayMode: 'flex', flexDirection: 'row', minWidth: 0 }, children: [] };
  css.applyChildren([], [innerSpan], () => [], [], expanded);
  assert.equal(innerSpan.style.fullWidth, undefined, 'raw grid parent must not stamp fullWidth onto span children');
});

test('plugin stylesheet :root custom properties resolve clamp width and right offset', () => {
  const css = createStyleEngine([], () => ({ viewportWidth: 1600, dark: false }));
  css.addSheet(`
    :root { --panel-clear: 40px; --panel-edge: 8px; --panel-min-width: 300px; }
    .panel {
      top: 12px;
      right: var(--panel-edge);
      width: clamp(var(--panel-min-width), calc(var(--missing, 0px) - var(--panel-clear) - var(--panel-edge)), 360px);
      position: absolute;
      overflow-y: auto;
    }
  `);
  const style = css.matchRules({ tag: 'aside', classes: ['panel'], attrs: {} });
  assert.equal(style.right, 8, 'right: var(--panel-edge) must resolve to 8');
  assert.equal(style.width, 300, 'width: clamp(...) must resolve to --panel-min-width (300)');
  assert.equal(style.fullWidth, undefined, 'resolved explicit clamp width must not fall back to fullWidth');
});

test('CSS cursor keyword parsing supports var() and auto clearing', () => {
  const css = createStyleEngine([], () => ({ viewportWidth: 1600, dark: false }));
  css.addSheet(`
    :root { --grip-cursor: col-resize; }
    .ptr { cursor: pointer; }
    .def { cursor: default; }
    .txt { cursor: text; }
    .grip { cursor: var(--grip-cursor); }
    .cross { cursor: crosshair !important; }
    .reset { cursor: pointer; }
    .reset.auto { cursor: auto; }
  `);
  assert.equal(css.matchRules({ tag: 'div', classes: ['ptr'], attrs: {} }).cursor, 'pointer');
  assert.equal(css.matchRules({ tag: 'div', classes: ['def'], attrs: {} }).cursor, 'default');
  assert.equal(css.matchRules({ tag: 'div', classes: ['txt'], attrs: {} }).cursor, 'text');
  assert.equal(css.matchRules({ tag: 'div', classes: ['grip'], attrs: {} }).cursor, 'col-resize');
  assert.equal(css.matchRules({ tag: 'div', classes: ['cross'], attrs: {} }).cursor, 'crosshair');
  assert.equal(css.matchRules({ tag: 'div', classes: ['reset', 'auto'], attrs: {} }).cursor, undefined);
});
