"""Compare only Bounding Box snapshots and process records of a single Sandbox batch."""
from html import escape
import json
from pathlib import Path
import sys

CASES = {
    '01': '空白会话',
    '02': '输入文字',
    '04': '恢复历史',
    '07': '斜杠菜单',
    '08': '切换只读权限',
    '09': '设置界面',
    '10': '右侧边栏',
    '11': '收起左侧边栏',
    '12': '右侧栏文件列表',
    '13': '右侧栏新建终端',
    '14': '会话面板显隐切换',
}
STEPS = {
    '01': '从历史会话新建同工作区会话，核对欢迎区和输入框边界。',
    '02': '输入八个 7，核对输入框与发送按钮边界。',
    '04': '恢复三轮历史并核对主区、历史区、侧栏与输入区边界。',
    '07': '清空输入后按 /，按向下键切换选项，再按 Esc 并退格关闭菜单。',
    '08': '打开权限菜单，选择仅可查看，关闭后重新打开检查菜单与触发器状态。',
    '09': '打开设置弹窗，核对弹窗与导航项边界后关闭。',
    '10': '打开右侧边栏，核对右栏与主区无重叠边界后继续文件与终端用例。',
    '11': '收起左侧边栏，核对左栏隐藏且展开按钮可用。',
    '12': '打开右侧栏工作区文件，确认列出 README.md/docs、展开 guide.txt 且无读取失败，再打开 README.md 预览。',
    '13': '从右侧栏新建标签页检查 Shell 列表非空，点击新建终端并核对终端视图就绪。',
    '14': '点击右上角会话面板按钮展开并抓拍，再点击隐藏并核对面板真正消失。',
}


def runtime_ok(native):
    # D-07 permits a transient backend catalog executor child during slash lookup:
    # either a self-hosted dshr.exe child or legacy DeepSeek Harness.exe node-executor.
    events = native.get('events', [])
    if (native.get('activeAtDrain') != 0 or native.get('missingStarts') or native.get('missingExits')
            or len(events) not in (2, 4) or len(events) != 2 * native.get('created', 0)):
        return False
    root, end = events[0], events[-1]
    if (root[1] != 'start' or root[3].lower() != 'dshr.exe' or end[1:3] != ['exit', root[2]]):
        return False
    if len(events) == 2:
        return True
    child, exit_event = events[1:3]
    times = native.get('observation', {}).get('elapsedMs', {})
    child_role = child[3:]
    allowed_child = (
        child_role == ['DeepSeek Harness.exe', 'node-executor']
        or (len(child_role) in (1, 2)
            and child_role[0].lower() == 'dshr.exe'
            and (len(child_role) == 1 or child_role[1] == 'node-executor'))
    )
    return (child[1] == 'start' and child[2] != root[2]
            and allowed_child
            and exit_event[1:3] == ['exit', child[2]]
            and times.get('slashKey', float('inf')) <= child[0] <= exit_event[0] <= times.get('permissionClick', -1))


def _box_rect(box):
    r = box.get('rect', box)
    x = float(r.get('x', 0))
    y = float(r.get('y', 0))
    w = max(0.0, float(r.get('width', 0)))
    h = max(0.0, float(r.get('height', 0)))
    return x, y, w, h


