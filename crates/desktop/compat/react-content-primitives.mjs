import * as React from 'react';

export function contentPrimitives({ jsx, token, controls, action }) {
  const muted = () => token('--dsw-alias-label-tertiary');
  const surface = () => token('--dsw-alias-markdown-code-block') ?? token('--dsw-alias-bg-layer-2');
  const column = { flexDirection: 'column', fullWidth: true };
  const row = { flexDirection: 'row', alignItems: 'center', gap: 6 };
  const button = (label, onClick, key) => jsx('button', {
    'aria-label': label, onClick, children: label, style: { ...row, color: muted(), fontSize: 12,
      flexNone: true, padding: [3, 6], radius: 4 },
  }, key);

  function DisclosureRow({ className, rowClassName, leadingClassName, titleClassName, icon, title, running,
    open, expandable, onToggle, collapsedContent, keepContentWhenOpen, children }) {
    const group = React.useId();
    const leading = running ? jsx(controls.IconLoadingOutlineRegular, { size: 14 }) : icon;
    const swap = expandable && leading;
    const arrow = expandable && jsx(open ? controls.IconChevronDownOutlineRegular : controls.IconChevronRightOutlineRegular,
      { size: 13 }, 'toggle');
    const heading = jsx('div', { className: rowClassName, style: { ...row, fullWidth: true, gap: 8,
      minHeight: swap ? 24 : 28, padding: [0, 1] }, children: [
      jsx('span', { className: leadingClassName, style: { ...row, color: muted(), flexNone: true },
        children: swap ? [
          jsx('span', { style: { opacity: 1, groupOpacity: { group, value: 0 } }, children: leading }, 'normal'),
          jsx('span', { style: { position: 'absolute', opacity: 0, groupOpacity: { group, value: 1 } },
            children: arrow }, 'hover'),
        ] : leading }, 'icon'),
      // DSH-ADAPT[disclosure] 既有折叠行标题不缩不换行，摘要只使用剩余宽度并裁剪。
      jsx('span', { className: titleClassName, style: { flexNone: true, noWrap: true, fontSize: 13 }, children: title }, 'label'),
      jsx('span', { style: { ...row, flexGrow: true, noWrap: true, clip: true },
        children: (!open || keepContentWhenOpen) && collapsedContent }, 'summary'),
      !swap && arrow,
    ] });
    return jsx('div', { className, style: column, children: [expandable ? jsx('button', {
      'aria-expanded': open, 'aria-label': title, 'data-disclosure-row': '', onClick: onToggle, style: { ...column, alignItems: 'center', justifyContent: 'center', radius: 6,
        color: token('--dsw-alias-label-secondary'),
        ...(swap ? { height: 24, hoverGroup: group } : {}),
        hoverColor: token('--dsw-alias-interactive-bg-hover') }, children: heading,
      onKeyDown: event => {
        if (event.target === event.currentTarget && !event.repeat
          && (event.key === 'Enter' || event.key === ' ')) {
          event.preventDefault();
          onToggle();
        }
      },
    }, 'head') : React.cloneElement(heading, { key: 'head' }), open && children] });
  }

  function ContentBlock({ label, lines, maxLines = Infinity, labels = {}, className, copyText, monospace = true }) {
    const [expanded, setExpanded] = React.useState(false);
    const [wrapped, setWrapped] = React.useState(true);
    const [copied, setCopied] = React.useState(false);
    const visible = expanded ? lines : lines.slice(0, maxLines);
    const overflow = Math.max(0, lines.length - maxLines);
    const text = copyText ?? lines.map(line => typeof line === 'string' ? line : line.text).join('\n');
    React.useEffect(() => {
      if (!copied) return;
      const timer = setTimeout(() => setCopied(false), 1500);
      return () => clearTimeout(timer);
    }, [copied]);
    const copy = labels.copy && button(copied ? labels.copied : labels.copy, () => {
      action('copy', { text });
      setCopied(true);
    }, 'copy');
    const wrap = labels.wrapLabel && button(wrapped ? labels.unwrapLabel : labels.wrapLabel,
      () => setWrapped(value => !value), 'wrap');
    const more = overflow > 0 && button(expanded ? labels.collapse : labels.expand?.(overflow),
      () => setExpanded(value => !value), 'expand');
    const allStrings = visible.every(line => typeof line === 'string');
    const MAX_RICH_LINES = 1500;
    const MAX_TEXT_CHARS = 512 * 1024;
    let bodyContent;
    if (allStrings) {
      const joined = visible.join('\n');
      bodyContent = joined.length > MAX_TEXT_CHARS
        ? `${joined.slice(0, MAX_TEXT_CHARS)}\n… 已截断 ${joined.length - MAX_TEXT_CHARS} 个字符（点击复制可获取完整内容）`
        : joined;
    } else {
      const omitted = Math.max(0, visible.length - MAX_RICH_LINES);
      const rendered = omitted > 0 ? visible.slice(0, MAX_RICH_LINES) : visible;
      bodyContent = rendered.map((line, i) => jsx('div', {
        style: { ...column, fullWidth: wrapped, flexNone: true, minHeight: 18, color: line.color },
        children: typeof line === 'string' ? line : line.text,
      }, i));
      if (omitted > 0) {
        bodyContent.push(jsx('div', {
          style: { ...column, fullWidth: wrapped, flexNone: true, minHeight: 18, color: muted() },
          children: `… 已省略 ${omitted} 行（点击复制可获取完整内容）`,
        }, 'truncated-notice'));
      }
    }
    return jsx('div', { className, style: { ...column, gap: 4, padding: [6, 8], radius: 7,
      backgroundColor: surface(), borderColor: token('--dsw-alias-border-l1') }, children: [
      (label || copy || wrap) && jsx('div', { style: { ...row, justifyContent: 'space-between' }, children: [
        jsx('span', { style: { color: muted(), flexGrow: true, fontSize: 12 }, children: label }, 'label'), copy, wrap,
      ] }, 'toolbar'),
      jsx('pre', { style: { ...column, monospace, fontSize: 12, lineHeight: 18, maxHeight: 240, scroll: true,
        horizontalScroll: !wrapped, noWrap: !wrapped }, children: bodyContent }, 'body'), more,
    ] });
  }

  const split = text => typeof text === 'string' && text !== '' ? text.split(/\r?\n/) : [];
  const JsonBlock = ({ label, payload, truncatedLabel }) => {
    const json = JSON.stringify(payload, null, 2) ?? '';
    const limit = 20_000;
    const text = json.length > limit ? `${json.slice(0, limit)}\n${truncatedLabel(json.length)}` : json;
    return jsx(ContentBlock, { label, lines: split(text) });
  };
  const CodeBlock = ({ code, lang, copyLabel, copiedLabel, toolbarLabels = {}, className }) => jsx(ContentBlock, {
    label: lang ?? toolbarLabels.codeLabel, lines: split(code), copyText: code,
    labels: { ...toolbarLabels, copy: copyLabel, copied: copiedLabel }, className,
  });
  const ReadBlock = ({ label, lines, totalLines, labels, ...props }) => jsx(ContentBlock, {
    ...props, label: [label, labels.window?.(lines.length, totalLines)].filter(Boolean).join(' · '),
    labels, lines: lines.map(line => `${line.number}  ${line.text}`), copyText: lines.map(line => line.text).join('\n'),
  });
  const TerminalBlock = ({ cwd, command, output, running, exitCode, signal, labels = {}, className, copyText }) => jsx(ContentBlock, {
    className, label: [cwd, running ? labels.running : signal ? labels.signal?.(signal)
      : exitCode === undefined ? labels.noExitCode : labels.exitCode?.(exitCode)]
      .filter(Boolean).join(' · '), lines: [...split(command), ...split(output ?? (running ? '' : labels.noOutput))], labels, copyText,
  });
  const SearchBlock = ({ kind, paths, files, total, truncated, labels, ...props }) => {
    const lines = kind === 'paths' ? paths : files.flatMap(file =>
      [file.path, ...file.matches.map(match => `  ${match.lineNumber}  ${match.line}`)]);
    const label = kind === 'paths' ? labels.pathsSummary?.(paths.length, total, truncated)
      : labels.matchesSummary?.(files.reduce((n, file) => n + file.matches.length, 0), total, files.length, truncated);
    return jsx(ContentBlock, { ...props, label, lines: lines.length ? lines : [labels.noResults], labels });
  };
  const WebBlock = ({ kind, url, statusCode, sources = [], truncated, labels, answer, className }) => jsx('div', {
    className, style: { ...column, gap: 6, padding: [6, 8], radius: 7, backgroundColor: surface() }, children: [
      kind === 'fetch' ? jsx('a', { href: url, children: `${url} · ${labels.http} ${statusCode}` }, 'url')
        : sources.map(source => jsx('a', { href: source.url, children: source.title || source.url }, source.url)),
      answer && jsx('div', { hostMarkdown: answer }, 'answer'),
      truncated && jsx('span', { children: kind === 'fetch' ? labels.contentTruncated : labels.sourcesTruncated }, 'truncated'),
    ],
  });
  function DetailDocument({ state, labels, onRetry }) {
    if (!state || state.status === 'loading') return jsx('span', { children: labels.loading });
    if (state.status === 'error') return jsx('div', { style: column, children: [
      jsx('span', { children: state.message }, 'message'), button(labels.retry, onRetry, 'retry'),
    ] });
    if (!state.markdown) return null;
    return jsx('div', { style: { ...column, gap: 10 }, children: [
      jsx('span', { style: { fontWeight: 600 }, children: labels.title }, 'title'),
      jsx('div', { hostMarkdown: state.markdown, style: column }, 'document'),
    ] });
  }
  return { DetailDocument, useDetailDocumentLabels: labels => labels, detailDocumentState: state => state,
    DisclosureRow, ContentBlock, JsonBlock, CodeBlock, ReadBlock, TerminalBlock, SearchBlock, WebBlock,
    TextShimmer: ({ children, className }) => jsx('span', { className,
      style: Array.isArray(children) ? { flexDirection: 'row', alignItems: 'center', flexGrow: true } : undefined,
      children }),
    CommandText: ({ command, text, children, className }) => jsx('span', { className,
      style: { monospace: true }, children: command ?? text ?? children }),
    Tag: ({ children, className }) => jsx('span', { className, style: { radius: 6, padding: [1, 4],
      backgroundColor: surface(), flexNone: true }, children }),
  };
}
