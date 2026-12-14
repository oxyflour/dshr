function declarations(block) {
  const css = block.replace(/\/\*[\s\S]*?\*\//g, '');
  return Object.fromEntries(Array.from(css.matchAll(/([\w-]+)\s*:\s*([^;{}]+);?/g),
    ([, key, value]) => [key, value.trim()]));
}

export function color(value) {
  if (!value) return;
  if (value === 'transparent' || value === '#0000') return 0;
  const hex = /^#([0-9a-f]{6})$/i.exec(value);
  if (hex) return Number.parseInt(hex[1], 16) * 256 + 255;
  const rgb = /^rgba?\(([^)]+)\)$/.exec(value);
  if (!rgb) return;
  const [r, g, b, a = 1] = rgb[1].split(',').map(Number);
  return r * 16777216 + g * 65536 + b * 256 + Math.round(a * 255);
}

// Evaluate only CSS lengths that can be reduced without a containing block.
// Leave percentages and viewport constraints to the layout adapter.
function reduceLengths(value) {
  if (!value.includes('(')) return value;
  for (let depth = 0; depth < 8; depth++) {
    const next = value.replace(/calc\(\s*(-?[\d.]+)(px)?\s*([-+*/])\s*(-?[\d.]+)(px)?\s*\)/g,
      (expr, a, left, op, b, right) => {
        if (op === '*' ? Boolean(left) === Boolean(right) : op === '/' ? right || !left : !left || !right) return expr;
        const n = op === '*' ? a * b : op === '/' ? a / b : op === '+' ? Number(a) + Number(b) : a - b;
        return Number.isFinite(n) ? n + 'px' : expr;
      }).replace(/\b(min|max|clamp)\(([^()]+)\)/g, (expr, fn, args) => {
        const parts = args.split(',').map(v => v.trim());
        if (parts.some(v => !/^-?[\d.]+px$/.test(v)) || fn === 'clamp' && parts.length !== 3) return expr;
        const ns = parts.map(Number.parseFloat);
        return (fn === 'clamp' ? Math.max(ns[0], Math.min(ns[1], ns[2])) : Math[fn](...ns)) + 'px';
      });
    if (next === value) break;
    value = next;
  }
  return value;
}

