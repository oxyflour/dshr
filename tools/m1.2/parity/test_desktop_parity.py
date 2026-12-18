import json
import runpy
import tempfile
import unittest
from pathlib import Path

from PIL import Image, ImageDraw

report = runpy.run_path(str(Path(__file__).with_name('desktop-parity-report.py')))
guest = runpy.run_path(str(Path(__file__).with_name('desktop-parity-guest.py')))


class Parity(unittest.TestCase):
    def test_catalog_lifetime(self):
        events = [[0, 'start', 1, 'dshr.exe'], [40, 'start', 2, 'DeepSeek Harness.exe', 'node-executor'],
                  [50, 'exit', 2], [80, 'exit', 1]]
        native = dict(created=2, activeAtDrain=0, events=events,
                      observation={'elapsedMs': {'slashKey': 35, 'permissionClick': 60}})
        self.assertTrue(report['runtime_ok'](native))
        for start, role in [(15, 'node-executor'), (40, 'forbidden'), (40, 'unknown')]:
            events[1][0], events[1][-1] = start, role
            self.assertFalse(report['runtime_ok'](native))

    def test_batch(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            compare = report['compare']
            self.assertEqual(compare(out)['01']['status'], 'UNVERIFIED')
            checks = dict.fromkeys(report['CASES'], True)
            jobs = {engine: {'observation': {'checks': checks.copy()}} for engine in ('native', 'original')}
            jobs['native'].update(created=1, activeAtDrain=0, events=[[0,'start',1,'dshr.exe'], [5,'exit',1]])
            jobs['native']['observation']['checks']['02'] = False
            (out / 'jobs.json').write_text(json.dumps(jobs))
            im = Image.new('RGB', (960, 640), 'white')
            ImageDraw.Draw(im).text((10, 10), 'Desktop', fill='black')
            for case in ('01', '02', '07'):
                for engine in jobs:
                    im.save(out / f'{engine}-{case}.png')
            for engine in jobs:
                for step in ['down', 'clear']:
                    im.save(out / f'{engine}-{step}.png')
            ImageDraw.Draw(im).rectangle((100, 100, 175, 175), fill='black')
            im.save(out / 'native-07.png')
            result = compare(out)
            self.assertEqual(result['01']['status'], 'PASS')
            self.assertEqual(result['02']['status'], 'FAIL')
            self.assertEqual(result['07']['status'], 'FAIL')
            self.assertEqual(result['04']['status'], 'UNVERIFIED')
            (out / 'native-down.png').unlink()
            self.assertEqual(compare(out)['07']['status'], 'UNVERIFIED')
            jobs['native']['created'] = 2
            (out / 'jobs.json').write_text(json.dumps(jobs))
            self.assertEqual(compare(out)['01']['status'], 'FAIL')

    def test_bbox_pair_optional_and_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            orig = {
                'schemaVersion': 1,
                'engine': 'original',
                'case': '01',
                'viewport': {'width': 960, 'height': 640, 'scale': 1},
                'boxes': [
                    {'key': 'region:composer', 'role': 'region', 'rect': {'x': 100, 'y': 500, 'width': 700, 'height': 100}, 'visible': True},
                    {'key': 'control:composer.send', 'role': 'button', 'rect': {'x': 750, 'y': 550, 'width': 34, 'height': 34}, 'visible': True},
                ],
            }
            nat = {
                'schemaVersion': 1,
                'engine': 'native',
                'case': '01',
                'viewport': {'width': 960, 'height': 640, 'scale': 1},
                'boxes': [
                    {'key': 'region:composer', 'role': 'region', 'rect': {'x': 100, 'y': 520, 'width': 700, 'height': 100}, 'visible': True},
                ],
            }
            (out / 'original-01-bounds.json').write_text(json.dumps(orig), 'utf8')
            (out / 'native-01-bounds.json').write_text(json.dumps(nat), 'utf8')
            pair = report['compare_bbox_pair'](out / 'original-01-bounds.json', out / 'native-01-bounds.json')
            self.assertEqual(pair['status'], 'FAIL')
            self.assertEqual(pair['missingCritical'], 1)
            self.assertGreaterEqual(pair['maxEdgeDelta'], 20.0)
            result = report['compare'](out)
            self.assertEqual(result['01']['bbox']['status'], 'FAIL')
            self.assertIn('bbox', result['01'])
            self.assertNotIn('bbox', result['02'])

    def test_native_checks_semantic(self):
        native_checks = guest['native_checks']
        base = Image.new('RGB', (1780, 988), (255, 255, 255))

        def make_frames():
            frames = {n: base.copy() for n in ('04', '01', '02', '07', 'down', 'clear', '08', 'changed', 'reopen')}
            draw = ImageDraw.Draw(frames['04'])
            draw.rectangle((400, 350, 700, 500), fill=(20, 20, 20))
            draw.rectangle((24, 430, 56, 480), fill=(30, 30, 30))

            ImageDraw.Draw(frames['01']).rectangle((650, 340, 800, 410), fill=(25, 25, 25))
            ImageDraw.Draw(frames['01']).ellipse((1422, 654, 1478, 710), fill=(180, 200, 245))

            frames['02'] = frames['01'].copy()
            ImageDraw.Draw(frames['02']).rectangle((280, 540, 420, 590), fill=(25, 25, 25))
            ImageDraw.Draw(frames['02']).ellipse((1422, 654, 1478, 710), fill=(65, 118, 230))
            ImageDraw.Draw(frames['02']).rectangle((1448, 666, 1452, 698), fill=(255, 255, 255))

            frames['07'] = frames['01'].copy()
            ImageDraw.Draw(frames['07']).rectangle((280, 80, 1500, 470), fill=(250, 250, 250))
            ImageDraw.Draw(frames['07']).rectangle((290, 117, 1490, 174), fill=(235, 238, 242))

            frames['down'] = frames['01'].copy()
            ImageDraw.Draw(frames['down']).rectangle((280, 80, 1500, 470), fill=(250, 250, 250))
            ImageDraw.Draw(frames['down']).rectangle((290, 177, 1490, 235), fill=(235, 238, 242))

            frames['clear'] = frames['01'].copy()

            frames['08'] = frames['clear'].copy()
            ImageDraw.Draw(frames['08']).rectangle((360, 518, 640, 650), fill=(230, 230, 230))
            ImageDraw.Draw(frames['08']).rectangle((600, 595, 620, 615), fill=(40, 40, 40))

            frames['changed'] = frames['clear'].copy()
            ImageDraw.Draw(frames['changed']).rectangle((380, 670, 520, 695), fill=(50, 50, 50))

            frames['reopen'] = frames['changed'].copy()
            ImageDraw.Draw(frames['reopen']).rectangle((360, 518, 640, 650), fill=(230, 230, 230))
            ImageDraw.Draw(frames['reopen']).rectangle((600, 535, 620, 555), fill=(40, 40, 40))
            return frames

        frames = make_frames()
        bounds = {
            '01': {'viewport': {'scale': 1.75}, 'boxes': [
                {'key': 'control:permission.trigger', 'rect': {'x': 205.0, 'y': 376.0, 'width': 132.0, 'height': 28.0}},
            ]},
            '02': {'viewport': {'scale': 1.75}, 'boxes': [
                {'key': 'control:composer.send', 'rect': {'x': 812.57, 'y': 373.71, 'width': 32.0, 'height': 32.0}},
            ]},
            '07': {'viewport': {'scale': 1.75}, 'boxes': [{'key': 'popup:menu', 'rect': {'x': 157.0, 'y': 44.0, 'width': 702.0, 'height': 228.0}}]},
            '08': {'viewport': {'scale': 1.75}, 'boxes': [{'key': 'popup:permission.menu', 'rect': {'x': 205.0, 'y': 296.0, 'width': 160.0, 'height': 76.0}}]},
        }
        self.assertEqual(native_checks(frames, bounds), {'04': True, '01': True, '02': True, '07': True, '08': True})
        self.assertEqual(native_checks(frames), {'04': True, '01': True, '02': True, '07': True, '08': True})

        bad_send = make_frames()
        ImageDraw.Draw(bad_send['02']).ellipse((1422, 654, 1478, 710), fill=(180, 200, 245))
        self.assertFalse(native_checks(bad_send, bounds)['02'])

        bad_down = make_frames()
        bad_down['down'] = bad_down['07'].copy()
        self.assertFalse(native_checks(bad_down, bounds)['07'])

        bad_trigger = make_frames()
        bad_trigger['changed'] = bad_trigger['clear'].copy()
        self.assertFalse(native_checks(bad_trigger, bounds)['08'])

        bad_reopen = make_frames()
        bad_reopen['reopen'] = bad_reopen['08'].copy()
        self.assertFalse(native_checks(bad_reopen, bounds)['08'])

    def test_native_checks_high_resolution(self):
        native_checks = guest['native_checks']
        base = Image.new('RGB', (2256, 1368), (255, 255, 255))
        frames = {n: base.copy() for n in ('04', '01', '02', '07', 'down', 'clear', '08', 'changed', 'reopen')}
        ImageDraw.Draw(frames['04']).rectangle((500, 400, 900, 620), fill=(20, 20, 20))
        ImageDraw.Draw(frames['04']).rectangle((300, 520, 340, 590), fill=(30, 30, 30))

        ImageDraw.Draw(frames['01']).rectangle((820, 420, 1020, 510), fill=(25, 25, 25))
        ImageDraw.Draw(frames['01']).ellipse((1820, 980, 1876, 1036), fill=(180, 200, 245))

        frames['02'] = frames['01'].copy()
        ImageDraw.Draw(frames['02']).rectangle((400, 820, 560, 880), fill=(25, 25, 25))
        ImageDraw.Draw(frames['02']).ellipse((1820, 980, 1876, 1036), fill=(65, 118, 230))
        ImageDraw.Draw(frames['02']).rectangle((1846, 992, 1850, 1024), fill=(255, 255, 255))

        frames['07'] = frames['01'].copy()
        ImageDraw.Draw(frames['07']).rectangle((340, 120, 1920, 600), fill=(250, 250, 250))
        ImageDraw.Draw(frames['07']).rectangle((360, 160, 1900, 218), fill=(235, 238, 242))

        frames['down'] = frames['01'].copy()
        ImageDraw.Draw(frames['down']).rectangle((340, 120, 1920, 600), fill=(250, 250, 250))
        ImageDraw.Draw(frames['down']).rectangle((360, 220, 1900, 278), fill=(235, 238, 242))

        frames['clear'] = frames['01'].copy()

        frames['08'] = frames['clear'].copy()
        ImageDraw.Draw(frames['08']).rectangle((480, 790, 780, 930), fill=(230, 230, 230))
        ImageDraw.Draw(frames['08']).rectangle((740, 875, 760, 895), fill=(40, 40, 40))

        frames['changed'] = frames['clear'].copy()
        ImageDraw.Draw(frames['changed']).rectangle((500, 990, 650, 1020), fill=(50, 50, 50))

        frames['reopen'] = frames['changed'].copy()
        ImageDraw.Draw(frames['reopen']).rectangle((480, 790, 780, 930), fill=(230, 230, 230))
        ImageDraw.Draw(frames['reopen']).rectangle((740, 815, 760, 835), fill=(40, 40, 40))

        bounds = {
            '01': {'viewport': {'scale': 1.75}, 'boxes': [
                {'key': 'region:main', 'rect': {'x': 160.0, 'y': 30.0, 'width': 1120.0, 'height': 740.0}},
                {'key': 'control:permission.trigger', 'rect': {'x': 275.0, 'y': 565.0, 'width': 132.0, 'height': 28.0}},
                {'key': 'control:composer.editor', 'rect': {'x': 220.0, 'y': 460.0, 'width': 120.0, 'height': 50.0}},
            ]},
            '02': {'viewport': {'scale': 1.75}, 'boxes': [
                {'key': 'control:composer.send', 'rect': {'x': 1040.0, 'y': 560.0, 'width': 32.0, 'height': 32.0}},
                {'key': 'control:composer.editor', 'rect': {'x': 220.0, 'y': 460.0, 'width': 120.0, 'height': 50.0}},
            ]},
            '04': {'viewport': {'scale': 1.75}, 'boxes': [
                {'key': 'region:main', 'rect': {'x': 160.0, 'y': 30.0, 'width': 1120.0, 'height': 740.0}},
            ]},
            '07': {'viewport': {'scale': 1.75}, 'boxes': [
                {'key': 'popup:slash.menu', 'rect': {'x': 194.0, 'y': 68.0, 'width': 900.0, 'height': 274.0}},
            ]},
            '08': {'viewport': {'scale': 1.75}, 'boxes': [
                {'key': 'popup:permission.menu', 'rect': {'x': 275.0, 'y': 450.0, 'width': 170.0, 'height': 80.0}},
            ]},
        }
        self.assertEqual(native_checks(frames, bounds), {'04': True, '01': True, '02': True, '07': True, '08': True})


if __name__ == '__main__':
    unittest.main()
