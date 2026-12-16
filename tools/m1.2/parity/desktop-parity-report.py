"""Compare only the images and process records of a single Sandbox batch."""
import json
import sys
from html import escape
from pathlib import Path

from PIL import Image, ImageChops, ImageFilter

CASES = {'01': '空白会话', '02': '输入文字', '04': '恢复历史', '07': '斜杠菜单', '08': '切换只读权限'}
STEPS = {
    '01': '从历史会话新建同工作区会话，核对欢迎区和发送按钮。',
    '02': '输入八个 7，核对可见文字和发送按钮激活状态，不发送。',
    '04': '恢复三轮历史并检查末轮回复。官方端先打开工作区并重连。',
    '07': '清空输入后按 /，按向下键切换选项，再按 Esc 并退格。',
    '08': '打开权限菜单，选择仅可查看，关闭后重新打开检查选择。',
}


def difference(a, b):
    if a.size != b.size:
        raise ValueError('different dimensions')
    a, b = [im.convert('RGB').filter(ImageFilter.GaussianBlur(1)) for im in (a, b)]
    red, green, blue = ImageChops.difference(a, b).split()
    mask = ImageChops.lighter(ImageChops.lighter(red, green), blue).point(lambda v: 255 if v > 32 else 0)

    def fraction(im):
        return im.histogram()[255] / (im.width * im.height)

    tiles = [fraction(mask.crop((x, y, min(x+96, a.width), min(y+96, a.height))))
             for y in range(0, a.height, 96) for x in range(0, a.width, 96)]
    return mask, fraction(mask), max(tiles)


def runtime_ok(native):
    # D-07 permits the backend catalog executor only while invoking slash.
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
    return (child[1] == 'start' and child[2] != root[2]
            and child[3:] == ['DeepSeek Harness.exe', 'node-executor']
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
            if any(ob['key'].startswith(p) for p in ('region:', 'control:', 'popup:')):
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


def compare(out):
    jobs = json.loads((out / 'jobs.json').read_text('utf8')) if (out / 'jobs.json').exists() else {}
    native = jobs.get('native', {})
    boundary = runtime_ok(native)
    results = {}
    html = ['<meta charset="utf-8"><title>桌面对照</title><style>body{font:16px system-ui;margin:3%;color:#192939}'
            'img{width:32%;margin-right:1%}h2{margin-top:40px}p{line-height:1.6}</style><h1>Sandbox 桌面对照</h1>',
            '<p>每行依次为官方 DSH、DSHR 和差异图。点击查看原图。红色表示平滑后任一通道相差超过 32。'
            '全图差异上限 3%，每个 96 × 96 分块上限 20%。</p><a href="jobs.json">环境与进程记录</a>']
    html.append(f'<p>屏幕 {escape(str(jobs.get("screen")))} · DPI {escape(str(jobs.get("dpi")))} · D-07 进程核验 {"通过" if boundary else "未通过"}</p>')
    for case, title in CASES.items():
        row = results[case] = {'status': 'UNVERIFIED', 'issues': []}
        row['runtime'] = 'PASS' if boundary else 'FAIL' if native else 'UNVERIFIED'
        row['visual'] = 'UNVERIFIED'
        links = []
        for engine in ('original', 'native'):
            check = jobs.get(engine, {}).get('observation', {}).get('checks', {}).get(case)
            row[engine] = 'UNVERIFIED' if check is None else 'PASS' if check else 'FAIL'
            if check is None:
                row['issues'].append(engine + ' 缺少场景证据')
            elif not check:
                row['issues'].append(engine + ' 行为断言失败')
        if not boundary:
            row['issues'].append('产品进程边界未通过核验')
        try:
            paths = [out / f'{name}-{case}.png' for name in ('original', 'native', 'diff')]
            a, b = [Image.open(p).convert('RGB') for p in paths[:2]]
            if any(im.convert('L').getextrema()[1] - im.convert('L').getextrema()[0] < 40 for im in (a, b)):
                raise ValueError('截图缺少可辨认内容')
            mask, ratio, peak = difference(a, b)
            Image.composite(Image.new('RGB', a.size, '#ff2748'), a.convert('L').convert('RGB'), mask).save(paths[2])
            links = [f'<a href="{p.name}"><img src="{p.name}"></a>' for p in paths]
            row.update(ratio=ratio, worstTile=peak)
            row['visual'] = 'FAIL' if ratio > .03 or peak > .20 else 'PASS'
            if ratio > .03 or peak > .20:
                row['issues'].append(f'全图 {ratio:.2%}，最大分块 {peak:.2%}')
            if 'UNVERIFIED' not in (row['native'], row['original']):
                row['status'] = 'FAIL' if row['issues'] else 'PASS'
            for step in {'07': ['down', 'clear'], '08': ['changed', 'reopen']}.get(case, []):
                for engine in ('original', 'native'):
                    with Image.open(out / f'{engine}-{step}.png') as extra_frame:
                        extra_frame.verify()
        except (OSError, ValueError, KeyError) as error:
            row['status'] = 'UNVERIFIED'
            row['issues'].append(str(error))
        orig_bounds = out / f'original-{case}-bounds.json'
        nat_bounds = out / f'native-{case}-bounds.json'
        if orig_bounds.is_file() and nat_bounds.is_file():
            row['bbox'] = compare_bbox_pair(orig_bounds, nat_bounds)
        elif orig_bounds.is_file():
            row['bbox'] = {'status': 'ORIGINAL_ONLY'}
        html.append(f'<h2>UI-{case} {title} · {row["status"]}</h2><p>{escape(" / ".join(row["issues"]))}</p>')
        html.append(f'<p>{STEPS[case]}</p>')
        html.append(f'<p>交互检查　官方 {row["original"]}　DSHR {row["native"]}</p>')
        if 'bbox' in row:
            bb = row['bbox']
            if bb['status'] == 'ORIGINAL_ONLY':
                html.append('<p>Bounding Box：已采集官方端基线</p>')
            else:
                html.append(
                    f'<p>Bounding Box {escape(bb["status"])} · 匹配 {bb["matched"]} '
                    f'(PASS {bb["pass"]} / WARN {bb["warn"]} / FAIL {bb["fail"]}) · '
                    f'关键缺失 {bb["missingCritical"]} · 最大边偏移 {bb["maxEdgeDelta"]}px</p>'
                )
        html.extend(links)
        for extra in {'07': ['down', 'clear'], '08': ['changed', 'reopen']}.get(case, []):
            label = {'down': '下移一项', 'clear': '关闭并清空', 'changed': '选择后', 'reopen': '重新打开'}[extra]
            html.append('<p>' + label + '</p>')
            for engine in ('original', 'native'):
                name = f'{engine}-{extra}.png'
                if (out / name).is_file():
                    html.append(f'<a href="{name}"><img src="{name}"></a>')
    (out / 'index.html').write_text('\n'.join(html), 'utf8')
    (out / 'summary.json').write_text(json.dumps(results, ensure_ascii=False, indent=2), 'utf8')
    return results


if __name__ == '__main__':
    results = compare(Path(sys.argv[1]))
    print({i: row['status'] for i, row in results.items()})
    sys.exit(int(any(row['status'] != 'PASS' for row in results.values())))
