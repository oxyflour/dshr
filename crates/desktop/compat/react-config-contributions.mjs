import * as React from 'react';
import { createClientGroup } from './react-client-context.mjs';
import { contributors } from './react-registry.mjs';

// Labels are presentation only. Membership, values and constraints come from
// the active form, never from this dictionary.
const labels = {
  'ui-theme.preference': '外观', 'locale.preference': '语言', fontSize: '对话字号', codeFontSize: '代码字号',
  terminalFontSize: '终端字号', transcriptView: '对话显示', performanceUsage: '性能用量显示',
  collapseTiming: '折叠时机', foldedReplies: '折叠后的回复', linkOpening: '链接打开方式',
  busyEnter: '运行时按 Enter', maxConcurrentFileUploads: '同时上传文件数', newFilePreview: '新文件预览',
  'action-cards.enabled': '操作卡片', maxDepth: '最大嵌套深度', maxActiveSubagents: '最大活跃子代理数',
  subagent: '子代理', 'web-search': '网页搜索', count: '搜索结果数', searchRequestsPerSecond: '每秒搜索请求数',
  sendOriginalQuestion: '发送原始问题', maxTokens: '最大令牌数', maxUses: '最大使用次数',
  searchBilling: '搜索计费', fetchBilling: '抓取计费', system: '跟随系统', dark: '深色', light: '浅色',
  compact: '紧凑', standard: '标准', detailed: '详细', verbose: '完整', sidebar: '侧栏',
  'new-tab': '新标签页', completion: '完成时', 'next-input': '下次输入时', all: '全部', final: '最终回复',
  queue: '排队', steer: '引导', zh: '中文', en: 'English', ja: '日本語', es: 'Español',
  fr: 'Français', de: 'Deutsch', ru: 'Русский', pt: 'Português',
};
const label = key => Object.hasOwn(labels, key) ? labels[key] : String(key);
const column = { fullWidth: true, flexDirection: 'column', gap: 8, flexNone: true };
const row = { ...column, flexDirection: 'row', alignItems: 'center', gap: 10, padding: [10, 0], minHeight: 44 };

export function scalarFields({ ns, schema, secrets }) {
  const refs = schema?.refs;
  const fields = [];
  for (const [key, uid] of Object.entries(refs?.[schema.uid]?.dict ?? {})) {
    const node = refs[uid];
    if (!node || node.meta?.role === 'secret' || secrets?.some(item => item.path[0] === key)) continue;
    let options;
    if (node.type === 'union' && node.list?.every(id => refs[id]?.type === 'const' &&
        ['string', 'number'].includes(typeof refs[id].value))) options = node.list.map(id => refs[id].value);
    if (node.type === 'boolean') options = [false, true];
    if (ns === 'locale' && key === 'preference' && node.type === 'string') options = ['system', 'zh', 'en', 'ja', 'es', 'fr', 'de', 'ru', 'pt'];
    if (!options?.length && node.type !== 'number') continue;
    fields.push({ key, title: labels[ns + '.' + key] ?? label(key), options, meta: node.meta ?? {} });
  }
  return fields;
}

