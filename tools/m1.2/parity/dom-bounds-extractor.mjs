export function intersectRects(a, b) {
  const x = Math.max(a.x, b.x);
  const y = Math.max(a.y, b.y);
  const right = Math.min(a.x + a.width, b.x + b.width);
  const bottom = Math.min(a.y + a.height, b.y + b.height);
  return {
    x,
    y,
    width: Math.max(0, right - x),
    height: Math.max(0, bottom - y),
  };
}

export function classifyZLayer(info) {
  if (!info) return 'base';
  if (info.inDialog || info.role === 'dialog' || info.ariaModal === 'true') return 'dialog';
  if (
    info.inMenu ||
    info.role === 'menu' ||
    info.role === 'listbox' ||
    info.role === 'menuitem' ||
    info.role === 'menuitemradio' ||
    info.role === 'option' ||
    info.isFloating
  ) {
    return 'popup';
  }
  return 'base';
}

export function inferSemanticKey(info) {
  if (!info) return '';
  if (info.fixedKey) return info.fixedKey;
  const label = (info.label ?? '').trim();
  const className = typeof info.className === 'string' ? info.className : '';
  const role = typeof info.role === 'string' ? info.role : '';
  const tag = typeof info.tag === 'string' ? info.tag.toLowerCase() : '';
  const dataSlot = typeof info.dataSlot === 'string' ? info.dataSlot : '';

  if (dataSlot) return `slot:${dataSlot}`;
  if (role === 'dialog') return label ? `dialog:${label}` : 'dialog:modal';
  if (role === 'menu' || role === 'listbox') {
    if (info.looksLikeSlashMenu) return 'popup:slash.menu';
    if (info.looksLikePermissionMenu) return 'popup:permission.menu';
    return 'popup:menu';
  }
  if (info.isComposerRoot || /GRgSLq_root/.test(className)) return 'region:composer';
  if (info.isComposerCard || /GRgSLq_card/.test(className)) return 'region:composer.card';
  if (info.isComposerDock || /GRgSLq_dock/.test(className)) return 'region:composer.dock';
  if (info.isEditor || info.contentEditable === 'true' || tag === 'textarea') return 'control:composer.editor';
  if (
    tag === 'button' &&
    (label.startsWith('访问模式') || ['工作区内修改', '仅可查看'].includes(label))
  ) {
    return 'control:permission.trigger';
  }
  if (
    tag === 'button' &&
    (label.startsWith('发送') || label === '停止' || label === '继续生成' || label === '排队 · Enter')
  ) {
    return 'control:composer.send';
  }
  if (info.rowKey) return `row:${info.rowKey}`;
  if (role && label) return `${role}:${label.slice(0, 64)}`;
  return '';
}

