import * as React from 'react';
import { createSnapshotStore } from './react-host.mjs';

export const fileMenuSeat = 'transcript-file-menu';

export function createFileMenu(host, slots) {
  const { jsx } = host;
  const shown = createSnapshotStore(null);
  const definitions = [];
  const pending = new Map();
  let sequence = 0;
  let active;
  const failed = { ok: false };

  function request(owner, operation, fields = {}) {
    const view = host.current;
    if (!view || active !== owner || owner.controller.signal.aborted) return Promise.resolve(failed);
    const id = ++sequence;
    return new Promise(resolve => {
      pending.set(id, resolve);
      host.emit(view, 'fileMenuRequest', { request: id, menu: owner.id, operation, ...fields });
    });
  }
  const current = (operation, fields) => active ? request(active, operation, fields) : Promise.resolve(failed);
  const contextMenus = {
    register(definition) {
      if (definition.target === 'file' || definition.id === 'file-actions.image') definitions.push(definition);
      return () => {};
    },
    notify(text) {
      if (active) host.emit(host.current, 'fileMenuNotice', { menu: active.id, text });
    },
  };
  const pngSignature = Buffer.from('89504e470d0a1a0a', 'hex');
  const copyWorkspaceImage = () => active?.action === 'copyImage' || active?.action === 'copy' && active.target.path;
  const globals = {
    Blob: class extends Blob {
      constructor(parts, options) {
        // The browser would decode the workspace image into a canvas before copying.
        // For this operation GPUI has already decoded and encoded it as PNG.
      super(parts, copyWorkspaceImage() && ArrayBuffer.isView(parts[0])
          && Buffer.from(parts[0].subarray(0, 8)).equals(pngSignature) ? { type: 'image/png' } : options);
      }
    },
    fetch: async url => {
      const owner = active;
      if (owner?.action !== 'copy' || owner.target.url !== url) return { ok: false };
      const result = await request(owner, 'readClipboardImage');
      return { ok: result.ok, blob: async () => new Blob([Buffer.from(result.value, 'base64')], { type: 'image/png' }) };
    },
    ClipboardItem: class {
      constructor(items) { this.items = items; }
      async getType(type) { return this.items[type]; }
    },
    navigator: { clipboard: {
      async writeText() {
        if (!(await current('copyPath')).ok) throw new Error('File path unavailable');
      },
      async write([item]) {
        const owner = active;
        const png = await item.getType('image/png');
        if (!owner || png?.type !== 'image/png' || !(await request(owner, 'copyImage')).ok) {
          throw new Error('Image unavailable');
        }
      },
    } },
  };
  const windowGlobals = { dshDesktop: { fileActions: { async save({ mode, url }) {
    const owner = active;
    if (!owner || (owner.kind === 'image' && owner.target.url !== url)) throw new Error('File unavailable');
    const result = await request(owner, 'save', { download: mode === 'download' });
    if (!result.ok) throw new Error('File save failed');
    return result.value;
  } } } };
  const remote = {
    workspaceFiles: {
      stat(sessionId, path) {
        if (sessionId !== host.current?.session || path !== active?.target.path) return Promise.resolve(failed);
        return active.stat ??= current('stat');
      },
      async readBytes(sessionId, path) {
        if (sessionId !== host.current?.session || path !== active?.target.path) return failed;
        const result = await current(copyWorkspaceImage() ? 'readClipboardImage' : 'read');
        return result.ok ? { ok: true, value: { data: Buffer.from(result.value, 'base64') } } : result;
      },
    },
    session: {
      canOpenWorkspacePath: () => current('canOpen'),
      workspacePathApplications: ({ path }) => current('applications', { path }),
      openWorkspacePath: ({ path, action, application }) =>
        current(action === 'reveal' ? 'reveal' : 'open', { path, application }),
    },
  };
  if (globalThis.dshrClients03) {
    remote.desktopFiles = {
      canOpen: remote.session.canOpenWorkspacePath,
      applications: remote.session.workspacePathApplications,
      open: remote.session.openWorkspacePath,
    };
  }
  const sidebarRight = { openResourceIn(session, address, { destination, params }) {
    if (session !== host.current?.session || active?.kind !== 'file') return Promise.resolve(failed);
    return destination === 'float' ? current('float', { address, line: params?.line }) : current('sidebar');
  } };

  function dismiss() {
    if (active && !active.running) {
      if (host.current) host.emit(host.current, 'fileMenuDismissed', { menu: active.id });
      clear();
    } else shown.set(null);
  }

  function clear() {
    active?.controller.abort();
    active = undefined;
    shown.set(null);
    for (const done of pending.values()) done(failed);
    pending.clear();
  }

  function show(view, { menu, file, image }) {
    clear();
    const kind = image ? 'image' : 'file';
    const target = image ? { ...image, url: image.url ?? `dsh-app://attachment/transcript/${menu}` }
      : { sessionId: view.session, path: file.path, line: file.line ?? undefined };
    const owner = { id: menu, kind, target, controller: new AbortController() };
    active = owner;
    shown.set({ owner, items: [] });
    Promise.all(definitions.filter(definition => definition.target === kind).toSorted((left, right) => left.order - right.order)
      .map(definition => Promise.resolve().then(() => definition.resolve(target, owner.controller.signal)).catch(() => [])))
      .then(groups => {
        if (active !== owner) return;
        shown.set({ owner, items: groups.flat() });
      });
  }

  function Portal() {
    const snapshot = React.useSyncExternalStore(shown.subscribe, shown.getSnapshot);
    return jsx('div', { 'data-dshr-seat': fileMenuSeat, children: snapshot && jsx(host.primitives.Menu, {
      open: true, positionAnchor: fileMenuSeat,
      items: snapshot.items.length ? snapshot.items.flatMap((item, i) => {
        const component = item.icon && slots.get('contextMenu.icon', item.icon.key)?.component;
        return [
          ...item.separatorBefore && i ? [{ type: 'separator', id: item.id + '-separator' }] : [],
          { ...item, icon: component && jsx(component, { icon: item.icon }) },
        ];
      }) : [{ id: 'loading', label: '正在读取文件操作…', disabled: true }],
      onClose: dismiss,
      onSelect: id => {
        const item = snapshot.items.find(entry => entry.id === id);
        if (snapshot.owner !== active || !item?.run || item.disabled) return;
        snapshot.owner.action = id;
        snapshot.owner.running = true;
        shown.set(null);
        Promise.resolve().then(() => item.run()).catch(() => {
          if (active === snapshot.owner && item.failureLabel) contextMenus.notify(item.failureLabel);
        }).finally(() => {
          if (active === snapshot.owner) {
            snapshot.owner.running = false;
            dismiss();
          }
        });
      },
    }) });
  }

  return {
    contextMenus, globals, remote, sidebarRight, Portal, show, clear, dismiss,
    install(ctx) {
      host.load({ 'file-actions': '07282fee83c22e8d87112799680afe73f1203ed5910730e89b22d83c4ea2d9d3' },
        { globals, windowGlobals }).get('file-actions').apply(ctx);
    },
    reply(message) {
      const done = pending.get(message.request);
      pending.delete(message.request);
      done?.({ ok: message.ok, value: message.value });
    },
    useFor(view, card) {
      return () => ({ getTriggerProps: target => target ? { onContextMenu(event) {
        const selected = typeof target === 'function' ? target() : target;
        let kind, fields;
        if (selected?.kind === 'file' && selected.value.sessionId === view.session) {
          kind = 'fileMenuTarget';
          fields = { path: selected.value.path, line: selected.value.line };
        } else if (selected?.kind === 'image' && selected.value.url?.startsWith('dshr-tool-image:')) {
          kind = 'imageMenuTarget';
          fields = { attachmentId: selected.value.url.slice('dshr-tool-image:'.length) };
        } else if (selected?.kind === 'image' && selected.value.sessionId === view.session
          && selected.value.url?.startsWith('dshr-preview-image:')) {
          kind = 'previewImageMenuTarget';
          fields = { url: selected.value.url, mediaType: selected.value.mediaType };
        } else return;
        event.preventDefault();
        event.stopPropagation();
        host.emit(view, kind, { card, ...fields });
      } } : {} });
    },
  };
}