def compare_bbox_pair(orig_path, native_path):
    orig = json.loads(Path(orig_path).read_text('utf8'))
    native = json.loads(Path(native_path).read_text('utf8'))
    orig_boxes = [b for b in orig.get('boxes', []) if b.get('visible', True) and b.get('key')]
    nat_boxes = [b for b in native.get('boxes', []) if b.get('visible', True) and b.get('key')]
    nat_by_key = {}
    for b in nat_boxes:
        nat_by_key.setdefault(b['key'], []).append(b)
    scale = min(float(orig.get('viewport', {}).get('scale', 1) or 1),
                float(native.get('viewport', {}).get('scale', 1) or 1))
    base_tol = max(2.0, 1.0 / max(0.5, scale))
    matched, pass_count, warn_count, fail_count = 0, 0, 0, 0
    max_delta = 0.0
    missing = 0
    for ob in orig_boxes:
        candidates = nat_by_key.get(ob['key'])
        if not candidates:
            if any(ob['key'].startswith(p) for p in ('region:', 'control:', 'popup:', 'dialog:')):
                missing += 1
            continue
        matched += 1
        nb = candidates[0]
        ox, oy, ow, oh = _box_rect(ob)
        nx, ny, nw, nh = _box_rect(nb)
        delta = max(abs(nx - ox), abs(ny - oy), abs((nx + nw) - (ox + ow)), abs((ny + nh) - (oy + oh)))
        max_delta = max(max_delta, delta)
        if delta <= base_tol + 2:
            pass_count += 1
        elif delta <= 8.0:
            warn_count += 1
        else:
            fail_count += 1
    status = 'FAIL' if (fail_count or missing) else ('WARN' if warn_count else 'PASS')
    return {
        'status': status,
        'matched': matched,
        'pass': pass_count,
        'warn': warn_count,
        'fail': fail_count,
        'missingCritical': missing,
        'maxEdgeDelta': round(max_delta, 2),
    }


def _load_bbox_verdict(out, case, bbox_batch):
    entry = bbox_batch.get('cases', {}).get(case) if bbox_batch else None
    if entry and entry.get('mode') == 'compare':
        summary = entry.get('summary', {})
        return {
            'status': entry.get('status', 'UNVERIFIED'),
            'matched': summary.get('matchedCount', 0),
            'pass': summary.get('passCount', 0),
            'warn': summary.get('warnCount', 0),
            'fail': summary.get('failCount', 0),
            'missingCritical': summary.get('missingCriticalCount', 0),
            'maxEdgeDelta': round(float(summary.get('maxEdgeDelta', 0.0)), 2),
            'meanIoU': round(float(summary.get('meanIoU', 1.0)), 4),
            'nativeViolations': summary.get('nativeViolations', 0),
        }
    orig_bounds = out / f'original-{case}-bounds.json'
    nat_bounds = out / f'native-{case}-bounds.json'
    if orig_bounds.is_file() and nat_bounds.is_file():
        return compare_bbox_pair(orig_bounds, nat_bounds)
    if orig_bounds.is_file():
        return {'status': 'ORIGINAL_ONLY'}
    return None


