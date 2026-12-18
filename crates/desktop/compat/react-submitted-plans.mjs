import * as React from 'react';
import { createSlots } from './react-host.mjs';

const tailSeat = 'conversation.chat.turnTail';
const previewSeat = 'sidebar.right.pane.tab';
const noop = () => {};

export function registerSubmittedPlans(host, locale) {
  const { jsx, primitives } = host;
  const slots = createSlots([tailSeat, previewSeat]);
  let definition;
  function render(tag, props, key) {
    if (props['data-plan-card'] !== undefined) {
      return jsx(tag, { ...props, style: { ...props.style,
        backgroundColor: host.token('--dsw-alias-card-fill'),
        hoverColor: host.token('--dsw-alias-card-fill-hover'),
      } }, key);
    }
    return jsx(tag, props, key);
  }
  host.load({ plan: 'a3b7d149f8f2cfe2fe7a8325295353315d5f1c63e42e64466980fcb5b06b1ef8' }, {
    services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render } },
  }).get('plan').apply({
    slots, locale, remote: {},
    effect: run => run() ?? noop,
    uiConversation: { events: { register: value => { definition = value; } } },
    resources: { register: noop },
    sidebarRightTabs: { register: noop },
  });
  const tail = slots.get(tailSeat);
  const preview = slots.get(previewSeat);
  const t = locale.bind(tail.descriptor.locale);

  function project(turn, events) {
    const byId = new Map();
    const location = { kind: 'turn', turn: { turn } };
    for (const event of events) {
      const match = definition.match(event);
      if (!match) continue;
      const { id, role } = match;
      const item = byId.get(id) ?? { id, matches: [] };
      const entry = { event, location };
      item.matches.push(entry);
      if (role === 'start' && !item.start) {
        item.start = entry;
        item.state = definition.start(item, entry);
      } else if (role === 'update') {
        item.state = definition.update(item, entry);
      }
      byId.set(id, item);
    }
    return [...byId.values()].map(item => definition.buildViewNode(item)?.data).filter(Boolean);
  }

  return function SubmittedPlans({ view, card }) {
    const { turn, events } = card.submittedPlans;
    const plans = React.useMemo(() => project(turn, events), [turn, events]);
    const [opened, open] = React.useState();
    const selected = plans.find(plan => plan.callId === opened);
    const close = () => open(undefined);
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true, flexDirection: 'column', gap: 8 },
      onKeyDown: event => {
        if (selected && event.key === 'Escape' && !event.nativeEvent.isComposing) {
          event.preventDefault();
          close();
        }
      },
      children: [
        plans.length > 0 && jsx(tail.component, { turn: { turn }, t, usePlans: () => plans,
          openPlan: callId => open(current => current === callId ? undefined : callId),
        }, 'cards'),
        selected && jsx(primitives.Panel, { closeLabel: '关闭计划预览', onClose: close,
          children: jsx(preview.component, { t: locale.bind(preview.descriptor.locale),
            useTabInfo: () => ({ tab: { navigation: {
              address: 'dsh-resource://plan/' + [view.session, selected.callId].map(encodeURIComponent).join('/'),
            } } }),
            useResource: () => ({ status: 'ready', value: selected }),
          }),
        }, 'preview'),
      ],
    });
  };
}
