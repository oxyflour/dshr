import * as React from 'react';
import { runInNewContext } from 'node:vm';

// The locked lazy chunk includes the standalone spreadsheet decoder as a
// string. Run that decoder in the existing Client runtime. No browser Worker,
// workbook scripts, formula evaluation or access to paths is required.
let decoder;
function decode(host, bytes, format) {
  if (!decoder) {
    const chunk = host.asset('dsh/node_modules/@deepseek-ai/dsh-client-ui-sidebar-documentpreview/lib/client.excel.js',
      'a890d7875e2b12483439344b1a9a870ea2d503ec1bda24c5697a681ed711ab6d');
    const start = chunk.indexOf('var _dsh_excel_worker_source_default=');
    const end = chunk.indexOf(';const EXCEL_UNSUPPORTED_FEATURES=', start);
    if (start < 0 || end < start) throw Error('Missing locked workbook decoder');
    const source = runInNewContext(chunk.slice(start, end) + ';_dsh_excel_worker_source_default');
    decoder = runInNewContext('(function(globalThis){' + source + ';return globalThis.onmessage})',
      { TextEncoder, TextDecoder, Uint8Array, ArrayBuffer, setTimeout, clearTimeout, queueMicrotask });
  }
  return new Promise(resolve => {
    const timer = setTimeout(() => resolve({ ok: false }), 10000);
    const receive = decoder({ postMessage(value) { clearTimeout(timer); resolve(value); } });
    receive({ data: { bytes, format, limits: { maxBytes: 16 * 1024 * 1024, maxCells: 250000 } } });
  });
}

function column(i) {
  let label = '';
  for (i++; i; i = Math.floor((i - 1) / 26)) label = String.fromCharCode(65 + (i - 1) % 26) + label;
  return label;
}

export function createWorkbook(host, request) {
  const { jsx, primitives, token } = host;
  function Grid({ book }) {
    const sheets = book.sheets.filter(sheet => !sheet.hide);
    const [tab, pickTab] = React.useState(Math.max(0, sheets.findIndex(sheet => sheet.status)));
    const [row, move] = React.useState(0);
    const [col, shift] = React.useState(0);
    const [selection, select] = React.useState(null);
    const sheet = sheets[tab];
    const data = React.useMemo(() => {
      const cells = new Map();
      for (const { r, c, v } of sheet.celldata) cells.set(r + ':' + c, v);
      const visible = (n, hidden) => Array.from({ length: n }, (_, i) => i).filter(i => hidden?.[i] !== 0);
      return { cells, rows: visible(sheet.row, sheet.config?.rowhidden), cols: visible(sheet.column, sheet.config?.colhidden) };
    }, [sheet]);
    const button = (title, action, disabled, label = title) => jsx(primitives.Button,
      { variant: 'outline', 'aria-label': title, onClick: action, disabled, children: label }, title);
    const head = token('--dsw-alias-bg-layer-2');
    const cell = (r, c) => {
      const key = r + ':' + c;
      const address = column(c) + (r + 1);
      const value = data.cells.get(key);
      const content = String(value?.m || value?.v || value?.f || (value?.v ?? ''));
      const header = c < 0 || r < 0;
      return jsx(header ? 'span' : 'button', {
        style: { width: c < 0 ? 50 : 120, height: 28, flexNone: true, clip: true, noWrap: true,
          padding: [4, 6], fontSize: 13, borderWidth: 0.5, borderColor: token('--dsw-alias-border-l1'),
          backgroundColor: header ? head : selection?.key === key ? token('--dsw-alias-interactive-bg-hover') : undefined },
        ...(!header && { 'aria-label': address, onClick: () => select({ key, address, value: String(value?.f ?? value?.v ?? content) }) }),
        children: r < 0 ? column(c) : c < 0 ? String(r + 1) : content.slice(0, 240),
      }, key);
    };
    const line = r => jsx('div', { style: { flexDirection: 'row', flexNone: true, width: 50 + 120 * Math.min(6, data.cols.length - col) },
      children: [cell(r, -1), ...data.cols.slice(col, col + 6).map(c => cell(r, c))] }, r);
    const controls = { flexDirection: 'row', alignItems: 'center', gap: 4, padding: [4], flexNone: true, fullWidth: true };
    return jsx('div', { style: { flexDirection: 'column', fullWidth: true, minWidth: 0, heightFraction: 1 }, children: [
      jsx('div', { style: controls, children: [
        button('上一工作表', () => change(tab - 1), tab === 0, '‹'),
        jsx('span', { style: { flexGrow: true, minWidth: 0, clip: true, noWrap: true }, children: sheet.name }, 'sheet'),
        button('下一工作表', () => change(tab + 1), tab + 1 >= sheets.length, '›'),
      ] }, 'sheets'),
      jsx('div', { style: { fullWidth: true, padding: [5], backgroundColor: head, clip: true, noWrap: true },
        children: selection ? selection.address + '   ƒx  ' + selection.value.slice(0, 8192) : '选择单元格查看值或公式' }, 'formula'),
      book.missingResults > 0 && jsx('span', { children: '部分公式没有缓存结果，仅显示公式。' }, 'warning'),
      book.unsupportedFeatures?.length > 0 && jsx('span', { children: '工作表含有未显示的对象或格式。' }, 'format'),
      jsx('div', { 'data-textpreview-body': true, style: { scroll: true, minHeight: 0, flexGrow: true,
        fullWidth: true, flexDirection: 'column' }, children: [line(-1), ...data.rows.slice(row, row + 20).map(line)] }, 'grid'),
      jsx('div', { style: controls, children: [
        button('前六列', () => shift(col - 6), col === 0, '←'),
        button('后六列', () => shift(col + 6), col + 6 >= data.cols.length, '→'),
        jsx('span', { style: { flexGrow: true }, children: `${data.rows.length} 行 · ${data.cols.length} 列` }, 'size'),
        button('上二十行', () => move(row - 20), row === 0, '↑'),
        button('下二十行', () => move(row + 20), row + 20 >= data.rows.length, '↓'),
      ] }, 'navigation'),
    ] });
    function change(i) { pickTab(i); select(null); shift(0); move(0); }
  }
  return function Workbook({ owner, resource }) {
    const current = resource();
    const [view, set] = React.useState();
    React.useEffect(() => {
      let active = true;
      set(undefined);
      if (current.status !== 'live') return;
      (async () => {
        const result = await request(owner, { workbook: true });
        if (!active) return;
        if (!result.ok) return set(result);
        const bytes = Buffer.from(result.value.data, 'base64');
        const parsed = await decode(host, new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length), owner.workbook);
        if (active) set(parsed);
      })().catch(() => { if (active) set({ ok: false }); });
      return () => { active = false; };
    }, [current, owner]);
    if (view?.ok && view.value?.sheets?.some(s => !s.hide)) return jsx(Grid, { book: view.value });
    return jsx('div', { style: { padding: [12] }, children: current.status !== 'live' || view
      ? view?.code === 'tooLarge' ? '工作簿超出预览限制。' : '无法读取工作簿。' : '正在读取工作簿…' });
  };
}
