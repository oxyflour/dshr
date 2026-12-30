const noop = () => {};

export function draftDecorations(host, input, view, chipClasses = {}) {
  const { jsx } = host;
  const ctx = {
    effect(callback) {
      const dispose = callback();
      if (dispose) view.disposers.push(dispose);
    },
    on: () => noop,
    inject: noop,
  };
  // This shell only decorates text. The native composer owns staged attachments.
  const session = { projections: { faceOf: () => undefined },
    getSnapshot: () => ({ removed: view.abort.signal.aborted }), subscribe: () => noop };
  const binding = { session, ctx, sessionId: view.session };
  let previous = '';
  let shell;
  let decorations = [];
  return items => {
    const next = JSON.stringify(items);
    if (next === previous) return decorations;
    previous = next;
    if (items.length === 0) {
      decorations = [];
      shell?.setDraft('');
      return decorations;
    }
    shell ??= input.shellFor(binding);
    let text = '';
    const references = [];
    const quotes = [];
    for (const { mention, label, appearance, quote, markdown } of items) {
      const offset = text.length;
      if (quote !== undefined) {
        text += markdown + ' ';
        quotes.push({ offset, length: markdown.length, text: quote });
      } else {
        text += mention + ' ';
        references.push({ source: 'reference', ref: mention, label, appearance, offset,
          length: mention.length, clipboardText: mention });
      }
    }
    shell.setDraft({ text, references, quotes });
    // The original editor owns the node type and its React decorator. Keep the
    // Lexical tree headless while the native editor supplies the actual caret.
    const state = shell.editor.getEditorState();
    decorations = state.read(() => state._nodeMap.get('root').getChildren()
      .flatMap(paragraph => paragraph.getChildren())
      .filter(node => ['reference-chip', 'quote'].includes(node.getType()))
      .map((node, index) => {
        const id = items[index].id;
        const input = { dispatchCommand: () => host.invoke(view, 'composer', 'removeDraftQuote', { id }) };
        const raw = node.decorate(input);
        const content = raw && typeof raw === 'object' && !('$$typeof' in raw) && 'reference' in raw
          ? jsx('span', {
            className: [chipClasses.chip, raw.invalid && chipClasses.invalid].filter(Boolean).join(' ') || undefined,
            title: raw.label,
            children: [
              raw.appearance === undefined
                ? jsx('span', { className: chipClasses.marker, 'aria-hidden': true, children: '@' }, 'marker')
                : jsx(host.primitives.ReferenceIconRegular, { kind: raw.appearance, size: 14, className: chipClasses.icon }, 'icon'),
              jsx('span', { className: chipClasses.label, children: raw.label }, 'label'),
            ],
          })
          : raw;
        return jsx('div', { 'data-dshr-seat': 'draft-reference-' + id, children: content }, id);
      }));
    return decorations;
  };
}
