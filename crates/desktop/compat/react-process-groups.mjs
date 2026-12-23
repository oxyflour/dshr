const noop = () => {};
const noProcesses = { turnProcesses: [] };

export function createProcessGroups(host, imports) {
  const { jsx } = host;
  let Group;
  let definition;
  const react = {
    ...imports.react,
    memo(component, equal) {
      const result = imports.react.memo(component, equal);
      if (component.name === 'ChatGroupSeat') Group = result;
      return result;
    },
  };

  function useGroupAction(hidden) {
    const ref = react.useRef(null);
    ref.dshrHidden = hidden;
    return ref;
  }

  function useGroupHeaderAction(ref, hidden) {
    ref.dshrHidden = hidden;
  }

  function render(tag, props, key) {
    const runtime = imports['react/jsx-runtime'];
    if (typeof tag !== 'string') return runtime.jsx(tag, props, key);
    if (props.ref?.dshrHidden) return null;
    if (props.ref && 'dshrHidden' in props.ref) props = { ...props, ref: undefined };
    // The original header layers both icons and selects one through CSS.
    if (props['data-process-activity'] && Array.isArray(props.children) && props.children.length === 2) {
      const [leading, title] = props.children;
      if (leading?.props?.children?.length >= 2) {
        const open = props['aria-expanded'];
        const icon = leading.props.children[open ? 1 : 0];
        props = { ...props, children: [react.cloneElement(leading, {
          style: { width: 16, height: 16, alignItems: 'center' },
        }, react.cloneElement(icon, { style: { position: 'relative', fill: false } })), title],
        style: { paddingBottom: open ? 8 : 0 } };
      }
    }
    if (props['data-step-process-body']) {
      // Upstream CSS sets max-height:none; overflow:visible on the expanded body class.
      props = { ...props, 'data-dshr-seat': 'step-process-body', style: {
        ...props.style, fullWidth: true,
      } };
    }
    return runtime.jsx(tag, props, key);
  }

  function project(nodes, turn, followed) {
    const order = [...nodes.keys()];
    if (order.length === 0) return [];
    const positions = new Map(order.map((key, index) => [key, {
      turn: turn.turn, previous: order[index - 1],
      next: order[index + 1] ?? (followed ? 'following-row' : undefined),
    }]));
    const context = { state: definition.create() };
    definition.update(context, {
      kind: 'replace', order, timeline: { turns: new Map([[turn.turn, turn]]) },
      readTurn: () => order, readNode: key => nodes.get(key), readPosition: key => positions.get(key),
    });
    return definition.buildGroups(context).groups.snapshots;
  }

  function Process({ card, usePresentation, hydrate, t }) {
    const { members, turn, ended, followed } = card.processGroup;
    const location = { kind: 'turn', turn: {
      turn, status: ended ? 'closed' : 'open',
      end: ended && { data: { reason: { kind: ended } } },
    } };
    const nodes = new Map(members.map(({ key, slot, reasoning, running, block }) => [key, {
      key, slot, location, visibility: 'visible',
      kind: block ? 'tool-call' : reasoning != null ? 'assistant-step' : 'model-retry',
      data: block ? { root: hydrate(block) } : reasoning != null ? {
        blocks: [{ kind: 'reasoning', text: reasoning }], status: running ? 'running' : 'settled',
      } : {},
    }]));
    const groups = project(nodes, location.turn, followed);
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true, flexDirection: 'column' },
      children: groups.map(group => jsx(Group, {
        groupKey: group.key, useChatGroup: (_, select) => select(group), usePresentation,
        useChatNode: (key, select) => select ? select(nodes.get(key)) : nodes.get(key),
        useChatNodeBottom: noop, useChatNodeProcess: noop, useStore: select => select(noProcesses),
        actions: { setTurnProcessOpen: noop }, useGroupAction, useGroupHeaderAction, t,
        renderSlot: (_, owner) => jsx('div', { 'data-dshr-native-slot': owner.node.slot,
          style: { fullWidth: true, flexNone: true } }),
      }, group.key)),
    });
  }

  return {
    services: { ...imports, react, 'react/jsx-runtime': {
      Fragment: react.Fragment, jsx: render, jsxs: render,
    } },
    register(group) { if (group.kind === 'process-groups') definition = group; },
    Process,
  };
}