// No React, DOM or Client dependencies. One engine per host, with the
// current theme and typography resolved when a style is requested.
export function createStyleEngine(themeSheets = [], context = () => ({})) {
  const css = new Map();
  const cascade = new Map();
  let order = 0;
  const childRules = new Map();
  const compoundRules = new Map();
  const hoverAnimations = new Map();
  const hoverGroups = new Set();
  const hoverSources = new Set();
  const hoverDescendants = new Map();
  function resolveHover(classes, children, classesFor, variables, style) {
    if (!classes) return style;
    for (const name of classes) {
      const rules = hoverDescendants.get(name);
      if (!rules) continue;
      for (const { target, layer, enabled } of rules) {
        if (enabled && !enabled()) continue;
        const matches = node => classesFor(node.id)?.includes(target) || node.children?.some(matches);
        if (!children.some(matches)) continue;
        const background = layer['background-color'] ?? layer.background;
        const custom = { ...variables, ...layer };
        style = { ...style };
        if (background) style.hoverColor = color(paintValue(background, custom));
        if (layer.color) style.hoverTextColor = color(paintValue(layer.color, custom));
      }
    }
    return style;
  }

  const displaySources = new Set();
  const displayTargets = new Set();
  const displayRules = [];

  function descendantDisplay(classes, hovered, inherited) {
    if (!classes?.some(name => displaySources.has(name))) return inherited;
    let result;
    for (const rule of displayRules) {
      if (rule.hover && !hovered || !rule.parents.every(name => classes.includes(name)) ||
          rule.enabled && !rule.enabled()) continue;
      result ??= new Map(inherited);
      const previous = result.get(rule.target);
      if (!previous || previous.rank < rule.rank || previous.rank === rule.rank && previous.order < rule.order)
        result.set(rule.target, rule);
    }
    return result ?? inherited;
  }

  function resolveDisplay(classes, inherited, style) {
    if (!inherited || !classes) return style;
    let best;
    for (const name of classes) {
      const rule = inherited.get(name);
      if (rule && (!best || rule.rank > best.rank || rule.rank === best.rank && rule.order > best.order)) best = rule;
    }
    if (!best) return style;
    const display = best.display;
    return { ...style, hidden: display === 'none', contents: display === 'contents',
      ...(/flex$/.test(display) && !style.flexDirection ? { flexDirection: 'row' } : {}) };
  }
  const hoverOpacity = new Map();
  const opacityPulses = new Map();
  const transforms = new Map();
  // Only index rules supported by the native style projection. Keep hover paint
  // separate so a state change never moves the hit target.
  // Evaluate width breakpoints at projection time. Registration precedes the
  // first view, and the same sheet is reused after resizes and theme changes.
  function breakpoint(selector) {
    const query = /^@(media|container)(?:\s+([\w-]+))?\s*\(\s*(?:width\s*(<=|>=|<|>)|(min|max)-width\s*:)\s*([\d.]+)px\s*\)$/.exec(selector);
    if (!query) return;
    const [, kind, name, op, bound, px] = query;
    return () => {
      const view = context();
      const actual = kind === 'media' ? view?.viewportWidth
        : view?.containerWidths?.[name] ?? view?.containerWidth;
      if (!Number.isFinite(actual)) return false;
      const limit = Number(px);
      if (op === '<') return actual < limit;
      if (op === '>') return actual > limit;
      return op === '<=' || bound === 'max' ? actual <= limit : actual >= limit;
    };
  }
  function registerRules(sheet, enabled) {
    sheet = sheet.replace(/\/\*[\s\S]*?\*\//g, '');
    let depth = 0, start = 0, open;
    for (const brace of sheet.matchAll(/[{}]/g)) {
      if (brace[0] === '{') {
        if (depth++ === 0) open = brace.index;
        continue;
      }
      if (--depth !== 0) continue;
      const selectors = sheet.slice(start, open).trim();
      const body = sheet.slice(open + 1, brace.index);
      start = brace.index + 1;
      if (/^@media\s*\(hover:\s*hover\)(?: and \(prefers-reduced-motion:no-preference\))?$/.test(selectors)) {
        registerRules(body, enabled);
        continue;
      }
      if (selectors.startsWith('@')) {
        const matches = breakpoint(selectors);
        if (matches) registerRules(body, enabled ? () => enabled() && matches() : matches);
        continue;
      }
      const layer = declarations(body);
      for (const raw of selectors.split(',')) {
        const selector = raw.trim().replace(/:hover:not\(:disabled\)$/, ':hover');
        // DSH-CSS[disabled] 仅提取禁用透明度，额外识别提交按钮的 [data-sending]:disabled。
        const disabled = /^\.([\w-]+(?:\[data-sending\])?):disabled$/.exec(selector);
        if (disabled && !enabled && layer.opacity !== undefined) css.set(disabled[1] + ':disabled', layer);
        const display = /^\.([\w-]+(?:\.[\w-]+)*)(:hover)?\s+\.([\w-]+)$/.exec(selector);
        const has = /^\.([\w-]+):has\(\.([\w-]+)\):hover$/.exec(selector);
        if (has) {
          if (!hoverDescendants.has(has[1])) hoverDescendants.set(has[1], []);
          hoverDescendants.get(has[1]).push({ target: has[2], layer, enabled });
        }
        if (display && layer.display) {
          const parents = display[1].split('.');
          displaySources.add(parents[0]);
          if (display[2]) hoverSources.add(parents[0]);
          displayTargets.add(display[3]);
          displayRules.push({ parents, hover: !!display[2], target: display[3], display: layer.display,
            enabled, rank: parents.length + Number(!!display[2]), order: displayRules.length });
        }
        const siblings = /^\.([\w-]+)\s*>\s*\*\s*\+\s*\*$/.exec(selector);
        if (siblings && !enabled) css.set(siblings[1] + '>*+*', layer);
        const child = /^\.([\w-]+) \.([\w-]+)(:hover)?$/.exec(selector);
        if (child) {
          const children = childRules.get(child[1]) ?? new Set();
          children.add(child[2]);
          childRules.set(child[1], children);
        }
        const group = /^\.([\w-]+):hover\s+\.([\w-]+)$/.exec(selector);
        if (group && !enabled && layer.animation) hoverAnimations.set(group[2], layer.animation.split(/\s+/).at(-1));
        if (group && !enabled && layer.opacity !== undefined) {
          hoverGroups.add(group[1]);
          hoverOpacity.set(group[2], { group: group[1], value: Number(layer.opacity) });
        }
        const match = /^\.([\w-]+(?:\.[\w-]+)*(?:\[data-(?:(?:align|variant)=[\w-]+|open|error)\])?(?: svg| img| dt| dd| \.[\w-]+|:before|:after|:focus-visible|:first-child|:hover)?)$/.exec(selector);
        if (!match) continue;
        if (!cascade.has(match[1])) cascade.set(match[1], []);
        cascade.get(match[1]).push({ order: order++, layer, enabled, specificity: match[1].split('.').length });
        if (!enabled) css.set(match[1], { ...css.get(match[1]), ...layer });
        const compound = /^([\w-]+(?:\.[\w-]+)+)(?::hover|:focus-visible)?$/.exec(match[1])?.[1];
        if (compound) {
          const parts = compound.split('.');
          if (!compoundRules.has(parts[0])) compoundRules.set(parts[0], new Map());
          compoundRules.get(parts[0]).set(compound, parts);
        }
      }
    }
  }

  function addSheet(sheet) {
    for (const [, name, start, middle] of sheet.matchAll(
      /@keyframes\s+([\w-]+)\s*\{0%,to\{opacity:([\d.]+)\}50%\{opacity:([\d.]+)\}\}/g,
    )) {
      opacityPulses.set(name, { start: Number(start), middle: Number(middle) });
    }
    for (const [, name, rules] of sheet.matchAll(/@keyframes\s+([\w-]+)\s*\{((?:[^{}]*\{[^{}]*\})+)\}/g)) {
      const frames = [];
      for (const [, offsets, body] of rules.matchAll(/([^{}]+)\{([^{}]+)\}/g)) {
        const transform = declarations(body).transform;
        const values = transform === 'none' ? [0, 0, 0] : /^rotate\(([-\d.]+)deg\)\s*translate\(([-\d.]+)px,\s*([-\d.]+)px\)$/.exec(transform)?.slice(1).map(Number);
        if (!values?.every(Number.isFinite)) continue;
        for (const part of offsets.split(',').map(value => value.trim())) {
          const at = part === 'from' ? 0 : part === 'to' ? 1 : /^\d+(?:\.\d+)?%$/.test(part) ? Number.parseFloat(part) / 100 : NaN;
          if (Number.isFinite(at)) frames.push({ at, angle: values[0], x: values[1], y: values[2] });
        }
      }
      if (frames.length >= 2) transforms.set(name, frames.sort((a, b) => a.at - b.at));
    }
    // Project top-level rules and supported pointer styles. GPUI owns the
    // responsive layout and system preferences.
    registerRules(sheet);
  }

  const lightTokens = {};
  const darkTokens = {};
  for (const sheet of themeSheets) {
    for (const rule of sheet.matchAll(/([^{}]+)\{([^{}]+)\}/g)) {
      if (!/:root|\bbody\b/.test(rule[1]) || /darwin/.test(rule[1])) continue;
      const tokens = Object.fromEntries(Object.entries(declarations(rule[2]))
        .filter(([key]) => key.startsWith('--')));
      Object.assign(/dark/.test(rule[1]) ? darkTokens : lightTokens, tokens);
    }
  }

  function token(key, limit = 8, overrides) {
    const value = overrides?.[key] ?? ((context()?.dark && darkTokens[key]) || lightTokens[key]);
    if (!value || !limit) return undefined;
    // DSH-ADAPT[menu-fill] 当前宿主未绘制背景模糊。使用这两个变量的所有菜单均去掉透明度，防止正文透出。
    if (key === '--dsw-menu-surface-fill' || key === '--dsw-specific-menu') {
      const tint = color(value);
      if (tint !== undefined) return '#' + (tint >>> 8).toString(16).padStart(6, '0');
    }
    const ref = /^var\((--[\w-]+)\)$/.exec(value);
    return ref ? token(ref[1], limit - 1, overrides) : value;
  }

  function mixedToken(key) {
    const value = token(key);
    if (!value) return value;
    const mix = /^color-mix\(in srgb,\s*var\((--[\w-]+)\)\s+([\d.]+)%,\s*var\((--[\w-]+)\)\)$/.exec(value);
    if (!mix) return value;
    const first = color(token(mix[1]));
    const second = color(token(mix[3]));
    if (first === undefined || second === undefined) return value;
    const firstAlpha = (first & 255) * Number(mix[2]) / 100;
    const secondAlpha = (second & 255) * (1 - Number(mix[2]) / 100);
    const alpha = firstAlpha + secondAlpha;
    const channels = [24, 16, 8].map(shift => alpha === 0 ? 0
      : Math.round((((first >>> shift) & 255) * firstAlpha + ((second >>> shift) & 255) * secondAlpha) / alpha));
    return `rgba(${channels.join(',')},${alpha / 255})`;
  }

  function paintValue(value, overrides) {
    const ref = /^var\((--[\w-]+)(?:,\s*([^()]+))?\)$/.exec(value);
    if (!ref) return value;
    // A container variable may be provided by the surrounding GPUI layout.
    // Only use a fallback here for theme tokens or a complete scoped sheet.
    const fallback = overrides || ref[1].startsWith('--dsw-') ? ref[2]?.trim() : undefined;
    return token(ref[1], 8, overrides) ?? fallback;
  }

  function contentMetrics(value) {
    if (!value.includes('--dsh-content-font-')) return value;
    const size = context()?.fontSize ?? 14;
    return value.replace(/var\(--dsh-content-font-(size|delta)(-secondary)?,\s*[^()]+\)/g,
      (_, metric, secondary) => {
        if (metric === 'delta') return (size - 14) + 'px';
        return (secondary ? Math.max(12, size - 1) : size) + 'px';
      }).replace(/calc\(\s*(-?[\d.]+)px\s*([+-])\s*(-?[\d.]+)px\s*\)/g,
      (_, base, op, delta) => (Number(base) + (op === '+' ? 1 : -1) * Number(delta)) + 'px');
  }

  function styleFor(classes, suffix = '', stylesheet = css, overrides) {
    const style = {};
    const names = classes?.split(/\s+/) ?? [];
    const selectors = [...names];
    if (stylesheet === css) {
      // Compound selector order is independent of the order in className.
      const matches = [];
      for (const name of names) {
        for (const [key, parts] of compoundRules.get(name) ?? []) {
          if (parts.every(part => names.includes(part))) matches.push([key, parts.length]);
        }
      }
      selectors.push(...matches.sort((a, b) => a[1] - b[1]).map(([key]) => key));
    } else {
      selectors.push(...names.flatMap((name, index) => names.slice(index + 1).map(next => name + '.' + next)));
    }
    const keys = [...new Set(selectors.map(name => name + suffix))];
    const layers = stylesheet === css && keys.some(key => cascade.has(key))
      ? keys.flatMap(key => cascade.get(key) ?? []).filter(entry => !entry.enabled || entry.enabled()).sort((a, b) => a.specificity - b.specificity || a.order - b.order)
        .map(entry => entry.layer)
      : keys.map(key => stylesheet.get(key)).filter(Boolean);
    const custom = Object.assign({}, ...layers);
    for (const rules of layers) {
      for (const [key, raw] of Object.entries(rules)) {
        if (key.startsWith('--')) continue;
        let value = contentMetrics(raw);
        for (let pass = 0; pass < 8 && value.includes('var('); pass++) {
          // DSH-CSS[seat-vars] 跨挂载点补回祖先变量。目前由工作区提供，局部声明优先。
          const next = value.replace(/var\((--[\w-]+)(?:,\s*([^()]*))?\)/g, (expr, name, fallback) =>
            custom[name] ?? overrides?.[name] ?? context()?.cssVariables?.[name] ?? token(name) ?? (name.startsWith('--dsh-') && !overrides ? expr : fallback ?? expr));
          if (next === value || next.length > 8192) break;
          value = next;
        }
        value = reduceLengths(value);
        if (key === 'max-width' || key === 'max-height') {
          const limit = value.match(/100d?v([wh])\s*-\s*([\d.]+)px/);
          if (limit?.[1] === 'w' && key === 'max-width') style.viewportInsetX = Number(limit[2]);
          if (limit?.[1] === 'h' && key === 'max-height') style.viewportInsetY = Number(limit[2]);
        }
        switch (key) {
          case 'display':
            if (value === 'grid' || value === 'inline-grid') {
              // Without tracks, CSS places each item in a new implicit row.
              // Keep intrinsic row heights instead of dividing the space evenly.
              style.flexDirection = custom['grid-template-columns'] || custom['grid-auto-flow'] === 'column'
                ? 'row' : 'column';
            } else if (value === 'flex' || value === 'inline-flex') style.flexDirection ??= 'row';
            style.hidden = value === 'none';
            style.contents = value === 'contents';
            break;
          case 'visibility': style.hidden = value === 'hidden'; break;
          case 'flex-direction': style.flexDirection = value; break;
          case 'align-items': style.alignItems = value; break;
          case 'align-self': style.alignSelf = value; break;
          case 'place-items':
            if (value === 'center') {
              style.alignItems = 'center';
              style.justifyContent = 'center';
            }
            break;
          case 'justify-content': style.justifyContent = value; break;
          case 'flex-wrap': style.flexWrap = value; break;
          case 'grid-template-columns': {
            const columns = /^repeat\((\d+),\s*(?:minmax\(|1fr\))/.exec(value);
            if (columns) style.gridColumns = Number(columns[1]);
            else if (/^minmax\([^()]+\)(?:\s+minmax\([^()]+\))+$/.test(value)) {
              style.gridColumns = value.match(/minmax\(/g).length;
            }
            break;
          }
          case 'width':
            if (value === '100%') style.fullWidth = true;
            else if (value?.endsWith('px')) style.width = Number.parseFloat(value);
            else if (value?.endsWith('em') && !value.endsWith('rem')) style.width = Number.parseFloat(value) * (context()?.fontSize ?? 14);
            else if (value?.endsWith('%')) style.widthFraction = Number.parseFloat(value) / 100;
            else if (/^min\([\d.]+px,\s*(?:calc\()?100vw/.test(value)) style.width = Number.parseFloat(value.slice(4));
            break;
          case 'min-width':
            if (value === '0' || value.endsWith('px')) style.minWidth = Number.parseFloat(value);
            else if (value === '100%') style.fullWidth = true;
            else if (/^min\([\d.]+px,\s*100vw/.test(value)) style.viewportMinWidth = Number.parseFloat(value.slice(4));
            break;
          case 'max-width': {
            const cap = /^min\(100%,\s*([\d.]+)px\)$/.exec(value);
            if (cap || value.endsWith('px') || value === '0') {
              delete style.maxWidthFraction;
              style.maxWidth = Number.parseFloat(cap?.[1] ?? value);
            } else if (value.endsWith('%')) {
              delete style.maxWidth;
              style.maxWidthFraction = Number.parseFloat(value) / 100;
            } else if (value === 'none') {
              delete style.maxWidth;
              delete style.maxWidthFraction;
            }
            const fraction = /^min\(calc\(var\(--dsh-chat-content-width,\s*[\d.]+px\)\s*\*\s*([\d.]+)\),\s*([\d.]+)%\)$/.exec(value);
            if (fraction) style.maxWidthFraction = Math.min(Number(fraction[1]), Number(fraction[2]) / 100);
            break;
          }
          case 'height':
            if (value === '100%') style.heightFraction = 1;
            if (value?.endsWith('px')) style.height = Number.parseFloat(value);
            else if (value?.endsWith('em') && !value.endsWith('rem')) style.height = Number.parseFloat(value) * (context()?.fontSize ?? 14);
            break;
          case 'min-height': if (value === '0' || value?.endsWith('px')) style.minHeight = Number.parseFloat(value); break;
          case 'max-height':
            if (value?.endsWith('px')) style.maxHeight = Number.parseFloat(value);
            else if (/^min\([\d.]+px,\s*100d?vh/.test(value)) style.maxHeight = Number.parseFloat(value.slice(4));
            break;
          case 'flex-basis':
            if (value?.endsWith('%')) style.flexBasisFraction = Number.parseFloat(value) / 100;
            break;
          case 'flex-grow': style.flexGrow = Number(value) > 0; break;
          case 'flex-shrink': if (value === '0') style.flexNone = true; break;
          case 'flex':
            delete style.flexBasisFraction;
            if (/^0 0 [\d.]+%$/.test(value)) {
              style.flexNone = true;
              style.flexBasisFraction = Number.parseFloat(value.slice(4)) / 100;
            }
            if (value === 'auto' || value === '1' || value?.startsWith('1 ')) style.flexGrow = true;
            if (value === 'none' || value === '0 0 auto') style.flexNone = true;
            if (/^0 0 [\d.]+px$/.test(value)) {
              style.flexNone = true;
              style.width = Number.parseFloat(value.slice(4));
            }
            break;
          case 'text-align': if (value === 'right') style.textRight = true; break;
          case 'white-space': if (value === 'nowrap') style.noWrap = true; break;
          case 'object-fit': style.objectFit = value; break;
          case 'overflow-wrap': if (value === 'anywhere' || value === 'break-word') style.flattenText = true; break;
          case 'text-overflow':
            if (value === 'ellipsis') {
              // DSH-CSS[ellipsis] 既有降级。省略号改成单行裁剪，可能丢失末尾提示。
              // Windows GPUI 0.2.2 can split a UTF-8 run when shaping its
              // generated ellipsis during a narrow measurement pass.
              style.noWrap = true;
              style.clip = true;
            }
            break;
          case 'padding':
          case 'margin': {
            // Keep the known sides when a container supplies the remaining
            // clearance. Parentheses can contain spaces and nested variables.
            let depth = 0, part = '';
            const edges = [];
            for (const ch of value + ' ') {
              if (ch === '(') depth++;
              if (ch === ')') depth--;
              if (!depth && /\s/.test(ch)) {
                if (part) edges.push(/^-?[\d.]+(?:px)?$/.test(part) ? Number.parseFloat(part) : null);
                part = '';
              } else part += ch;
            }
            if (edges.length <= 4 && edges.some(edge => edge != null)) style[key] = edges.map(edge => edge ?? 0);
            break;
          }
          case 'padding-inline':
            if (value === '0' || /^\d+px$/.test(value)) style.paddingInline = Number.parseFloat(value);
            break;
          case 'padding-top': if (value?.endsWith('px')) style.paddingTop = Number.parseFloat(value); break;
          case 'padding-bottom': if (value?.endsWith('px')) style.paddingBottom = Number.parseFloat(value); break;
          case 'margin-top': if (value === '0' || value?.endsWith('px')) style.marginTop = Number.parseFloat(value); break;
          case 'margin-right': if (value?.endsWith('px')) style.marginRight = Number.parseFloat(value); break;
          case 'margin-bottom': if (value?.endsWith('px')) style.marginBottom = Number.parseFloat(value); break;
          case 'border-radius':
            style.radius = Number.parseFloat(value);
            delete style.corners;
            break;
          case 'border-top-left-radius': case 'border-top-right-radius':
          case 'border-bottom-right-radius': case 'border-bottom-left-radius': {
            if (!/^(?:0|[\d.]+px)$/.test(value)) break;
            const index = ['top-left', 'top-right', 'bottom-right', 'bottom-left'].indexOf(key.slice(7, -7));
            style.corners ??= [null, null, null, null];
            style.corners[index] = Number.parseFloat(value);
            break;
          }
          case 'gap': {
            const [row, column] = value.split(/\s+/).map(Number.parseFloat);
            if (Number.isFinite(row)) style.gap = row;
            if (Number.isFinite(column)) style.columnGap = column;
            break;
          }
          case 'font-size':
            if (value?.endsWith('em') && !value.endsWith('rem')) style.fontSize = Number.parseFloat(value) * (context()?.fontSize ?? 14);
            else style.fontSize = Number.parseFloat(value);
            break;
          case 'font-weight': style.fontWeight = Number.parseFloat(value); break;
          case 'line-height': {
            const number = Number.parseFloat(value);
            if (value?.endsWith('px')) {
              style.lineHeight = number;
              delete style.lineHeightScale;
            } else if (Number.isFinite(number) && /^(?:\d*\.)?\d+(?:e[+-]?\d+)?(?:em|%)?$/i.test(value)) {
              style.lineHeightScale = value.endsWith('%') ? number / 100 : number;
              delete style.lineHeight;
            }
            break;
          }
          case '-webkit-line-clamp': style.lineClamp = Number.parseInt(value, 10); break;
          case 'border': {
            const width = /^([\d.]+)px\s+/.exec(value);
            if (width) style.borderWidth = Number(width[1]);
            const color = /var\((--[\w-]+)\)/.exec(raw);
            style.borderColor = color ? token(color[1], 8, overrides)
              : /(?:transparent|#0000)$/.test(value) ? 'transparent' : undefined;
            if (width && style.borderColor === 'transparent') style.borderWidth = Math.max(1, style.borderWidth);
            break;
          }
          case 'background': style.backgroundColor = value; break;
          case 'background-color': style.backgroundColor = value; break;
          case 'fill': style.svgFill = value; break;
          case 'stroke': style.svgStroke = value; break;
          case 'stroke-width': style.svgStrokeWidth = value; break;
          case 'stroke-linecap': style.svgStrokeLinecap = value; break;
          case 'border-color': style.borderColor = value; break;
          case 'border-bottom': {
            const border = /^([\d.]+)px\s+solid\s+var\((--[\w-]+)\)$/.exec(raw);
            if (border) {
              style.bottomBorderWidth = Number(border[1]);
              style.bottomBorderColor = token(border[2], 8, overrides);
            }
            break;
          }
          case 'color': style.color = value; break;
          case 'overflow': {
            const [x, y = x] = value.split(/\s+/);
            if (y === 'auto') style.scroll = true;
            if (x === 'auto' && y !== 'auto') style.horizontalScroll = true;
            if (x === 'hidden' || y === 'hidden') style.clip = true;
            break;
          }
          case 'overflow-x': if (value === 'auto') style.horizontalScroll = true; break;
          case 'overflow-y': if (value === 'auto') style.scroll = true; break;
          case 'position': style.position = value; break;
          case 'inset': if (value === '0') style.fill = true; break;
          case 'top':
          case 'right':
          case 'bottom':
          case 'left':
            if (value === '0' || value.endsWith('px')) style[key] = Number.parseFloat(value);
            if (key === 'top' && value === '50%') style.centerY = true;
            break;
          case 'z-index': style.zIndex = Number.parseInt(value, 10); break;
          case 'margin-left': if (value === 'auto') style.marginLeftAuto = true; break;
          case 'transform':
            if (value === 'rotate(180deg)') style.rotateIcon = true;
            if (value === 'translateY(-50%)') style.translateHalfHeight = true;
            {
              const scale = /scaleX\((-?[\d.]+)\)/.exec(value);
              if (scale) style.scaleX = Number(scale[1]);
            }
            break;
          case 'animation': {
            const [duration, , repetition, name] = raw.split(/\s+/);
            const pulse = opacityPulses.get(name);
            if (pulse && repetition === 'infinite' && duration.endsWith('s')) {
              style.opacityPulse = { ...pulse, seconds: Number.parseFloat(duration) };
            }
            break;
          }
          case 'font-family': if (/code|monospace/.test(raw)) style.monospace = true; break;
        }
      }
    }
    if (!suffix) {
      for (const selector of selectors) {
        const hover = stylesheet.get(selector + ':hover');
        if (!hover) continue;
        for (const [key, raw] of Object.entries(hover)) {
          const property = key === 'color' ? 'hoverTextColor'
            : key === 'background' || key === 'background-color' ? 'hoverColor' : undefined;
          if (property) style[property] = paintValue(raw, { ...overrides, ...custom, ...hover });
        }
      }
    }
    // Screen-reader-only labels in the original CSS must not become an
    // extra text run or take up space in GPUI.
    if (custom.position === 'absolute' && /^rect\(0(?:[ ,]+0){3}\)$/.test(custom.clip)) {
      style.screenReaderOnly = true;
    }
    return style;
  }

  function scopedCss(sheets, overrides) {
    const stylesheet = new Map();
    for (const sheet of sheets) {
      for (const [, selectors, body] of sheet.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
        for (const selector of selectors.split(',').map(part => part.trim())) {
          if (/^(?:\.[\w-]+)+(?::hover)?$/.test(selector)) {
            const key = selector.slice(1);
            stylesheet.set(key, { ...stylesheet.get(key), ...declarations(body) });
          }
        }
      }
    }
    return (classes, inline) => {
      const pairs = Object.entries(inline ?? {}).filter(([, value]) => typeof value === 'string' || typeof value === 'number');
      stylesheet.set('$inline', Object.fromEntries(pairs.map(([key, value]) => [
        key.replace(/[A-Z]/g, letter => '-' + letter.toLowerCase()), String(value),
      ])));
      return styleFor(`${classes ?? ''} $inline`, '', stylesheet, overrides);
    };
  }
  function svgSway(animation, className) {
    const frames = transforms.get(animation);
    if (frames?.[0].at !== 0 || frames.at(-1).at !== 1 || frames.some((frame, i) => i > 0 && frame.at <= frames[i - 1].at)) return undefined;
    const origin = css.get(className)?.['transform-origin'];
    const y = /^50%\s+(\d+(?:\.\d+)?)%$/.exec(origin)?.[1];
    return { frames, originY: y === undefined ? 0.5 : Number(y) / 100 };
  }

  function computeStyle(tag, props) {
    const modifierStyles = ['data-align', 'data-variant'].map(name => {
      const value = props[name];
      return typeof value === 'string' && /^[\w-]+$/.test(value)
        ? styleFor(props.className, `[${name}=${value}]`) : {};
    });
    const style = {
      ...(['svg', 'img'].includes(tag) ? { width: props.width, height: props.height, flexNone: true } : {}),
      ...styleFor(props.className), ...Object.assign({}, ...modifierStyles),
      ...(props['data-error'] === true ? styleFor(props.className, '[data-error]') : {}),
      ...props.style,
    };
    if (tag === 'button' && style.hoverTextColor && !style.hoverColor && props['aria-label'] && !props.disabled) {
      style.hoverColor = token('--dsw-alias-interactive-bg-hover');
    }
    const classes = props.className?.split(/\s+/) ?? [];
    // DSH-CSS[disabled] 所有禁用按钮共用。发送中的提交按钮优先采用专用透明度。
    if (tag === 'button' && props.disabled) {
      for (const name of classes) {
        const sending = props['data-sending'] != null ? css.get(name + '[data-sending]:disabled') : undefined;
        const opacity = (sending ?? css.get(name + ':disabled'))?.opacity;
        if (opacity !== undefined) style.opacity = Number(opacity);
      }
    }
    style.hoverGroup ??= classes.find(name => hoverGroups.has(name));
    for (const name of classes) {
      const group = hoverOpacity.get(name);
      if (!group) continue;
      style.groupOpacity = group;
      style.opacity ??= Number(css.get(name)?.opacity ?? 1);
      const focused = css.get(name + ':focus-visible')?.opacity;
      if (focused !== undefined) style.focusOpacity = Number(focused);
    }
    if (tag === 'svg') {
      for (const name of classes) {
        const animation = hoverAnimations.get(name);
        if (animation) style.svgSway = svgSway(animation, name);
      }
    }
    return style;
  }

  function inherit(cssClasses, style, inherited) {
    let variables = inherited;
    if (cssClasses?.length) {
      for (const name of cssClasses) {
        const rule = css.get(name);
        if (!rule) continue;
        if (inherited && Object.values(rule).some(v => /var\(--/.test(v) &&
            [...v.matchAll(/var\((--[\w-]+)/g)].some(([, key]) => Object.hasOwn(inherited, key)))) {
          const resolved = styleFor(name, '', css, inherited);
          const base = styleFor(name);
          for (const [property, value] of Object.entries(resolved)) {
            if (value === base[property] || style[property] != null && style[property] !== base[property]) continue;
            const paint = property === 'color' || property.endsWith('Color');
            style = { ...style, [property]: paint ? color(value) : value };
          }
        }
        for (const key of Object.keys(rule)) {
          if (!key.startsWith('--')) continue;
          if (variables === inherited) variables = { ...inherited };
          variables[key] = rule[key];
        }
      }
    }
    return { style, variables };
  }

  // DSH-CSS[scroll-columns] 既有推断。给有锚点且定宽的滚动容器补列宽和剩余空间。
  // A scroll container can be measured with an indefinite content width.
  // Carry the viewport width through stretched columns, and give the sole
  // shrinkable text column the space left by non-shrinking siblings.
  function constrainColumns(style, children) {
    const row = style.flexDirection === 'row';
    if (!row && style.alignItems && style.alignItems !== 'stretch') return;
    for (const child of children) {
      const box = child.style;
      if (!box?.flexDirection || box.width != null || box.widthFraction != null ||
          box.position === 'absolute' || box.alignSelf && box.alignSelf !== 'stretch') continue;
      if (row) {
        if (box.minWidth !== 0 || box.flexDirection !== 'column' || box.flexNone ||
            !children.every(item => item === child || item.style?.flexNone)) continue;
        child.style = { ...box, flexGrow: true };
      } else child.style = { ...box, fullWidth: true };
      constrainColumns(child.style, child.children);
    }
  }

  function applyChildren(cssClasses, children, classesFor, ancestors = [], parentStyle) {
    if (parentStyle?.scroll && parentStyle.positionAnchor && parentStyle.width != null) {
      constrainColumns(parentStyle, children);
    }
    // Resolve relationships after reconciliation, including children returned
    // by a separate React component. Do not mutate their cached base style.
    for (let index = 0; index < children.length; index++) {
      const child = children[index];
      if (child.style?.flexBasisFraction != null) {
        const axis = parentStyle?.flexDirection === 'column' ? 'heightFraction' : 'widthFraction';
        child.style = { ...child.style, [axis]: child.style.flexBasisFraction };
      }
      // A block of text next to a fixed control has intrinsic width in CSS.
      // GPUI can measure it at min-content width instead. Allocate the free
      // space only to an otherwise unconstrained stack of text blocks.
      if (parentStyle?.flexDirection === 'row' && parentStyle.justifyContent === 'space-between' &&
          children.length === 2 && children[1 - index].style?.flexNone &&
          child.tag === 'div' && !child.style?.flexDirection && !child.style?.flexNone &&
          child.style?.width == null && child.style?.widthFraction == null && !child.style?.position &&
          child.children?.length && child.children.every(block => block.tag === 'div' &&
            block.children?.length && block.children.every(part => part.text != null))) {
        child.style = { flexDirection: 'column', flexGrow: true, minWidth: 0, ...child.style };
      }
      // DSH-CSS[wrap-span] 既有推断。可换行容器下未增长的单文本 span 默认整块换行。
      // 长标签可能超宽。显式样式优先，不适用于 div 或裸文本。
      if (parentStyle?.flexWrap === 'wrap' && child.tag === 'span' &&
          !child.style?.flexGrow && child.children?.length === 1 && child.children[0].text != null) {
        child.style = { noWrap: true, flexNone: true, ...child.style };
      }
      // DSH-CSS[column-span] 既有推断。拉伸列中的简单文本 span 补满宽度并合并文本测量。
      // In a column, inline text participates in the full cross-axis space.
      // Preserve actual flex containers so GPUI can wrap items with CSS gaps.
      if (parentStyle?.flexDirection === 'column' && (!parentStyle.alignItems || parentStyle.alignItems === 'stretch')
          && child.tag === 'span' && !child.style?.flexDirection && child.style?.width == null
          && child.children?.some(part => part.text != null)
          && child.children.every(part => part.text != null || ['span', 'time'].includes(part.tag))) {
        child.style = { fullWidth: true, flattenText: true, ...child.style };
      }
      const names = classesFor(child.id);
      if (index > 0 && cssClasses?.some(name => css.has(name + '>*+*'))) {
        const { marginTop } = styleFor(cssClasses.join(' '), '>*+*');
        if (marginTop !== undefined) child.style = { ...child.style, marginTop };
      }
      if (!names) continue;
      for (const name of names) {
        if (index === 0 && css.has(name + ':first-child')) {
          const first = styleFor(name, ':first-child');
          if (first.marginTop !== undefined) child.style = { ...child.style, marginTop: first.marginTop };
        }
        for (const parent of ancestors) {
          if (!childRules.get(parent)?.has(name)) continue;
          const layer = styleFor(parent, ' .' + name);
          const hover = styleFor(parent, ' .' + name + ':hover');
          const next = { ...child.style };
          for (const key of ['flexGrow', 'flexNone', 'radius', 'gap', 'margin', 'padding', 'width', 'minWidth', 'maxWidth', 'height']) {
            if (layer[key] !== undefined) next[key] = layer[key];
          }
          if (layer.paddingInline !== undefined) {
            const [top = 0, , bottom = top] = next.padding ?? [];
            next.padding = [top, layer.paddingInline, bottom, layer.paddingInline];
          }
          if (hover.backgroundColor !== undefined) next.hoverColor = color(hover.backgroundColor);
          if (hover.color !== undefined) next.hoverTextColor = color(hover.color);
          child.style = next;
        }
      }
    }
  }

  const parentClasses = classes => classes?.filter(name => childRules.has(name)) ?? [];
  return { addSheet, resolveHover, hoverSources, displayTargets, resolveDisplay, descendantDisplay, parentClasses, styleFor, scopedCss, token, mixedToken, paintValue, computeStyle, inherit, applyChildren,
    cssValue: (className, property) => css.get(className)?.[property] };
}
