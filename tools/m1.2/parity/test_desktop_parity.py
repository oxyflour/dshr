import json
import runpy
import tempfile
import unittest
from pathlib import Path

from PIL import Image, ImageDraw

report = runpy.run_path(str(Path(__file__).with_name('desktop-parity-report.py')))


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


if __name__ == '__main__':
    unittest.main()
