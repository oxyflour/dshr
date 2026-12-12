import { createHash } from 'node:crypto';
import * as React from 'react';
import { inspectDesktopArchive } from '../../../tools/dsh/desktop-asar.mjs';

export const runningFlowSeat = 'conversation.chat.flow';
const whalePath = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-chat/lib/assets/running-whale@2x-06738fa29b2f.png';
const whaleDigest = '0fd990d118113d19af7af4480f2b55d610b103451a08be6f7bf5a146823f8bd3';
const prefix = 'V4vHZW_';
const statusRow = 'chat.running-status.row';
const empty = [];
const emptyNodes = new Map();
const liveAnchor = 'live-turn';
const runningClasses = new Set([
  'running', 'runningDivider', 'runningContent', 'runningIcon', 'runningWhaleAnimated', 'runningWhaleStill',
]);

export function createRunningStatus(host, archivePath) {
  const context = React.createContext(null);
  const { jsx, token, mixedToken } = host;
  const whale = inspectDesktopArchive(archivePath, archive => {
    const bytes = archive.readBytes(whalePath);
    if (createHash('sha256').update(bytes).digest('hex') !== whaleDigest) {
      throw new Error('Unexpected locked Desktop asset: ' + whalePath);
    }
    return 'data:image/png;mask;base64,' + bytes.toString('base64');
  });

  function StatusNode({ tag, props, kind }) {
    const { animate, divider, fontSize } = React.useContext(context);
    const color = mixedToken('--dsw-alias-label-deep-diving');
    const iconSize = fontSize;
    if (kind === 'runningWhaleAnimated') {
      return !animate ? null : jsx('img', { src: whale, 'aria-hidden': true,
        style: { width: iconSize, height: iconSize, color, flexNone: true } });
    }
    if (kind === 'runningWhaleStill' && animate) return null;
    if (kind === 'runningDivider' && !divider) return null;
    const styles = {
      running: { position: 'relative', flexDirection: 'column', alignItems: 'flex-start', fullWidth: true,
        color, fontSize: fontSize - 2, lineHeight: fontSize + 8,
        opacity: props['data-holding'] !== undefined ? 0 : 1 },
      runningDivider: { position: 'absolute', top: -4, left: 0, right: 0, height: 0.5,
        minHeight: 0.5, backgroundColor: token('--dsw-alias-border-l1'), opacity: 1 },
      runningContent: { flexDirection: 'row', alignItems: 'center', minWidth: 0, gap: 6,
        margin: [4, 0, 0], height: fontSize + 14, color },
      runningIcon: { flexDirection: 'row', alignItems: 'center', flexNone: true, width: iconSize, height: iconSize },
      runningWhaleStill: { width: iconSize, height: iconSize, color },
    };
    return jsx(tag, { ...props, 'data-dshr-seat': kind === 'running' ? statusRow : undefined,
      style: { ...props.style, ...styles[kind] } });
  }

  function wrap(runtime) {
    const render = (tag, props, key) => {
      if (key !== undefined && typeof tag === 'function' &&
        (tag.name === 'PendingSubmissionBubble' || tag.name === 'PendingSteeringBubble')) {
        return jsx('div', { 'data-dshr-seat': `chat.submission-echo:${key}`,
          style: { fullWidth: true, flexDirection: 'column' },
          children: runtime.jsx(tag, props),
        }, key);
      }
      if (typeof tag === 'string') {
        const kind = props.className?.startsWith(prefix) && props.className.slice(prefix.length);
        if (runningClasses.has(kind)) return jsx(StatusNode, { tag, props, kind }, key);
      }
      return runtime.jsx(tag, props, key);
    };
    return { ...runtime, jsx: render, jsxs: render };
  }

  function TextShimmer({ active, ...props }) {
    const status = React.useContext(context);
    if (status === null) return jsx(host.primitives.TextShimmer, { ...props, active });
    return jsx('span', { ...props, style: {
      alignSelf: 'center', minWidth: 0, color: mixedToken('--dsw-alias-label-deep-diving'),
      ...(active && status.animate ? { opacityPulse: { start: 1, middle: 0.72, seconds: 2 } } : {}),
    } });
  }

  function mount(flow, t, useRenderUserContent, loadImage) {
    return function ChatTail({ view, card }) {
      const { running, startTime, holding, divider, reducedMotion } = card.runningStatus ?? {};
      const renderFactorySlot = useRenderUserContent(view, card.key);
      const open = startTime != null || holding;
      const latest = open ? [{ anchorKey: liveAnchor }] : empty;
      const node = { location: { kind: 'turn', turn: { status: 'open', start: { time: startTime } } } };
      return jsx('div', { 'data-dshr-seat': card.key, 'data-dshr-native-slot': String(card.tailRevision ?? 0),
        style: { fullWidth: true, flexDirection: 'column' },
        children: jsx(context.Provider, { value: { divider, animate: running && !reducedMotion,
          fontSize: view.fontSize ?? 14 },
          children: jsx(flow.component, {
            t, entries: empty, pendingInputs: card.pendingInputs ?? empty,
            useSession: select => select({ running }), renderFactorySlot, loadImage,
            useConnectionState: select => select('connected'),
            useChat: select => select({ nodes: emptyNodes, navigation: { items: () => latest } }),
            useChatNode: (key, select) => select(open && key === liveAnchor ? node : undefined),
          }),
        }),
      });
    };
  }
  return { mount, wrap, TextShimmer };
}
