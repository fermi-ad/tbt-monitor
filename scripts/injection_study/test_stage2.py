"""Model and output contracts for smaller settings and unavailable BPMs."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import numpy as np
import pandas as pd

import stage2_phase_models as M
import stage2_synthetic as S


class StageTwoTests(unittest.TestCase):
    def test_integrated_phase_has_model_tune(self):
        t = np.linspace(1, 1024, 103)
        args = dict(q_inf=0.002, c0=-0.0045, c1=3e-5, tau=370, t0=109,
                    c=2e-4, s=5e-5, period=1024)
        h = 0.01
        numerical = (M.phase_settle(t + h, **args) - M.phase_settle(t - h, **args)) / (4 * np.pi * h)
        np.testing.assert_allclose(numerical, M.tune_settle(t, **args), atol=1e-12)
        self.assertIsNone(M.periodic_statistic(np.ones(2), np.ones((2, 2))))

    def test_bounded_ensemble(self):
        ids = np.arange(30)
        center = 33.5 + 16 * np.arange(60)
        q = M.tune_settle(center - 1, q_inf=0.65, c0=-0.0045, c1=3e-5, tau=370, t0=109)
        shifts = np.linspace(-0.001, 0.001, len(ids))[:, None]
        frame = pd.DataFrame({'target_ms': np.repeat(ids, len(center)), 'plane': 'H', 'passed': True,
                              'window_turns': 64, 'center_turn_1': np.tile(center, len(ids)),
                              'q_phase': (q + shifts).ravel()})
        spectra = frame.iloc[:0].rename(columns={'q_phase': 'q'})
        curves = []
        ensemble, par = M.ensemble_models('H', frame, spectra, ids, np.zeros(30, bool), 12, 8,
                                          {}, np.random.default_rng(12), 3, curves)
        self.assertEqual(ensemble['settle']['points'], len(center))
        self.assertEqual(set(r['n'] for r in curves), {30})
        self.assertAlmostEqual(par['tau'], 370.0, places=3)
        self.assertAlmostEqual(par['t0'], 109.0, places=3)

    def test_empty_phase_and_short_layout(self):
        with TemporaryDirectory() as temp:
            path = Path(temp)
            # Two BPMs in the layout cannot express the injected faults.
            (path / 'optics.dat').write_text('1 END 10 100 0 100 0 1 0 1 0 0.65 0.73\n')
            (path / 'alignment.csv').write_text('target_ms,plane,bpm,digitizer\n1,H,HP101,A\n1,V,VP102,B\n')
            summary = S.run(path, path, path / 'optics.dat')
            self.assertEqual(summary['status'], 'insufficient_support')
            self.assertEqual(summary['checks_judged'], 0)
            self.assertTrue(pd.read_csv(path / 'synthetic_recovery.csv').empty)

            ph = dict(target_ms=np.array([1]), panel=np.array(['study']), turn_1=np.arange(2, 1026))
            for p in ('H', 'V'):
                ph[f'phase_{p}'] = ph[f'amp_{p}'] = np.full((1, 1024), np.nan)
                ph[f'good_{p}'] = np.zeros((1, 1024), bool)
            np.savez(path / 'phasor.npz', **ph)
            (path / 'stage1_summary.json').write_text(json.dumps({'minimum_support': 3}))
            (path / 'ensemble_curves.csv').write_text('plane,quantity,n,center_turn_1,median\n')
            (path / 'phase_tune.csv').write_text('plane,window_turns,passed,target_ms,center_turn_1,q_phase\n')
            (path / 'spectral_dense.csv').write_text('plane,window_turns,target_ms,center_turn_1,q\n')
            (path / 'shots.csv').write_text('plane,target_ms,shot_flags,n_channels,q_first64,s1,s2,gain_mm,noise_scale\n'
                                           'H,1,no_phasor,0,,,,,\nV,1,no_phasor,0,,,,,\n')
            result = M.run(path, path, n_boot=2)
            for p in ('H', 'V'):
                self.assertEqual(result[p]['ensemble_fit']['status'], 'insufficient_support')
                self.assertEqual(result[p]['per_shot']['shots_fitted'], 0)
                self.assertIsNone(result[p]['spline']['chi2_per_dof_median'])
            self.assertEqual(pd.read_csv(path / 'phase_model_shots.csv').shape, (2, len(M.SHOT_COLUMNS)))
            curves = pd.read_csv(path / 'phase_model_curves.csv')
            self.assertTrue(curves['median'].isna().all())
            self.assertTrue(curves.n.eq(0).all())


if __name__ == '__main__':
    unittest.main()
