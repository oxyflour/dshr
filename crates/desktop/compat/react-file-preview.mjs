import { createWorkbook } from './react-workbook.mjs';
import { createSlotRenderer } from './react-slots.mjs';
import * as React from 'react';
import { bindStore, createLocale, createSlots, createSnapshotStore } from './react-host.mjs';

export const previewSeat = 'floating-file-preview';
const previewId = '@deepseek-ai/dsh-client-ui-sidebar-documentpreview';
const imageId = previewId + '/image';
const tabSlot = 'sidebar.right.pane.tab';
const bodySlot = 'sidebar.right.tab.document';
const noop = () => {};
const unsubscribe = () => noop;
const unavailable = { ok: false, error: { code: 'gateway/internal', message: '文件预览已关闭', details: {} } };
const frameLimit = { ok: false, error: { code: 'gateway/internal', message: '浮窗预览已达到显示上限', details: {} } };

function clonePreviewState(state) {
  return { ...state, byTab: Object.fromEntries(Object.entries(state.byTab).map(([id, { complete, ...tab }]) =>
    [id, { ...structuredClone(tab), ...(complete && { complete: { ...complete } }) }])) };
}

export function createFilePreview(host, fileMenu, fileDrag, docked = false) {
  const { jsx, primitives, token } = host;
  const slots = createSlots([tabSlot, `${tabSlot}.title`, bodySlot]);
  const locale = createLocale();
  const shown = createSnapshotStore(null);
  const definitions = [];
  const Workbook = createWorkbook(host, request);
  const imageData = new WeakMap();
  const imageFiles = new WeakMap();
  const images = new Map();

  class PreviewFile extends File {
    constructor(parts, name, options) {
      super(parts, name, options);
      imageFiles.set(this, imageData.get(parts[0]));
    }
  }

  class PreviewURL extends URL {
    static createObjectURL(file) {
      const image = imageFiles.get(file);
      if (!image) return URL.createObjectURL(file);
      images.set(image.source, image);
      return image.source;
    }
    static revokeObjectURL(url) {
      if (!images.delete(url)) URL.revokeObjectURL(url);
    }
  }

  async function request(owner, fields) {
    const view = host.current;
    if (!view || shown.getSnapshot() !== owner || owner.controller.signal.aborted) return unavailable;
    return await host.invokeRequest(view, 'filePreview', 'request', { preview: owner.id, ...fields },
      { signal: owner.controller.signal }) ?? unavailable;
  }

  const ctx = {
    slots, locale, effect: run => run(), inject: unsubscribe,
    reflect: { provide(name, value) { ctx[name] = value; return noop; } },
    sidebarRightTabs: { register: unsubscribe }, configForms: { get: noop, whileServed: unsubscribe }, fileDrag: { actions: fileDrag },
    resources: { source: () => shown.getSnapshot()?.resource ?? createSnapshotStore({ status: 'none' }) },
    remote: { workspaceFiles: {
      async read(session, location, { offset }, signal) {
        const path = typeof location === 'string' ? location : location?.path;
        const owner = shown.getSnapshot();
        if (!owner || session !== host.current?.session || path !== owner.resourcePath || signal.aborted) {
          return Promise.resolve(unavailable);
        }
        const result = await request(owner, { offset: offset === 1 ? owner.firstLine : offset });
        if (!result.ok || signal.aborted) return result;
        const pages = owner.store.getSnapshot().byTab[owner.id]?.pages ?? {};
        const cost = page => Buffer.byteLength(JSON.stringify(page.text)) + page.lines * 380;
        const displayed = Object.entries(pages).reduce((total, [position, page]) =>
          Number(position) === result.value.offset ? total : total + cost(page), 0);
        return displayed + cost(result.value) <= 800 * 1024 ? result : frameLimit;
      },
      async readBytes(session, location, _options, signal) {
        const path = typeof location === 'string' ? location : location?.path;
        const owner = shown.getSnapshot();
        if (!owner || session !== host.current?.session || path !== owner.resourcePath || signal.aborted) return unavailable;
        const result = await request(owner, { image: true });
        if (!result.ok || signal.aborted) return result;
        const { data: encoded, source, width, height, ...meta } = result.value;
        const data = Buffer.from(encoded, 'base64');
        imageData.set(data, { source, width, height });
        return { ok: true, value: { ...meta, data } };
      },
    } },
  };

  const components = {
    // DSH-ADAPT[file-path] 既有文件预览路径单行裁剪，完整路径保留在 title。
    PathLabel: ({ path, ...props }) => jsx('span', { ...props, title: path, style: { flexGrow: true,
      minWidth: 0, noWrap: true, clip: true, flattenText: true }, children: path }),
    classifyFileType: host.primitives.classifyFileType,
    DraggableImage: ({ src, alt, className, ref, onLoad, onError, onContextMenu, name, fileDrag }) => {
      const image = images.get(src);
      React.useEffect(() => {
        if (image?.width && image.height) onLoad?.({ currentTarget: { naturalWidth: image.width, naturalHeight: image.height } });
        else onError?.();
      }, [image]);
      return jsx(primitives.DraggableImage, { src, alt, className, ref, onContextMenu, name, fileDrag, documentImage: true,
        'data-dshr-image-width': image?.width, 'data-dshr-image-height': image?.height,
        style: { objectFit: 'contain' } });
    },
    CodeBlock: ({ className, code, wrap, copyLabel, copiedLabel }) => {
      const { copied, onCopy } = primitives.useClipboardCopy(code);
      return jsx('div', { className, children: [
        jsx('button', { onClick: onCopy, 'aria-label': copied ? copiedLabel : copyLabel, children:
          jsx(copied ? primitives.IconCheckOutlineRegular : primitives.IconCopyOutlineRegular, {}) }, 'copy'),
        jsx('pre', { style: { minWidth: 0, monospace: true }, children: code.split('\n').map((line, i) =>
          jsx('div', { 'data-textpreview-line': i + 1, style: { noWrap: !wrap, clip: !wrap }, children: line || ' ' }, i)) }, 'source'),
      ] });
    },
  };
  host.load({ 'sidebar-documentpreview': '14803e1b3b27f104c9f9175a5bfdf2163bdb16d8ca84436f8b84cd44a0c0064c' },
    { components, globals: { File: PreviewFile, URL: PreviewURL } }).get('sidebar-documentpreview').apply(ctx, {
      office: { get: () => undefined }, excel: { get: () => undefined },
      newFilePreview: { get: () => false, subscribe: () => () => {} },
    });
  // The direct host accepts renderers whose platform primitives it supports.
  // The published preview still chooses the viewer, page size and actions.
  const entry = slots.get(tabSlot, previewId);
  const titleEntry = slots.get(`${tabSlot}.title`, previewId);
  definitions.push(...ctx.documentPreviews.getSnapshot().filter(item => item.loading === 'text-pages' || item.id === imageId));

  function clear() {
    shown.getSnapshot()?.controller.abort();
    shown.set(null);
  }

  function show(view, message) {
    clear();
    const { preview, file, address, absolute, version } = message;
    const resourcePath = address.split('/').slice(5).map(decodeURIComponent).join('/');
    const title = file.path.split(/[/\\]/).at(-1);
    const store = bindStore(entry.descriptor.store, noop, clonePreviewState);
    const firstLine = file.line > 800 ? file.line - 40 : 1;
    if (firstLine > 1 || file.line != null && /\.(md|markdown)$/i.test(title)) {
      store.actions.selected(String(preview), previewId + '/text');
    }
    shown.set({ id: preview, file, address, resourcePath, title, firstLine, paged: message.paged, workbook: message.workbook, controller: new AbortController(),
      resource: createSnapshotStore({ status: 'live', value: { absolutePath: absolute, version } }),
      store, bodies: new Map(),
    });
  }

  // Keep page bytes on the native side. Only the visible raster's handle crosses
  // the shared Client boundary, under the same lifetime as a text preview.
  function Pages({ owner, resource }) {
    const current = resource();
    const [index, select] = React.useState(0);
    const [zoom, scale] = React.useState(1);
    const [attempt, retry] = React.useState(0);
    const [state, update] = React.useState();
    React.useEffect(() => {
      let active = true;
      update(undefined);
      if (current.status !== 'live') return;
      void request(owner, { page: index }).then(result => {
        if (active && !owner.controller.signal.aborted) update(result);
      });
      return () => { active = false; };
    }, [owner, current, index, attempt]);
    const page = state?.ok ? state.value : undefined;
    const button = (label, title, action, disabled = false) => jsx(primitives.Button, {
      variant: 'outline', 'aria-label': title, disabled, onClick: action, children: label,
    }, title);
    const failed = current.status !== 'live' || state?.ok === false;
    return jsx('div', { style: { fullWidth: true, minWidth: 0, heightFraction: 1, flexDirection: 'column' },
      children: [jsx('div', { style: { flexDirection: 'row', justifyContent: 'center', alignItems: 'center',
        fullWidth: true, flexNone: true, gap: 6, padding: [6] }, children: [
        button('‹', '上一页', () => select(index - 1), !page || index === 0),
        jsx('span', { children: page ? `${index + 1} / ${page.pages}` : '…' }, 'count'),
        button('›', '下一页', () => select(index + 1), !page || index + 1 >= page.pages),
        button('−', '缩小', () => scale(zoom - 0.25), zoom <= 0.5),
        button(`${Math.round(zoom * 100)}%`, '适合窗口', () => scale(1)),
        button('+', '放大', () => scale(zoom + 0.25), zoom >= 4),
      ] }, 'controls'),
      page && !failed ? jsx('div', { 'data-textpreview-body': true,
        style: { fullWidth: true, minWidth: 0, flexGrow: true, minHeight: 0, scroll: true }, children:
          jsx('img', { src: page.source, alt: owner.title, 'data-dshr-image-width': page.width,
            'data-dshr-image-height': page.height, style: { objectFit: 'contain', flexNone: true,
              widthFraction: zoom, heightFraction: zoom } }) }, page.source)
        : jsx('div', { style: { alignItems: 'center', padding: [20], gap: 8 }, children: failed
          ? [jsx('span', { children: state?.error?.message || '无法显示文档，请检查文件是否可读。' }, 'error'),
             button('重新加载', '重新加载', () => { select(0); retry(n => n + 1); })]
          : '正在渲染页面…' }, 'status'),
    ] });
  }

  function Preview({ view, owner }) {
    const id = String(owner.id);
    const resource = () => React.useSyncExternalStore(owner.resource.subscribe, owner.resource.getSnapshot);
    const tab = React.useMemo(() => ({ id, title: owner.title, contentId: owner.address,
      navigation: { revision: 1, params: owner.file.line == null ? {} : { line: owner.file.line } },
      visible: true, signal: owner.controller.signal, actions: { bindCommands: unsubscribe } }), [owner]);
    const useTabInfo = () => ({ tab, panel: { id, isFloating: !docked } });
    const face = React.useMemo(() => entry.descriptor.inject(view.session, owner.store.actions), [owner, view]);
    React.useEffect(() => {
      let checking = false;
      const timer = setInterval(async () => {
        if (checking) return;
        checking = true;
        try {
          const result = await request(owner, {});
          if (owner.controller.signal.aborted) return;
          const previous = owner.resource.getSnapshot();
          if (result.ok && (previous.status !== 'live' || result.value.version !== previous.value.version)) {
            owner.resource.set({ status: 'live', value: result.value });
          } else if (!result.ok && previous.status !== 'failed') {
            owner.resource.set({ ...previous, status: 'failed', failure: result.error });
          }
        } finally {
          checking = false;
        }
      }, 2500);
      return () => clearInterval(timer);
    }, [owner]);
    const useContextMenu = fileMenu.useFor(view, `preview:${id}`);
    const close = () => {
      if (shown.getSnapshot() === owner) host.invoke(view, 'filePreview', 'close', { preview: owner.id });
      clear();
    };
    const { renderSlot } = createSlotRenderer(jsx, slots, { locale, bind(body) {
      let services = owner.bodies.get(body);
      if (!services) {
        const store = body.descriptor.store ? bindStore(body.descriptor.store) : undefined;
        services = { ...store, ...body.descriptor.inject?.(view.session, store?.actions) };
        owner.bodies.set(body, services);
      }
      return { ...services, useTabInfo, useResource: resource, useContextMenu, sessionId: view.session,
        useProjection: (_key, select) => select ? select(undefined) : undefined,
        useSessions: select => select({ projectionsBySession: {}, byId: { [view.session]: { cwd: view.workspace } } }) };
    } });
    return jsx('div', { 'data-dshr-portal': !docked, 'aria-label': owner.title,
      style: docked
        ? { position: 'relative', fullWidth: true, flexGrow: true, heightFraction: 1, minHeight: 0, flexDirection: 'column',
            backgroundColor: token('--dsw-alias-bg-layer-1'), clip: true }
        : { position: 'relative', fullWidth: true, flexGrow: true, heightFraction: 1, minHeight: 0, flexDirection: 'column', radius: 8,
            borderColor: token('--dsw-alias-border-l1'), backgroundColor: token('--dsw-alias-bg-layer-1'), clip: true },
      children: [!docked && jsx('div', { style: { fullWidth: true, flexNone: true, flexDirection: 'row', alignItems: 'center',
        justifyContent: 'space-between', padding: [0, 10, 0, 0], gap: 8,
        backgroundColor: token('--dsw-alias-bg-layer-2') }, children: [
        jsx('div', { 'data-dshr-native-slot': 'file-preview-title-grip',
          style: { flexDirection: 'row', flexGrow: true, minWidth: 0, minHeight: 38,
            padding: [6, 0, 6, 10], gap: 5, alignItems: 'center', clip: true },
          children: jsx(titleEntry.component, { useTabInfo }) }, 'title'),
        jsx(primitives.Button, { onClick: close, 'aria-label': '关闭浮窗',
          icon: jsx(primitives.IconCloseOutlineRegular, {}) }, 'close'),
      ] }, 'header'), jsx('div', { style: { fullWidth: true, flexGrow: true, flexDirection: 'column', heightFraction: 1, minHeight: 0, clip: true }, children:
        owner.workbook ? jsx(Workbook, { owner, resource }) : owner.paged ? jsx(Pages, { owner, resource }) :
        jsx(entry.component, { ...face, ...owner.store, useTabInfo, useResource: resource,
          useSession: select => select({ cwd: view.workspace }),
          useProjection: (_key, select) => select ? select(undefined) : undefined,
          useSessions: select => select({ projectionsBySession: {}, byId: { [view.session]: { cwd: view.workspace } } }),
          useDirectoryPreviews: select => select(false),
          useDocumentPreviews: select => select(definitions), renderSlot, renderFactorySlot: noop,
          useContextMenu, sessionId: view.session, t: locale.bind(entry.descriptor.locale) }) }, 'body'),
      !docked && jsx('div', { 'data-dshr-native-slot': 'file-preview-corner-grip',
        style: { position: 'absolute', bottom: 0, right: 0, width: 18, height: 18 }, children:
          jsx('div', { style: { position: 'absolute', bottom: 3, right: 3, width: 8, height: 8,
            borderColor: token('--dsw-alias-border-l2'), radius: 2 } }) }, 'resize')],
    });
  }

  function Portal({ view }) {
    const owner = React.useSyncExternalStore(shown.subscribe, shown.getSnapshot);
    return jsx('div', { 'data-dshr-seat': owner ? `${docked ? 'docked-file-preview' : previewSeat}:${owner.id}` : undefined,
      children: owner && jsx(Preview, { view, owner }, owner.id) });
  }

  return { Portal, show, clear };
}
