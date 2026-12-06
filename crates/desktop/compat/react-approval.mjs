import { createHash } from 'node:crypto';
import { deepStrictEqual } from 'node:assert';
import { createInterface } from 'node:readline';
import { runInNewContext } from 'node:vm';
import * as React from 'react';
import * as runtime from 'react/jsx-runtime';
import { createRoot, flushSync, handleGpuixEvent } from '@gpuix/react';
import { inspectDesktopArchive, readDesktopRelease } from '../../../tools/dsh/desktop-asar.mjs';
import baseline from '../../../docs/progress/evidence/m0.1/baseline.json' with { type: 'json' };

const name = '@deepseek-ai/dsh-client-ui-approval';
const packageDirectory = 'dsh/node_modules/' + name;
const themeDirectory = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-theme/src/styles/';
// Read the archive bytes directly even when Node is launched by Electron.
process.noAsar = true;
const { source, design, base } = inspectDesktopArchive(process.argv[2], archive => {
  deepStrictEqual(readDesktopRelease(archive), baseline.appAsar);
  return {
    source: archive.readText(packageDirectory + '/lib/client.js'),
    design: archive.readText(themeDirectory + 'design-platform.css'),
    base: archive.readText(themeDirectory + 'base.css'),
  };
});
const digest = createHash('sha256').update(source).digest('hex');
if (digest !== '8d6621cf7cf7b9d5ffbb1396e123bbe891026cf31509cd741d0e32a76233a99b') {
  throw new Error('Unexpected approval Client bundle');
}

const output = message => process.stdout.write(JSON.stringify(message) + '\n');
const css = new Map();
let current;
let focusedElement;
const document = {
  querySelector: () => null,
  createElement(tag) {
    if (tag !== 'style') throw new Error('Unsupported DOM element ' + tag);
    return { dataset: {} };
  },
  head: {
    appendChild(tag) {
      for (const match of tag.textContent.matchAll(/(?:^|(?<=\}))\s*\.([\w-]+)\{([^{}]+)\}/g)) {
        css.set(match[1], declarations(match[2]));
      }
    },
  },
  get activeElement() { return focusedElement ?? null; },
};

function declarations(block) {
  return Object.fromEntries(Array.from(block.matchAll(/([\w-]+)\s*:\s*([^;{}]+);?/g),
    ([, key, value]) => [key, value.trim()]));
}

const lightTokens = {};
const darkTokens = {};
for (const sheet of [base, design]) {
  for (const rule of sheet.matchAll(/([^{}]+)\{([^{}]+)\}/g)) {
    if (!/:root|\bbody\b/.test(rule[1]) || /darwin/.test(rule[1])) continue;
    const tokens = Object.fromEntries(Object.entries(declarations(rule[2]))
      .filter(([key]) => key.startsWith('--')));
    Object.assign(/dark/.test(rule[1]) ? darkTokens : lightTokens, tokens);
  }
}

function token(key, limit = 8) {
  const value = (current?.dark && darkTokens[key]) || lightTokens[key];
  if (!value || !limit) return undefined;
  const ref = /^var\((--[\w-]+)\)$/.exec(value);
  return ref ? token(ref[1], limit - 1) : value;
}

function paintValue(value) {
  const ref = /^var\((--[\w-]+)\)$/.exec(value);
  return ref ? token(ref[1]) : value;
}

function styleFor(classes) {
  const style = {};
  for (const name of classes?.split(/\s+/) ?? []) {
    const rules = css.get(name);
    if (!rules) continue;
    for (const [key, raw] of Object.entries(rules)) {
      const value = paintValue(raw);
      switch (key) {
        case 'display': if (value === 'flex') style.flexDirection ??= 'row'; break;
        case 'flex-direction': style.flexDirection = value; break;
        case 'align-items': style.alignItems = value; break;
        case 'justify-content': style.justifyContent = value; break;
        case 'flex-wrap': style.flexWrap = value; break;
        case 'width': if (value === '100%') style.fullWidth = true; break;
        case 'padding':
          style.padding = raw.startsWith('8px calc(') ? [8, 0, 12, 0]
            : (value ?? '').split(/\s+/).map(part => Number.parseFloat(part));
          break;
        case 'border-radius': style.radius = Number.parseFloat(value); break;
        case 'gap': style.gap = Number.parseFloat(value); break;
        case 'font-size': style.fontSize = Number.parseFloat(value); break;
        case 'font-weight': style.fontWeight = Number.parseFloat(value); break;
        case 'line-height': style.lineHeight = Number.parseFloat(value); break;
        case 'border': {
          const color = /var\((--[\w-]+)\)/.exec(raw);
          style.borderColor = color ? token(color[1]) : undefined;
          break;
        }
        case 'background': style.backgroundColor = value; break;
        case 'color': style.color = value; break;
        case 'overflow-y': if (value === 'auto') style.scroll = true; break;
        case 'font-family': if (raw.includes('code')) style.monospace = true; break;
      }
    }
  }
  return style;
}

