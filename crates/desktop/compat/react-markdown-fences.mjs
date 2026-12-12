import * as React from 'react';

export const markdownFenceSeat = 'conversation.chat.markdown.fence';

export function createMarkdownFences({ jsx, token, primitives }, slots, locale) {
  const Input = React.createContext(null);
  const column = { flexDirection: 'column', fullWidth: true, minWidth: 0 };

  // Browser primitives are projected to host controls. The Chat Client's
  // registered layers still choose which primitive to mount.
  function FenceCodeBlock({ lang, code, labels, diff = false }) {
    const [wrapped, setWrapped] = React.useState(true);
    const { copied, onCopy } = primitives.useClipboardCopy(code);
    const { copyLabel, copiedLabel, toolbarLabels } = labels;
    const button = (label, onClick, key) => jsx('button', {
      'aria-label': label, title: label, children: label, onClick,
      style: { fontSize: 12, padding: [3, 6], radius: 4, flexNone: true,
        hoverColor: token('--dsw-alias-interactive-bg-hover') },
    }, key);
    return jsx('div', { style: { ...column, radius: 7, borderColor: token('--dsw-alias-border-l1'),
      backgroundColor: token('--dsw-alias-markdown-code-block') }, children: [
      jsx('div', { style: { flexDirection: 'row', alignItems: 'center', gap: 4, padding: [4, 8],
        color: token('--dsw-alias-label-tertiary') }, children: [
        jsx('span', { style: { flexGrow: true, fontSize: 12 }, children: lang || toolbarLabels.codeLabel }, 'language'),
        button(wrapped ? toolbarLabels.unwrapLabel : toolbarLabels.wrapLabel, () => setWrapped(value => !value), 'wrap'),
        button(copied ? copiedLabel : copyLabel, onCopy, 'copy'),
      ] }, 'toolbar'),
      jsx('pre', { hostFenceBody: { kind: 'code', diff, wrapped }, style: { ...column, monospace: true,
        padding: [0, 0, 8], nativeHorizontalScroll: !wrapped, noWrap: !wrapped } }, 'source'),
    ] });
  }

  function FenceMathBlock() {
    return jsx('div', { hostFenceBody: { kind: 'math' }, style: column });
  }

  function MarkdownText(props) {
    const source = React.useContext(Input);
    const markdown = primitives.MarkdownText(props);
    if (!source || source.text !== props.text || source.fences.length === 0) return markdown;
    return React.cloneElement(markdown, {}, source.fences.map(({ lang, code, meta }, index) => {
      const input = { lang, code, meta, streaming: props.streaming === true };
      const fallback = jsx(FenceCodeBlock, { ...input, labels: props.labels.code });
      const layer = slots.get(markdownFenceSeat, lang);
      const t = layer && locale.bind(layer.descriptor.locale);
      return jsx('div', { 'data-dshr-seat': markdownFenceSeat, style: column, children: layer
        ? jsx(layer.component, { ...input, t: (key, values) => {
          const label = t(key, values);
          return label === key ? source.t(key, values) : label;
        }, children: fallback })
        : fallback }, index);
    }));
  }

  function Provider({ snapshot, text, t, children }) {
    return jsx(Input.Provider, { value: snapshot ? { ...snapshot, text: snapshot.text ?? text, t } : null, children });
  }

  return { Provider, components: { MarkdownText, FenceCodeBlock, FenceMathBlock } };
}