export function buildDomBoundsExpression(caseId = '') {
  const serializedCase = JSON.stringify(String(caseId ?? ''));
  return `(() => {
    const vw = window.innerWidth || document.documentElement.clientWidth || 960;
    const vh = window.innerHeight || document.documentElement.clientHeight || 640;
    const dpr = window.devicePixelRatio || 1;
    const viewportRect = { x: 0, y: 0, width: vw, height: vh };
    const intersect = (a, b) => {
      const x = Math.max(a.x, b.x);
      const y = Math.max(a.y, b.y);
      const r = Math.min(a.x + a.width, b.x + b.width);
      const bot = Math.min(a.y + a.height, b.y + b.height);
      return { x, y, width: Math.max(0, r - x), height: Math.max(0, bot - y) };
    };
    const round = n => Math.round(n * 100) / 100;
    const toBoxRect = r => ({ x: round(r.x), y: round(r.y), width: round(r.width), height: round(r.height) });
    const isVisible = (el) => {
      if (!el || el.closest('[hidden], [inert]')) return false;
      const st = getComputedStyle(el);
      if (st.display === 'none' || st.visibility === 'hidden' || Number(st.opacity) === 0) return false;
      const r = el.getBoundingClientRect();
      return r.width > 0.5 && r.height > 0.5 && el.getClientRects().length > 0;
    };
    const computeClipped = (el) => {
      const rect = el.getBoundingClientRect();
      let clipped = intersect({ x: rect.x, y: rect.y, width: rect.width, height: rect.height }, viewportRect);
      if (getComputedStyle(el).position !== 'fixed') {
        let cur = el.parentElement;
        while (cur && cur !== document.documentElement) {
          const st = getComputedStyle(cur);
          if (st.position === 'fixed') break;
          const clips = ['hidden', 'clip', 'scroll', 'auto'].some(v => st.overflow === v || st.overflowX === v || st.overflowY === v);
          if (clips) {
            const cr = cur.getBoundingClientRect();
            clipped = intersect(clipped, { x: cr.x, y: cr.y, width: cr.width, height: cr.height });
          }
          cur = cur.parentElement;
        }
      }
      return { rect: toBoxRect(rect), clippedRect: toBoxRect(clipped) };
    };
    const cleanText = el => (el.ariaLabel || el.getAttribute('aria-label') || el.innerText || el.textContent || '')
      .trim().replace(/\\s+/g, ' ').slice(0, 80);

    const boxes = [{
      key: 'region:window',
      role: 'window',
      label: '',
      rect: { x: 0, y: 0, width: vw, height: vh },
      clippedRect: { x: 0, y: 0, width: vw, height: vh },
      visible: true,
      interactive: false,
      zLayer: 'base',
      source: { tag: 'window' }
    }];
    const seenEls = new Set();
    const addEl = (el, key, role, interactive, zLayer, extraSource) => {
      if (!el || seenEls.has(el) || !isVisible(el)) return;
      seenEls.add(el);
      const { rect, clippedRect } = computeClipped(el);
      if (rect.width <= 0 || rect.height <= 0) return;
      boxes.push({
        key,
        role,
        label: cleanText(el),
        rect,
        clippedRect,
        visible: true,
        interactive: Boolean(interactive),
        zLayer: zLayer || 'base',
        source: Object.assign({ tag: el.tagName.toLowerCase(), className: typeof el.className === 'string' ? el.className.slice(0, 120) : '' }, extraSource || {})
      });
    };

    const composerRoot = document.querySelector('.GRgSLq_root');
    const composerCard = document.querySelector('.GRgSLq_card');
    const composerDock = document.querySelector('.GRgSLq_dock');
    const osTitlebar = document.querySelector('[data-testid*="titlebar"], [class*="titlebar"]');
    const sessionHeader = document.querySelector('.an3WzG_header');
    const sidebar = document.querySelector('aside, [role="complementary"], [data-row-key]')?.closest('aside, nav, div[style*="width"]');
    const rightbar = [...document.querySelectorAll('[data-rightbar-col], [data-sidebar-right-panel], .acoR2W_panel')].find(el =>
      isVisible(el) && !el.closest('[data-rightbar-collapsed="true"]'));
    const sessionPanel = [...document.querySelectorAll('aside[data-session-panel], aside[aria-label="会话面板"]')].find(isVisible);
    const sidebarFiles = [...document.querySelectorAll('[data-files-page]')].find(isVisible);
    const sidebarTerminal = [...document.querySelectorAll('.xterm, [data-terminal-body], [data-terminal-screen]')].find(isVisible);
    const mainEl = document.querySelector('main') || composerRoot?.closest('main, [data-conversation-session]');
    const transcript = document.querySelector('[data-conversation-session] [role="log"], [data-conversation-session] [class*="transcript"]');

    if (osTitlebar) {
      addEl(osTitlebar, 'region:titlebar', 'region', false, 'base');
    } else if (document.documentElement.hasAttribute('data-windows-titlebar')) {
      boxes.push({
        key: 'region:titlebar',
        role: 'region',
        label: '',
        rect: { x: 0, y: 0, width: vw, height: 40 },
        clippedRect: { x: 0, y: 0, width: vw, height: 40 },
        visible: true,
        interactive: false,
        zLayer: 'base',
        source: { tag: 'titlebar' }
      });
    }
    if (sessionHeader && sessionHeader !== osTitlebar) addEl(sessionHeader, 'region:session.header', 'region', false, 'base');
    if (sidebar && sidebar !== document.body && sidebar !== document.getElementById('root')) addEl(sidebar, 'region:sidebar', 'region', false, 'base');
    if (rightbar && rightbar !== sidebar && rightbar !== mainEl) addEl(rightbar, 'region:sidebar.right', 'region', false, 'base');
    if (sessionPanel) addEl(sessionPanel, 'region:session.panel', 'region', false, 'base');
    if (sidebarFiles) addEl(sidebarFiles, 'region:sidebar.files', 'region', false, 'base');
    if (sidebarTerminal) addEl(sidebarTerminal, 'region:sidebar.terminal', 'region', false, 'base');
    if (mainEl && mainEl !== sidebar) addEl(mainEl, 'region:main', 'region', false, 'base');
    if (transcript) addEl(transcript, 'region:transcript', 'region', false, 'base');
    if (composerRoot) addEl(composerRoot, 'region:composer', 'region', false, 'base');
    if (composerCard) addEl(composerCard, 'region:composer.card', 'region', false, 'base');
    if (composerDock) addEl(composerDock, 'region:composer.dock', 'region', false, 'base');

    const selector = 'button, [role="menuitem"], [role="menuitemradio"], [role="option"], [role="treeitem"], [role="checkbox"], [role="tab"], [role="switch"], [role="combobox"], [role="menu"], [role="listbox"], [role="dialog"], [contenteditable="true"], textarea, [data-row-key]';
    for (const el of document.querySelectorAll(selector)) {
      if (seenEls.has(el) || !isVisible(el)) continue;
      const role = el.getAttribute('role') || (el.tagName === 'TEXTAREA' || el.getAttribute('contenteditable') === 'true' ? 'textbox' : el.tagName.toLowerCase());
      const label = cleanText(el);
      const inDialog = Boolean(el.closest('[role="dialog"], [aria-modal="true"]'));
      const inMenu = Boolean(el.closest('[role="menu"], [role="listbox"]'));
      const zLayer = inDialog || role === 'dialog' ? 'dialog' : (inMenu || ['menu', 'listbox', 'menuitem', 'menuitemradio', 'option'].includes(role) ? 'popup' : 'base');
      let key = '';
      if (el.getAttribute('data-shortcut-modal') === 'settings') key = 'dialog:settings';
      else if (el.getAttribute('data-row-key')) key = 'row:' + el.getAttribute('data-row-key');
      else if (role === 'dialog') key = 'dialog:' + (label.slice(0, 32) || 'modal');
      else if (role === 'menu' || role === 'listbox') {
        key = label.includes('仅可查看') || label.includes('工作区内修改') ? 'popup:permission.menu' : 'popup:menu';
      } else if (role === 'textbox') key = 'control:composer.editor';
      else if (!inMenu && el.tagName === 'BUTTON' && (label.startsWith('访问模式') || ['工作区内修改', '仅可查看'].includes(label))) key = 'control:permission.trigger';
      else if (el.tagName === 'BUTTON' && (label.startsWith('发送') || label === '停止' || label === '继续生成' || label.startsWith('排队'))) key = 'control:composer.send';
      else if (label) key = role + ':' + label.slice(0, 48);
      const interactive = !['menu', 'listbox', 'dialog'].includes(role);
      addEl(el, key, role, interactive, zLayer, {
        scrollableChild: Boolean(el.closest('[role="tree"], [role="listbox"], [role="menu"], [data-row-key]')),
      });
    }

    return {
      schemaVersion: 1,
      engine: 'original',
      case: ${serializedCase},
      viewport: { width: vw, height: vh, scale: dpr },
      boxes
    };
  })()`;
}