// Translate the hosted element and key event surface. The Client continues
// to own all of the guards and the allow/reject decisions.
function hosted(create, type, props, key) {
  if (typeof type !== 'string') return create(type, props, key);
  const detail = props['data-approval-scroll'] !== undefined;
  const button = props.role === 'button';
  const style = { ...styleFor(props.className), ...props.style };
  return create('dshr-dom-node', {
    ...props,
    style,
    hostRole: detail ? 'details' : button ? 'button' : undefined,
    hostDisabled: props.disabled === true,
    onKeyDown: props.onKeyDown && (event => {
      const input = current?.input;
      if (!input) return;
      props.onKeyDown({
        key: input.key,
        target: focusedElement,
        currentTarget: { contains: element => element !== null && element === focusedElement },
        ctrlKey: input.control,
        metaKey: input.platform,
        altKey: input.alt,
        shiftKey: input.shift,
        get defaultPrevented() { return event.defaultPrevented; },
        preventDefault: () => event.preventDefault(),
        stopPropagation: () => event.stopPropagation(),
        repeat: input.repeat,
        keyCode: input.composing ? 229 : undefined,
        nativeEvent: { isComposing: input.composing },
      });
    }),
  }, key);
}
const jsx = (type, props, key) => hosted(runtime.jsx, type, props, key);
const jsxs = (type, props, key) => hosted(runtime.jsxs, type, props, key);

const primitives = {
  StateDot({ state }) {
    return jsx('span', { style: {
      color: token(state === 'warning' ? '--dsw-alias-state-warn-primary' : '--dsw-alias-label-tertiary'),
    }, children: '●' });
  },
  Button({ children, onClick, disabled, variant, className }) {
    const primary = variant === 'primary';
    return jsx('button', {
      role: 'button',
      disabled,
      className,
      onClick: disabled ? undefined : onClick,
      style: {
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'center',
        padding: [0, 14],
        height: 36,
        radius: Number.parseFloat(token('--dsw-radius-md')),
        fontSize: 14,
        lineHeight: 22,
        color: token(primary ? '--dsw-alias-label-primary-foreground' : '--dsw-alias-label-primary'),
        backgroundColor: primary ? token('--dsw-alias-button-primary-fill') : undefined,
        borderColor: primary ? undefined : token('--dsw-alias-border-l3'),
        hoverColor: token(primary ? '--dsw-alias-button-primary-hover' : '--dsw-alias-interactive-bg-hover'),
      },
      children,
    });
  },
};

let published;
runInNewContext(source, {
  document,
  window: { __ModuleLoader__: { load: bundle => { published = bundle; } } },
}, { filename: packageDirectory + '/lib/client.js' });
if (published?.id !== name) throw new Error('Missing original approval Client');
const plugin = published.factory(specifier => {
  if (specifier === 'react') return React;
  if (specifier === 'react/jsx-runtime') return { ...runtime, jsx, jsxs };
  if (specifier === '@deepseek-ai/dsh-client-ui-primitives') return primitives;
  if (specifier === 'react-dom') return {
    createPortal() { throw new Error('Unexpected portal in tool approval card'); },
  };
  throw new Error('Unknown approval Client import ' + specifier);
});

const factories = new Map();
const slots = new Map();
const locale = new Map();
const handlers = new Map();
plugin.apply({
  effect: callback => callback(),
  inject: () => {}, // Optional shortcut hints are registered by the native host.
  locale: {
    register: (namespace, dictionary) => locale.set(namespace, dictionary),
    resolveText: value => typeof value === 'string' ? value : value?.zh ?? value?.en,
  },
  sessions: { scopeOf: owner => owner.session },
  uiSession: {
    registerPendingInteraction: () => interaction => {
      const view = current;
      view.pending = interaction;
      return () => {
        if (view.pending === interaction) view.pending = undefined;
      };
    },
  },
  slots: {
    registerFactory: (descriptor, view) => factories.set(descriptor.name, { descriptor, view }),
    inject: (_slot, build) => build(),
    register: (descriptor, view) => slots.set(descriptor.name, { descriptor, view }),
  },
  remote: { $on: (event, handler) => handlers.set(event, handler) },
});

const translate = (namespace, key, substitutions = {}) =>
  (locale.get(namespace)?.zh?.[key] ?? key)
    .replace(/\{(\w+)\}/g, (match, name) => substitutions[name] ?? match);

function color(value) {
  if (!value) return;
  const hex = /^#([0-9a-f]{6})$/i.exec(value);
  if (hex) return Number.parseInt(hex[1], 16) * 256 + 255;
  const rgb = /^rgba?\(([^)]+)\)$/.exec(value);
  if (!rgb) return;
  const [r, g, b, a = 1] = rgb[1].split(',').map(Number);
  return r * 16777216 + g * 65536 + b * 256 + Math.round(a * 255);
}