// A multi-surface Client may require a browser, a live session or RPC
// endpoints unavailable on this surface. Mount only the granted form in
// that case. Do not create dummy services or start the rest of the Client.
function formContribution(host, client, page) {
  const { jsx } = host;
  const name = page ? 'plugins.item' : client.slots.find(s => s === 'settings.general.item' ||
    /^settings\.general\.group\.[\w-]+\.item$/.test(s));
  if (!name || !client.grants.length) return;
  const id = client.id.replace(/^ui-settings-/, '');
  return { inject: ['slots', 'configForms'], apply(ctx) {
    const mirror = ctx.configForms.describe();
    const scopes = client.grants.map(([ns]) => ns);
    function Field({ field, form, value, writable }) {
      const [pending, busy] = React.useState(false);
      const [failed, fail] = React.useState(false);
      const [expanded, expand] = React.useState(false);
      const { key, title, options, meta } = field;
      async function save(next) {
        if (pending || !writable) return;
        expand(false);
        busy(true);
        try { fail(!await (next === undefined ? form.unset(key) : form.set(key, next))); } catch { fail(true); }
        finally { busy(false); }
      }
      const displayed = typeof value === 'boolean' ? value ? '开启' : '关闭' : label(value ?? '未设置');
      const button = (text, next, disabled = false, click = () => save(next), selected = false) => jsx('button', { 'aria-label': title + ' ' + text,
        disabled: !writable || pending || disabled, onClick: click,
        style: { flexNone: true, noWrap: true, padding: [5, 9], radius: 6, fontSize: 13, lineHeight: 20,
          color: host.token('--dsw-alias-label-primary'),
          backgroundColor: host.token(selected ? '--dsw-alias-bg-skeleton' : '--dsw-alias-bg-layer-1'),
          hoverColor: host.token('--dsw-alias-interactive-bg-hover') },
        children: text }, text);
      const step = meta.step ?? 1;
      const header = jsx('div', { style: row, children: [
        jsx('span', { style: { flexGrow: true, minWidth: 0, fontSize: 14, lineHeight: 22 }, children: failed ? title + '（保存失败）' : title }),
        ...(options ? [typeof value === 'boolean' ? button(displayed, !value)
          : button(displayed + (expanded ? ' ▴' : ' ▾'), null, false, () => expand(!expanded))]
          : [button('−', value - step, !Number.isFinite(value) || value - step < meta.min),
            jsx('span', { style: { flexNone: true, noWrap: true, fontSize: 13, lineHeight: 20 }, children: displayed }),
            button('+', value + step, !Number.isFinite(value) || value + step > meta.max)]),
      ] });
      if (!expanded || !options) return header;
      return jsx('div', { style: column, children: [header,
        jsx('div', { style: { flexDirection: 'row', flexWrap: 'wrap', gap: 6, padding: [0, 0, 6, 0], fullWidth: true },
          children: options.map(option => button(label(option),
            option === 'system' && form.spec?.namespace === 'locale' ? undefined : option,
            option === value, undefined, option === value)) })] });
    }
    function Form({ section }) {
      const form = ctx.configForms.get(section.ns);
      const state = React.useSyncExternalStore(run => form.subscribe(run), () => form.getSnapshot());
      return scalarFields(section).map(field => jsx(Field, { field, form,
        value: state.value?.[field.key] ?? field.meta.default, writable: state.writable }, field.key));
    }
    function Contribution({ view }) {
      const state = React.useSyncExternalStore(run => mirror.subscribe(run), () => mirror.getSnapshot());
      const sections = (state.view?.namespaces ?? []).filter(s => scopes.includes(s.ns));
      if (view === 'summary') return jsx('span', { children: sections.flatMap(s => scalarFields(s).map(f => f.title)).join('、') });
      return jsx('div', { style: column, children: sections.map(section => jsx(Form, { section }, section.ns)) });
    }
    ctx.effect(() => ctx.configForms.whileServed(scopes, () => ctx.slots.inject(name, () =>
      ctx.slots.register({ name, id, order: 20, label: () => label(id) }, Contribution))));
  } };
}

export function surfaceGroup(host, owner, page, legacy, load) {
  if (!globalThis.dshrClients03) return createClientGroup(owner, legacy, load);
  const pins = contributors(slot => page ? slot === 'plugins.item' : slot.startsWith('settings.'));
  return createClientGroup(owner, pins, (packages, ctx) => {
    const [key, client] = Object.entries(packages)[0];
    // A shared Client (e.g. shortcuts) must keep the same store and overlay
    // as the workspace. Only the settings registrations are panel-owned.
    const shared = ctx.sharedSlots?.[key];
    if (shared?.length) return new Map([[key, { apply(scope) {
      for (const { descriptor, component } of shared) scope.slots.register(descriptor, component);
    } }]]);
    // ui-settings-general is mounted directly by SettingsWindow, so skip fallback
    // formContribution projection that would duplicate its raw config row.
    if (!page && client.id === 'ui-settings-general') return new Map([[key, { apply() {} }]]);
    const missing = client.services.some(service => ctx.get(service) === undefined);
    const mixed = client.slots.some(s => s.startsWith('settings.general.')) && !client.id.startsWith('ui-settings-');
    if (missing || mixed) {
      const projection = formContribution(host, client, page);
      if (projection) return new Map([[key, projection]]);
      if (missing) return new Map([[key, { inject: client.services }]]);
    }
    return load(packages);
  });
}
