import * as React from 'react';
import { inspectDesktopArchive } from './react-assets.mjs';
import { HostedCanvas } from './react-canvas.mjs';
import { createSlots } from './react-host.mjs';

export const brandFrameSlot = 'conversation.hero.frame';
const atlasFile = 'breach-atlas-43c5305a3d4d.webp';
const pluginName = '@deepseek-ai/dsh-client-ui-brand-official';
const canvasClass = 'Zuoq9q_canvas';
const layoutDefault = { width: 0, height: 0, scale: 1, active: true, reducedMotion: false };
const noop = () => {};

function gray(color) {
  const rgb = color?.startsWith('#') && color.length === 7
    ? [1, 3, 5].map(index => Number.parseInt(color.slice(index, index + 2), 16))
    : color?.match(/[\d.]+/g)?.slice(0, 3).map(Number);
  if (!rgb || rgb.length !== 3) return '#808080';
  const level = Math.round(rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722);
  return `rgb(${level},${level},${level})`;
}

export function registerBrandFrame(host, archivePath) {
  const { jsx } = host;
  const slots = createSlots([brandFrameSlot, 'sidebar.brand.mark', 'sidebar.brand.name']);
  const layout = () => host.current?.brandCanvas?.layout ?? layoutDefault;
  const motion = new EventTarget();
  const visibility = new EventTarget();
  const document = Object.create(host.document, {
    hidden: { get: () => !layout().active },
  });
  document.createElement = tag => tag === 'canvas' ? new HostedCanvas() : host.document.createElement(tag);
  document.addEventListener = visibility.addEventListener.bind(visibility);
  document.removeEventListener = visibility.removeEventListener.bind(visibility);

  class AssetImage {
    set src(url) {
      const view = host.current;
      const seat = view?.brandCanvas;
      const sequence = this.sequence = Symbol();
      const valid = () => view?.brandCanvas === seat && !seat?.abort.signal.aborted && this.sequence === sequence;
      const load = async () => {
        if (!seat || url !== 'dshr-asset:' + encodeURIComponent(`plugins/${pluginName}/assets/${atlasFile}`)) {
          throw new Error('Invalid hosted Canvas asset');
        }
        const bytes = inspectDesktopArchive(archivePath,
          archive => archive.readBytes(`dsh/node_modules/${pluginName}/lib/assets/${atlasFile}`));
        const decoded = await host.invokeRequest(view, 'workspace', 'canvasAsset', { id: seat.id, bytes: bytes.toString('base64') },
          { signal: seat.abort.signal });
        if (!valid()) return;
        const { width, height, channels } = decoded ?? {};
        if (width !== 2304 || height !== 1296 || typeof channels !== 'string') throw new Error('Invalid Canvas atlas');
        const data = Buffer.from(channels, 'base64');
        if (data.length !== width * height * 2) throw new Error('Invalid Canvas atlas channels');
        this.naturalWidth = width;
        this.naturalHeight = height;
        this.pixels = new Uint8ClampedArray(width * height * 4);
        for (let index = 0; index < data.length; index += 2) {
          this.pixels[index * 2] = data[index];
          this.pixels[index * 2 + 1] = data[index + 1];
          this.pixels[index * 2 + 3] = 255;
        }
        this.onload?.();
      };
      load().catch(error => { if (valid()) this.onerror?.(error); });
    }
    removeAttribute() {
      this.sequence = undefined;
      this.pixels = undefined;
    }
  }

  // Workspace snapshots also commit while the welcome area stays mounted.
  // Keep the native Canvas ref stable across those commits.
  const CanvasSeat = React.memo(function CanvasSeat({ canvasRef, ...props }) {
    const attached = React.useRef(null);
    const ref = React.useCallback(element => {
      if (!element) {
        const seat = attached.current;
        if (!seat) return;
        attached.current = null;
        seat.abort.abort();
        if (seat.view.brandCanvas === seat) delete seat.view.brandCanvas;
        canvasRef(null);
        return;
      }
      const view = element.view;
      const seat = { view, id: element.id, layout: layoutDefault, sizeObservers: new Set(), abort: new AbortController() };
      let queued = false;
      const canvas = new HostedCanvas(() => {
        if (queued) return;
        queued = true;
        queueMicrotask(() => {
          queued = false;
          if (view.brandCanvas !== seat || seat.abort.signal.aborted) return;
          const opacity = Number(host.cssValue(canvasClass, 'opacity') ?? 1);
          host.invoke(view, 'workspace', 'canvasFrame', { id: seat.id, frame: canvas.frame(seat.layout, opacity) });
        });
      });
      Object.defineProperties(canvas, {
        clientWidth: { get: () => seat.layout.width },
        clientHeight: { get: () => seat.layout.height },
        sizeObservers: { value: seat.sizeObservers },
      });
      attached.current = view.brandCanvas = seat;
      canvasRef(canvas);
    }, [canvasRef]);
    return jsx('canvas', { ...props, ref, 'data-dshr-seat': 'conversation.hero.canvas' });
  });

  function render(tag, props, key) {
    if (tag === 'canvas' && Object.hasOwn(props, 'data-home-whale')) {
      const { ref, ...rest } = props;
      return jsx(CanvasSeat, { ...rest, canvasRef: ref }, key);
    }
    if (props.className === 'Zuoq9q_layer') {
      return jsx(tag, { ...props, 'data-dshr-seat': brandFrameSlot }, key);
    }
    return jsx(tag, props, key);
  }

  class ResizeObserver {
    constructor(listener) { this.listener = listener; }
    observe(canvas) {
      this.canvas = canvas;
      canvas.sizeObservers.add(this.listener);
    }
    disconnect() { this.canvas?.sizeObservers.delete(this.listener); }
  }
  // The seat fills the native viewport. Mount, unmount and window visibility
  // are reported separately, so there is no independent intersection or DOM theme to observe.
  class NativeViewportObserver {
    observe() {}
    disconnect() {}
  }

  const libraries = host.load({ 'brand-official': '97ab82a3643c7ca84a34e595cee9cca09dcd38c3d693ba2e7c85c0927d494454' }, {
    services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render } },
    globals: {
      document, Image: AssetImage, ResizeObserver, IntersectionObserver: NativeViewportObserver,
      MutationObserver: NativeViewportObserver, performance,
      get devicePixelRatio() { return layout().scale; },
      requestAnimationFrame: callback => setTimeout(() => callback(performance.now()), 16),
      cancelAnimationFrame: clearTimeout,
      matchMedia: () => ({
        get matches() { return layout().reducedMotion; },
        addEventListener: motion.addEventListener.bind(motion),
        removeEventListener: motion.removeEventListener.bind(motion),
      }),
      getComputedStyle: () => ({
        color: gray(host.token('--dsw-alias-label-secondary')),
        getPropertyValue: name => name === '--home-whale-code-ink' ? gray(host.token('--dsw-alias-label-primary')) : '',
        fontFamily: 'Consolas, monospace',
      }),
    },
    windowGlobals: { getSelection: () => null },
  });
  libraries.get('brand-official').apply({ slots });
  const entry = slots.get(brandFrameSlot, 'pixel-whale');
  const brandMark = slots.get('sidebar.brand.mark');
  const brandName = slots.get('sidebar.brand.name');
  return {
    brandMark,
    brandName,
    component: props => host.jsx(entry.component, { ...props, useTheme: select => select({
      active: { colorScheme: host.current?.state.getSnapshot().dark ? 'dark' : 'light' },
    }) }),
    layout(view, message) {
      const seat = view.brandCanvas;
      if (!seat || seat.id !== message.id) return;
      const previous = seat.layout;
      seat.layout = message;
      if (previous.reducedMotion !== message.reducedMotion) motion.dispatchEvent(new Event('change'));
      if (previous.active !== message.active) visibility.dispatchEvent(new Event('visibilitychange'));
      if (previous.width !== message.width || previous.height !== message.height || previous.scale !== message.scale) {
        for (const resize of seat.sizeObservers) resize();
      }
    },
  };
}