function applyBatch(view, wire) {
  const removed = [];
  const nodes = view.nodes;
  for (const [op, id, argument, detail] of JSON.parse(wire)) {
    const node = nodes.get(id);
    switch (op) {
      case 'createElement': nodes.set(id, { id, children: [], events: [] }); break;
      case 'destroyElement': nodes.delete(id); removed.push(id); break;
      case 'appendChild':
      case 'insertBefore': {
        node.children = node.children.filter(child => child !== argument);
        const before = op === 'insertBefore' ? node.children.indexOf(detail) : -1;
        node.children.splice(before < 0 ? node.children.length : before, 0, argument);
        break;
      }
      case 'setRoot': view.element = id; break;
      case 'setText': node.text = argument; break;
      case 'setStyle': {
        node.style = { ...argument };
        if (node.style.scroll || node.role) {
          node.style.focusColor = token('--dsw-alias-state-business-primary');
        }
        for (const key of ['color', 'backgroundColor', 'borderColor', 'focusColor', 'hoverColor']) {
          node.style[key] = color(node.style[key]);
        }
        break;
      }
      case 'setEventListener':
        node.events = node.events.filter(event => event !== argument);
        if (detail) node.events.push(argument);
        break;
      case 'setCustomProp':
        if (argument === 'hostRole') {
          node.role = detail;
          if (node.style) node.style.focusColor = color(token('--dsw-alias-state-business-primary'));
        }
        if (argument === 'hostDisabled') node.disabled = detail;
        break;
    }
  }
  const serialize = id => {
    const node = nodes.get(id);
    return node && { ...node, children: node.children.map(serialize).filter(Boolean) };
  };
  if (view === current) output({ kind: 'frame', serial: view.serial, tree: serialize(view.element) ?? null });
  return removed;
}

function hide() {
  const previous = current;
  current = undefined;
  focusedElement = undefined;
  previous?.signal.abort();
  previous?.root?.unmount();
}

function show(message) {
  hide();
  const view = {
    ...message, signal: new AbortController(),
    nodes: new Map(), element: undefined,
  };
  current = view;
  const request = handlers.get('approval/request').call({ session: view.session }, {
    toolName: view.tool,
    callId: view.callId,
    reason: view.reason,
    signal: view.signal.signal,
  }, () => undefined);
  request.then(decision => {
    if (view === current && (decision === 'allowed-once' || decision === 'rejected')) {
      output({ kind: 'decision', serial: view.serial, decision });
    }
  }).catch(error => {
    if (!view.signal.signal.aborted) output({ kind: 'error', serial: view.serial, text: error.message });
  });
  view.host = { applyBatch: wire => applyBatch(view, wire) };
  view.root = createRoot(view.host, {
    keyboardFocusDim: false,
    onUncaughtError: error => output({ kind: 'error', serial: view.serial, text: error.message }),
  });
  const { descriptor, view: Panel } = slots.get('conversation.composer');
  const matched = descriptor.select({ pendingInteraction: view.pending });
  if (!matched) throw new Error('Original approval Slot did not select the request');
  const t = (key, params) => translate(descriptor.locale, key, params);
  flushSync(() => view.root.render(React.createElement(Panel, {
    matched,
    t,
    resolveReason: value => typeof value === 'string' ? value : value?.zh ?? value?.en,
    renderFactorySlot: (key, props) => {
      const { descriptor, view: Card } = factories.get(key);
      return React.createElement(Card, {
        ...props,
        t: (key, params) => translate(descriptor.locale, key, params),
        renderSlot: () => view.detail ? jsx('div', { children: view.detail }) : null,
      });
    },
  })));
}

function dispatch(message) {
  if (!current || message.serial !== current.serial) return;
  const view = current;
  const node = view.nodes.get(message.element);
  if (!node?.events.includes(message.event)) return;
  const focused = view.nodes.get(message.focused);
  focusedElement = focused && {
    closest: selector => focused.role === 'button' && selector.startsWith('button') ? focusedElement : null,
  };
  view.input = message;
  try {
    const handled = handleGpuixEvent({
      elementId: message.element, eventType: message.event, button: 0, clickCount: 1,
    }, view.host);
    if (message.event === 'keyDown' && focused?.role === 'button' && !focused.disabled
      && (message.key === 'Enter' || message.key === ' ')
      && !handled?.defaultPrevented && !message.control && !message.platform && !message.alt
      && !message.shift && !message.composing && !message.repeat) {
      handleGpuixEvent({ elementId: focused.id, eventType: 'click', button: 0, clickCount: 1 }, view.host);
    }
  } finally {
    view.input = undefined;
    focusedElement = undefined;
  }
}

const input = createInterface({ input: process.stdin });
input.on('line', line => {
  try {
    const message = JSON.parse(line);
    if (message.kind === 'show') show(message);
    else if (message.kind === 'hide') hide();
    else if (message.kind === 'event') dispatch(message);
  } catch (error) {
    output({ kind: 'error', serial: current?.serial, text: error.message });
  }
});
input.on('close', hide);
