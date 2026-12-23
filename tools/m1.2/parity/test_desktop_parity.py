import json
from pathlib import Path
import runpy
import tempfile
import unittest

report = runpy.run_path(str(Path(__file__).with_name('desktop-parity-report.py')))
guest = runpy.run_path(str(Path(__file__).with_name('desktop-parity-guest.py')))


def make_bounds(engine, case_id, boxes, scale=1.75):
    return {
        'schemaVersion': 1,
        'engine': engine,
        'case': case_id,
        'viewport': {'width': 1280, 'height': 820, 'scale': scale},
        'boxes': boxes,
    }


def box(key, role, label, x, y, w, h, z='base', interactive=True):
    return {
        'key': key,
        'role': role,
        'label': label,
        'rect': {'x': x, 'y': y, 'width': w, 'height': h},
        'clippedRect': {'x': x, 'y': y, 'width': w, 'height': h},
        'visible': True,
        'interactive': interactive,
        'zLayer': z,
    }


class Parity(unittest.TestCase):
    def test_catalog_lifetime(self):
        # Accept legacy DeepSeek Harness.exe node-executor child during slash lookup.
        events = [[0, 'start', 1, 'dshr.exe'], [40, 'start', 2, 'DeepSeek Harness.exe', 'node-executor'],
                  [50, 'exit', 2], [80, 'exit', 1]]
        native = dict(created=2, activeAtDrain=0, events=events,
                      observation={'elapsedMs': {'slashKey': 35, 'permissionClick': 60}})
        self.assertTrue(report['runtime_ok'](native))

        # Accept self-hosted transient dshr.exe child during slash lookup.
        self_hosted = dict(
            created=2,
            activeAtDrain=0,
            events=[[0, 'start', 1, 'dshr.exe'], [40, 'start', 2, 'dshr.exe'],
                    [50, 'exit', 2], [80, 'exit', 1]],
            observation={'elapsedMs': {'slashKey': 35, 'permissionClick': 60}},
        )
        self.assertTrue(report['runtime_ok'](self_hosted))

        # Accept self-hosted transient dshr.exe node-executor child during slash lookup.
        self_hosted_exec = dict(
            created=2,
            activeAtDrain=0,
            events=[[0, 'start', 1, 'dshr.exe'], [40, 'start', 2, 'dshr.exe', 'node-executor'],
                    [50, 'exit', 2], [80, 'exit', 1]],
            observation={'elapsedMs': {'slashKey': 35, 'permissionClick': 60}},
        )
        self.assertTrue(report['runtime_ok'](self_hosted_exec))

        for start, child in [(15, ['dshr.exe']), (40, ['forbidden']), (40, ['unknown']), (40, ['DeepSeek Harness.exe'])]:
            bad_events = [[0, 'start', 1, 'dshr.exe'], [start, 'start', 2, *child],
                          [50, 'exit', 2], [80, 'exit', 1]]
            bad = dict(created=2, activeAtDrain=0, events=bad_events,
                       observation={'elapsedMs': {'slashKey': 35, 'permissionClick': 60}})
            self.assertFalse(report['runtime_ok'](bad))

    def test_pure_bbox_batch_and_summary_integration(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            compare = report['compare']
            self.assertEqual(compare(out)['01']['status'], 'UNVERIFIED')

            checks = dict.fromkeys(report['CASES'], True)
            jobs = {engine: {'observation': {'checks': checks.copy()}} for engine in ('native', 'original')}
            jobs['native'].update(created=1, activeAtDrain=0, events=[[0, 'start', 1, 'dshr.exe'], [5, 'exit', 1]])
            jobs['native']['observation']['checks']['02'] = False
            (out / 'jobs.json').write_text(json.dumps(jobs), 'utf8')

            for case_id in report['CASES']:
                base_boxes = [
                    box('region:composer', 'region', '', 100, 500, 700, 100, interactive=False),
                    box('control:composer.send', 'button', '发送消息', 750, 550, 34, 34),
                ]
                nat_boxes = list(base_boxes)
                if case_id == '09':
                    base_boxes.append(box('dialog:settings', 'dialog', '设置', 200, 100, 800, 600, z='dialog', interactive=False))
                if case_id == '10':
                    base_boxes.append(box('region:sidebar.right', 'region', 'Right', 880, 40, 400, 780, interactive=False))
                    nat_boxes.append(box('region:sidebar.right', 'region', 'Right', 892, 40, 400, 780, interactive=False))
                if case_id == '11':
                    base_boxes.append(box('slot:left-sidebar-toggle', 'button', '打开侧边栏', 12, 6, 28, 28))
                    nat_boxes.append(box('slot:left-sidebar-toggle', 'button', '打开侧边栏', 13, 6, 28, 28))
                (out / f'original-{case_id}-bounds.json').write_text(json.dumps(make_bounds('original', case_id, base_boxes)), 'utf8')
                (out / f'native-{case_id}-bounds.json').write_text(json.dumps(make_bounds('native', case_id, nat_boxes)), 'utf8')

            result = compare(out)
            self.assertEqual(result['01']['status'], 'PASS')
            self.assertEqual(result['02']['status'], 'FAIL')
            self.assertEqual(result['09']['status'], 'FAIL')  # missing critical dialog:settings
            self.assertEqual(result['09']['bbox']['missingCritical'], 1)
            self.assertEqual(result['10']['status'], 'FAIL')  # 12px shift > 8px
            self.assertEqual(result['11']['status'], 'PASS')
            html = (out / 'index.html').read_text('utf8')
            self.assertIn('bbox-report.html', html)
            self.assertNotIn('逐像素差异图', html)

            # bbox-summary.json takes precedence when present.
            (out / 'bbox-summary.json').write_text(json.dumps({
                'status': 'WARN',
                'cases': {
                    '01': {
                        'mode': 'compare',
                        'status': 'WARN',
                        'summary': {
                            'matchedCount': 5, 'passCount': 4, 'warnCount': 1, 'failCount': 0,
                            'missingCriticalCount': 0, 'maxEdgeDelta': 6.0, 'meanIoU': 0.91,
                            'nativeViolations': 0,
                        },
                    },
                },
            }), 'utf8')
            self.assertEqual(compare(out)['01']['status'], 'WARN')

            # Unexpected child process fails runtime check across all cases.
            jobs['native']['created'] = 2
            (out / 'jobs.json').write_text(json.dumps(jobs), 'utf8')
            self.assertEqual(compare(out)['11']['status'], 'FAIL')

    def test_native_checks_pure_bbox_all_eight_cases(self):
        native_checks = guest['native_checks']
        bounds = {
            '04': make_bounds('native', '04', [
                box('region:sidebar', 'region', 'Sidebar', 0, 40, 280, 780, interactive=False),
                box('region:transcript', 'region', '', 280, 80, 1000, 560, interactive=False),
                box('region:composer', 'region', '', 400, 650, 760, 120, interactive=False),
            ]),
            '01': make_bounds('native', '01', [
                box('region:sidebar', 'region', 'Sidebar', 0, 40, 280, 780, interactive=False),
                box('region:main', 'region', '', 280, 40, 1000, 780, interactive=False),
                box('region:composer.card', 'region', '', 424, 390, 712, 120, interactive=False),
                box('control:composer.editor', 'textbox', 'Editor', 420, 400, 700, 52),
                box('control:composer.send', 'button', '发送消息', 1090, 460, 32, 32),
            ]),
            '02': make_bounds('native', '02', [
                box('region:composer', 'region', '', 400, 390, 760, 120, interactive=False),
                box('control:composer.editor', 'textbox', 'Editor', 420, 400, 700, 52),
                box('control:composer.send', 'button', '发送消息', 1090, 460, 32, 32),
            ]),
            '07': make_bounds('native', '07', [box('popup:menu', 'listbox', '触发候选建议', 400, 120, 720, 260, z='popup')]),
            'down': make_bounds('native', 'down', [box('popup:menu', 'listbox', '触发候选建议', 400, 120, 720, 260, z='popup')]),
            'clear': make_bounds('native', 'clear', [box('control:composer.editor', 'textbox', 'Editor', 420, 400, 700, 52)]),
            '08': make_bounds('native', '08', [
                box('control:permission.trigger', 'button', '访问模式，当前：工作区内修改', 470, 460, 132, 28),
                box('popup:permission.menu', 'menu', '仅可查看 工作区内修改 完全权限', 470, 340, 160, 100, z='popup'),
            ]),
            'changed': make_bounds('native', 'changed', [
                box('control:permission.trigger', 'button', '访问模式，当前：仅可查看', 470, 460, 132, 28),
            ]),
            'reopen': make_bounds('native', 'reopen', [
                box('control:permission.trigger', 'button', '访问模式，当前：仅可查看', 470, 460, 132, 28),
                box('popup:permission.menu', 'menu', '仅可查看 工作区内修改 完全权限', 470, 340, 160, 100, z='popup'),
            ]),
            '09': make_bounds('native', '09', [
                box('dialog:settings', 'dialog', '设置', 200, 90, 880, 640, z='dialog', interactive=False),
                box('button:通用', 'button', '通用', 220, 150, 180, 36, z='dialog'),
            ]),
            '10': make_bounds('native', '10', [
                box('region:main', 'region', '', 280, 40, 620, 780, interactive=False),
                box('region:sidebar.right', 'region', 'Right Sidebar', 900, 40, 380, 780, interactive=False),
            ]),
            '11': make_bounds('native', '11', [
                box('slot:left-sidebar-toggle', 'button', '打开侧边栏', 12, 6, 28, 28),
                box('region:composer.card', 'region', '', 214.4, 390, 851.2, 120, interactive=False),
            ]),
            '12': make_bounds('native', '12', [
                box('region:sidebar.files', 'region', 'Files', 709, 80, 580, 620, interactive=False),
                box('button:README.md', 'button', 'README.md', 720, 160, 200, 28),
                box('button:guide.txt', 'button', 'guide.txt', 742, 190, 200, 28),
            ]),
            '13': make_bounds('native', '13', [
                box('region:sidebar.terminal', 'region', '终端', 709, 80, 580, 620, interactive=False),
            ]),
            '14': make_bounds('native', '14', [
                box('region:session.panel', 'region', '会话面板', 980, 120, 280, 320, interactive=False),
            ]),
            '14_closed': make_bounds('native', '14_closed', []),
        }
        self.assertEqual(
            native_checks(bounds),
            {
                '04': True, '01': True, '02': True, '07': True, '08': True,
                '09': True, '10': True, '11': True, '12': True, '13': True, '14': True,
            },
        )

        # Missing settings dialog / right sidebar / uncollapsed left sidebar / broken files/terminal/panel fail cleanly.
        broken = dict(bounds)
        broken['09'] = make_bounds('native', '09', [])
        broken['10'] = make_bounds('native', '10', [box('region:main', 'region', '', 280, 40, 1000, 780, interactive=False)])
        broken['11'] = make_bounds('native', '11', [
            box('region:sidebar', 'region', 'Sidebar', 0, 40, 280, 780, interactive=False),
            box('slot:left-sidebar-toggle', 'button', '收起侧边栏', 12, 6, 28, 28),
        ])
        broken['12'] = make_bounds('native', '12', [
            box('region:sidebar.files', 'region', '读取失败：outside', 709, 80, 580, 620, interactive=False),
        ])
        broken['13'] = make_bounds('native', '13', [])
        broken['14_closed'] = bounds['14']
        res = native_checks(broken)
        self.assertFalse(res['09'])
        self.assertFalse(res['10'])
        self.assertFalse(res['11'])
        self.assertFalse(res['12'])
        self.assertFalse(res['13'])
        self.assertFalse(res['14'])

    def test_native_checks_rejects_bbox_layout_regressions(self):
        native_checks = guest['native_checks']
        base = {
            '04': make_bounds('native', '04', [
                box('region:sidebar', 'region', 'Sidebar', 0, 40, 280, 780, interactive=False),
                box('region:transcript', 'region', '', 280, 80, 1000, 560, interactive=False),
                box('region:composer', 'region', '', 400, 650, 760, 120, interactive=False),
            ]),
            '01': make_bounds('native', '01', [
                box('region:sidebar', 'region', 'Sidebar', 0, 40, 280, 780, interactive=False),
                box('region:main', 'region', '', 280, 40, 1000, 780, interactive=False),
                box('region:composer.card', 'region', '', 424, 390, 712, 120, interactive=False),
                box('control:composer.editor', 'textbox', 'Editor', 420, 400, 700, 52),
                box('control:composer.send', 'button', '发送消息', 1090, 460, 32, 32),
            ]),
            '02': make_bounds('native', '02', [
                box('region:composer', 'region', '', 400, 390, 760, 120, interactive=False),
                box('control:composer.editor', 'textbox', 'Editor', 420, 400, 700, 52),
                box('control:composer.send', 'button', '发送消息', 1090, 460, 32, 32),
            ]),
            '07': make_bounds('native', '07', [box('popup:menu', 'listbox', '触发候选建议', 400, 120, 720, 260, z='popup')]),
            'down': make_bounds('native', 'down', [box('popup:menu', 'listbox', '触发候选建议', 400, 120, 720, 260, z='popup')]),
            'clear': make_bounds('native', 'clear', [box('control:composer.editor', 'textbox', 'Editor', 420, 400, 700, 52)]),
            '08': make_bounds('native', '08', [
                box('control:permission.trigger', 'button', '访问模式，当前：工作区内修改', 470, 460, 132, 28),
                box('popup:permission.menu', 'menu', '仅可查看 工作区内修改 完全权限', 470, 340, 160, 100, z='popup'),
            ]),
            'changed': make_bounds('native', 'changed', [
                box('control:permission.trigger', 'button', '访问模式，当前：仅可查看', 470, 460, 132, 28),
            ]),
            'reopen': make_bounds('native', 'reopen', [
                box('control:permission.trigger', 'button', '访问模式，当前：仅可查看', 470, 460, 132, 28),
                box('popup:permission.menu', 'menu', '仅可查看 工作区内修改 完全权限', 470, 340, 160, 100, z='popup'),
            ]),
            '09': make_bounds('native', '09', [
                box('dialog:settings', 'dialog', '设置', 200, 90, 880, 640, z='dialog', interactive=False),
                box('button:通用', 'button', '通用', 220, 150, 180, 36, z='dialog'),
            ]),
            '10': make_bounds('native', '10', [
                box('region:main', 'region', '', 280, 40, 620, 780, interactive=False),
                box('region:sidebar.right', 'region', 'Right Sidebar', 900, 40, 380, 780, interactive=False),
            ]),
            '11': make_bounds('native', '11', [
                box('slot:left-sidebar-toggle', 'button', '打开侧边栏', 12, 6, 28, 28),
                box('region:composer.card', 'region', '', 214.4, 390, 851.2, 120, interactive=False),
            ]),
            '12': make_bounds('native', '12', [
                box('region:sidebar.files', 'region', 'Files', 709, 80, 580, 620, interactive=False),
                box('button:README.md', 'button', 'README.md', 720, 160, 200, 28),
                box('button:guide.txt', 'button', 'guide.txt', 742, 190, 200, 28),
            ]),
            '13': make_bounds('native', '13', [
                box('region:sidebar.terminal', 'region', '终端', 709, 80, 580, 620, interactive=False),
            ]),
            '14': make_bounds('native', '14', [
                box('region:session.panel', 'region', '会话面板', 980, 120, 280, 74, interactive=False),
            ]),
            '14_closed': make_bounds('native', '14_closed', []),
        }
        regressed = dict(base)
        regressed['01'] = make_bounds('native', '01', [
            box('region:sidebar', 'region', 'Sidebar', 0, 40, 280, 780, interactive=False),
            box('region:main', 'region', '', 280, 40, 1000, 780, interactive=False),
            box('region:composer.card', 'region', '', 440, 390, 680, 120, interactive=False),
            box('control:composer.editor', 'textbox', 'Editor', 420, 400, 700, 52),
            box('control:composer.send', 'button', '发送消息', 1090, 460, 32, 32),
        ])
        regressed['09'] = make_bounds('native', '09', [
            box('dialog:settings', 'dialog', '设置', 200, 110, 880, 640, z='dialog', interactive=False),
            box('button:通用', 'button', '通用', 220, 170, 180, 36, z='dialog'),
        ])
        regressed['11'] = make_bounds('native', '11', [
            box('slot:left-sidebar-toggle', 'button', '打开侧边栏', 12, 6, 28, 28),
            box('region:composer.card', 'region', '', 250, 390, 780, 120, interactive=False),
        ])
        regressed['14'] = make_bounds('native', '14', [
            box('region:session.panel', 'region', '会话面板', 980, 120, 280, 45.71, interactive=False),
        ])
        res = native_checks(regressed)
        self.assertFalse(res['01'])
        self.assertFalse(res['09'])
        self.assertFalse(res['11'])
        self.assertFalse(res['14'])


if __name__ == '__main__':
    unittest.main()