def compare(out):
    jobs = json.loads((out / 'jobs.json').read_text('utf8')) if (out / 'jobs.json').exists() else {}
    bbox_summary_path = out / 'bbox-summary.json'
    bbox_batch = json.loads(bbox_summary_path.read_text('utf8')) if bbox_summary_path.is_file() else None
    native = jobs.get('native', {})
    boundary = runtime_ok(native)
    results = {}
    html = [
        '<meta charset="utf-8"><title>桌面对照（BBox）</title>',
        '<style>body{font:16px system-ui;margin:3%;color:#192939}h2{margin-top:32px}p{line-height:1.6}',
        'table{border-collapse:collapse;margin-top:16px}th,td{border:1px solid #cbd5e1;padding:6px 10px;text-align:left}',
        'th{background:#f1f5f9}</style>',
        '<h1>Sandbox 桌面对照（纯 Bounding Box）</h1>',
        '<p>本报告仅执行进程边界、交互断言与 Bounding Box 几何比对（已移除逐像素对比）。'
        '<a href="jobs.json">环境与进程记录</a> · <a href="bbox-report.html">SVG 线框与逐框明细</a></p>',
        f'<p>屏幕 {escape(str(jobs.get("screen")))} · DPI {escape(str(jobs.get("dpi")))} · '
        f'D-07 进程核验 {"通过" if boundary else "未通过"}</p>',
        '<table><thead><tr><th>用例</th><th>状态</th><th>官方交互</th><th>DSHR 交互</th>'
        '<th>BBox</th><th>匹配 (PASS/WARN/FAIL)</th><th>关键缺失</th><th>最大边偏移</th></tr></thead><tbody>',
    ]
    sections = []
    for case, title in CASES.items():
        row = results[case] = {'status': 'UNVERIFIED', 'issues': []}
        row['runtime'] = 'PASS' if boundary else 'FAIL' if native else 'UNVERIFIED'
        for engine in ('original', 'native'):
            check = jobs.get(engine, {}).get('observation', {}).get('checks', {}).get(case)
            row[engine] = 'UNVERIFIED' if check is None else 'PASS' if check else 'FAIL'
            if check is None:
                row['issues'].append(engine + ' 缺少场景证据')
            elif not check:
                row['issues'].append(engine + ' 行为断言失败')
        if not boundary:
            row['issues'].append('产品进程边界未通过核验')
        bb = _load_bbox_verdict(out, case, bbox_batch)
        if bb is not None:
            row['bbox'] = bb
            if bb['status'] == 'ORIGINAL_ONLY':
                row['issues'].append('缺少 native BBox 快照')
            elif bb['status'] == 'FAIL':
                row['issues'].append(
                    f'BBox FAIL (fail={bb["fail"]}, missingCritical={bb["missingCritical"]}, '
                    f'maxEdgeDelta={bb["maxEdgeDelta"]}px)'
                )
            elif bb['status'] == 'WARN':
                row['issues'].append(f'BBox WARN (warn={bb["warn"]}, maxEdgeDelta={bb["maxEdgeDelta"]}px)')
        else:
            row['issues'].append('缺少 BBox 快照')

        has_unverified = (
            row['runtime'] == 'UNVERIFIED'
            or 'UNVERIFIED' in (row['original'], row['native'])
            or bb is None
            or bb.get('status') == 'ORIGINAL_ONLY'
        )
        if has_unverified:
            row['status'] = 'UNVERIFIED'
        elif row['runtime'] == 'FAIL' or row['original'] == 'FAIL' or row['native'] == 'FAIL' or bb['status'] == 'FAIL':
            row['status'] = 'FAIL'
        elif bb['status'] == 'WARN':
            row['status'] = 'WARN'
        else:
            row['status'] = 'PASS'

        bb_status = bb['status'] if bb else 'MISSING'
        bb_counts = f'{bb["matched"]} ({bb["pass"]}/{bb["warn"]}/{bb["fail"]})' if bb and 'matched' in bb else '-'
        bb_missing = str(bb['missingCritical']) if bb and 'missingCritical' in bb else '-'
        bb_delta = f'{bb["maxEdgeDelta"]}px' if bb and 'maxEdgeDelta' in bb else '-'
        html.append(
            f'<tr><td>UI-{case} {escape(title)}</td><td>{row["status"]}</td>'
            f'<td>{row["original"]}</td><td>{row["native"]}</td>'
            f'<td>{escape(bb_status)}</td><td>{bb_counts}</td><td>{bb_missing}</td><td>{bb_delta}</td></tr>'
        )
        sections.append(
            f'<h2>UI-{case} {escape(title)} · {row["status"]}</h2>'
            f'<p>{escape(STEPS[case])}</p>'
            f'<p>{escape(" / ".join(row["issues"]) or "全部通过")}</p>'
        )
    html.append('</tbody></table>')
    html.extend(sections)
    (out / 'index.html').write_text('\n'.join(html), 'utf8')
    (out / 'summary.json').write_text(json.dumps(results, ensure_ascii=False, indent=2), 'utf8')
    return results


if __name__ == '__main__':
    results = compare(Path(sys.argv[1]))
    print({i: row['status'] for i, row in results.items()})
    sys.exit(int(any(row['status'] not in ('PASS', 'WARN') for row in results.values())))
