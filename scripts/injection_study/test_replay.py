"""Small archive fixture for identity, settings, and insufficient-support regressions."""
from argparse import Namespace
import io
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
from tempfile import TemporaryDirectory
import unittest
import warnings

import numpy as np
import pandas as pd

import captures
import replay
import stage1_analysis
import transient_lib as T


def tiny_spill(path, target):
    """A verified short spill, with two BPMs per plane and no late reference window."""
    payloads = {}
    streams = []
    for i, name in enumerate(('HP101', 'HP103', 'VP102', 'VP104')):
        name_bin = f'payloads/{name}.bin'
        data = np.arange(40, dtype='<f4').tobytes()
        payloads[name_bin] = data
        streams.append(dict(source_id=name, plane=name[0], digitizer=f'digit{i}',
                            sample_count=40, payload_bytes=len(data), payload_file=name_bin,
                            checksum_sha256=captures.digest(data)))
    manifest = dict(target_ms=target, synthetic=False, beam_evidence=dict(passed=True),
                    raw_payload_format='redis_stream_field_underscore_little_endian_f32_bytes',
                    streams=streams, stream_inventory=streams)
    payloads['manifest.json'] = json.dumps(manifest).encode()
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode='w') as package:
        for name, data in payloads.items():
            member = tarfile.TarInfo(name)
            member.size = len(data)
            package.addfile(member, io.BytesIO(data))
    packed = subprocess.run(['zstd', '-qc'], input=raw.getvalue(), stdout=subprocess.PIPE, check=True).stdout
    archive = f'spill_{target}.tar.zst'
    (path / archive).write_bytes(packed)
    row = dict(target_ms=target, file=archive, sha256=captures.digest(packed),
               manifest_sha256=captures.digest(payloads['manifest.json']))
    receipt = dict(**row, verified=True, bytes=len(packed), captured_streams=len(streams))
    (path / (archive + '.receipt.json')).write_text(json.dumps(receipt))
    return row


@unittest.skipUnless(shutil.which('zstd'), 'requires zstd executable')
class ReplayTests(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name)
        self.inventory = self.path / 'inventory.json'
        self.inventory.write_text(json.dumps([tiny_spill(self.path, 1001), tiny_spill(self.path, 1002)]))
        self.settings = self.path / 'settings.csv'
        self.settings.write_text('target_ms,setting,readback\n1002,baseline,1.2\n1001,return,1.0\n')
        self.optics = self.path / 'optics.dat'
        names = ['iBPH101', 'iBPH103', 'iBPV102', 'iBPV104', 'END']
        self.optics.write_text(''.join(f'1 {name} 10 100 0 100 0 1 0 1 0 0.65 0.73\n' for name in names))

    def test_settings_identity(self):
        meta, rows = captures.inputs(self.inventory, self.settings, [self.path])
        self.assertEqual(meta.set_index('target_ms').loc[1001, 'setting'], 'return')
        self.assertEqual(len(rows), 2)
        self.settings.write_text('target_ms,setting\n1001,A\n1001,B\n')
        with self.assertRaisesRegex(ValueError, 'exactly once'):
            captures.inputs(self.inventory, self.settings, [self.path])

    def test_corrupt_archive(self):
        _, records = captures.inputs(self.inventory, self.settings, [self.path])
        records[0][1].path.write_bytes(b'corrupt')
        with self.assertRaises(ValueError):
            captures.capture(records[0])

    def test_sparse_cohort(self):
        _, records = captures.inputs(self.inventory, self.settings, [self.path])
        with warnings.catch_warnings():
            warnings.simplefilter('ignore', RuntimeWarning)
            replay.run(records[:1], T.load_lattice(self.optics), self.path, 1)
            stage1_analysis.run(self.path, self.optics, min_support=3)
        summary = json.loads((self.path / 'stage1_summary.json').read_text(),
                             parse_constant=lambda value: self.fail(f'nonstandard JSON: {value}'))
        self.assertEqual(summary['captures'], {'all': 1})
        self.assertEqual(summary['status_by_plane'], {'H': 'insufficient_support', 'V': 'insufficient_support'})
        self.assertIsNone(summary['acceptance']['S1.3_H']['passed_all_supported'])
        self.assertEqual(summary['orbit']['V']['status'], 'insufficient_support')
        self.assertIsNone(summary['tune']['time_course']['H']['step']['value'])
        shots = pd.read_csv(self.path / 'shots.csv')
        self.assertEqual(shots.shot_flags.tolist(), ['no_phasor', 'no_phasor'])
        self.assertFalse(pd.read_csv(self.path / 'spectral_dense.csv').reliable.any())

    def test_multiple_settings_entrypoint(self):
        from analyze import analyze

        output = self.path / 'results'
        args = Namespace(inventory=self.inventory, settings=self.settings, source=[self.path],
                         optics=self.optics, workers=1, min_support=None, bootstrap=2,
                         synthetic=False, output=output)
        analyze(args)
        index = json.loads((output / 'study.json').read_text())
        for setting in index['settings']:
            folder = output / setting['directory']
            meta = pd.read_csv(folder / 'settings.csv')
            self.assertEqual(meta.setting.tolist(), [setting['setting']])
            self.assertEqual(meta.target_ms.tolist(), [1002 if setting['setting'] == 'baseline' else 1001])
            self.assertEqual(setting['status_by_plane'], {'H': 'insufficient_support', 'V': 'insufficient_support'})
            fits = json.loads((folder / 'phase_model_summary.json').read_text())
            for plane in T.PLANES:
                self.assertEqual(fits[plane]['ensemble_fit']['status'], 'insufficient_support')
        with self.assertRaisesRegex(ValueError, 'empty directory'):
            analyze(args)


if __name__ == '__main__':
    unittest.main()
