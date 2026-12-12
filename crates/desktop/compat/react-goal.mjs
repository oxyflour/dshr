export const goalClientDigest = 'e32166e094a2d14ba24aff5aff39aabc26b86c67b5de5f803b84fab000ab1544';

const chatSeat = 'conversation.chat.node';
const noop = () => {};

export function registerGoalCommandInput(host, goal, ctx, UserText) {
  let definition;
  goal.apply({ ...ctx, uiConversation: {
    events: { register: candidate => { definition = candidate; } },
    userText: { register: noop },
  } });
  const entry = ctx.slots.get(chatSeat, 'command-input');
  const t = ctx.locale.bind(entry.descriptor.locale);
  const { jsx } = host;
  return function GoalCommandInput({ view, card }) {
    const event = card.goalCommandInput;
    const matched = definition.match(event);
    if (!matched) return null;
    const { id } = matched;
    const start = { event, location: { kind: 'unresolved' } };
    const state = definition.start(undefined, start);
    const node = definition.buildViewNode({ key: card.key, id, start, state });
    const renderFactorySlot = (name, props) => name === 'conversation.user.text'
      ? jsx(UserText, { ...props, view }) : null;
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true },
      children: jsx(entry.component, { node, t, renderFactorySlot }),
    });
  };
}
