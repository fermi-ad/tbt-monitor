#!/usr/bin/env python3
"""S2.1 phase-model fits of the S1.4 unwrapped phase.

    stage2_phase_models.py --input DIR --output DIR [--bootstrap 200]

Per shot and plane, the gated residual phase in results/phasor.npz is fitted with
weights 1/sigma_phi^2 (proportional to the betatron amplitude squared) to

    spline   a cubic spline in phase with knots every 128 turns; its derivative is the tune
    settle   Q(t) = Q_inf + (c0 + c1 u) exp(-u/tau), u = t - t0, constant before t0

The plan's form Q_inf + a exp(-t/tau1) + b exp(-t/tau2) is fitted to the ensemble
curve for the record. On this data its two time constants converge with large
opposite amplitudes, which is the `settle` form above: one time constant, an
overshoot term c1 and a start delay. The ensemble-median tune curve over turns
2-2,049 (S1.4 where it has support, the 128-turn spectra beyond) is fitted with a
bootstrap over shots for the covariance. A term periodic at the envelope period is
added and kept only if it passes a 3 sigma test. Time t is the array index; turn
label = t + 1.
"""
import argparse
import json
import warnings
from pathlib import Path

import numpy as np
import pandas as pd
from scipy.optimize import least_squares

import transient_lib as T
from report import clean, write_json

BOOTSTRAP_SEED = 20261122
N_BOOT = 200
KNOT_STEP = 128
MAX_GAP, MIN_SEGMENT = 16, 32            # masked gaps longer than MAX_GAP start a new phase offset
GRID = np.arange(5, 1025, 8)             # array indexes where the spline tune is reported
CHI2_3SIGMA_2DOF = 11.83
LOWER = dict(tau=10.0, tau1=10.0, tau2=10.0, t0=0.0)
UPPER = dict(tau=3000.0, tau1=1e5, tau2=1e5, t0=300.0)
SCALE = dict(q_inf=1e-3, a=1e-3, b=1e-3, c0=1e-3, c1=1e-5, tau=100.0, tau1=100.0, tau2=1000.0, t0=50.0, c=1e-4, s=1e-4)


# ---- models --------------------------------------------------------------------------------------------------

def periodic(t, c, s, period):
    return c * np.cos(2 * np.pi * t / period) + s * np.sin(2 * np.pi * t / period)


def tune_step(t, q_inf, a, b, tau1, tau2):
    """The plan's step-and-settle form."""
    return q_inf + a * np.exp(-t / tau1) + b * np.exp(-t / tau2)


def tune_settle(t, q_inf, c0, c1, tau, t0, c=0.0, s=0.0, period=1.0):
    u = np.clip(t - t0, 0, None)
    return q_inf + (c0 + c1 * u) * np.exp(-u / tau) + periodic(t, c, s, period)


def phase_settle(t, q_inf, c0, c1, tau, t0, c=0.0, s=0.0, period=1.0):
    """2 pi times the integral of tune_settle, up to a constant; q_inf is given relative to the reference tune."""
    u = t - t0
    up = np.clip(u, 0, None)
    e = np.exp(-up / tau)
    core = q_inf * u + c0 * np.clip(u, None, 0) + c0 * tau * (1 - e) + c1 * (tau**2 - tau * (up + tau) * e)
    return 2 * np.pi * core + period * (c * np.sin(2 * np.pi * t / period) - s * np.cos(2 * np.pi * t / period))


def settle_features(par):
    """Peak of the settle curve relative to the level before t0, and the net shift it settles to."""
    out = dict(net_shift=-par['c0'])
    if par['c1'] != 0:
        u = par['tau'] - par['c0'] / par['c1']
        out.update(peak_turn_1=par['t0'] + u + 1, peak_shift=(par['c0'] + par['c1'] * u) * np.exp(-u / par['tau']) - par['c0'])
    return out


def segments(good):
    """Segment number per turn (-1 outside): runs of gated turns, bridging masked gaps up to MAX_GAP."""
    seg = np.full(len(good), -1)
    idx = np.flatnonzero(good)
    if len(idx) == 0:
        return seg
    k = 0
    for group in np.split(idx, np.flatnonzero(np.diff(idx) > MAX_GAP) + 1):
        if len(group) >= MIN_SEGMENT:
            seg[group[0]:group[-1] + 1] = k
            k += 1
    return seg


def offsets_out(resid, w, seg):
    """Remove the weighted mean per segment: the free phase offset of each segment."""
    out = resid.copy()
    for k in np.unique(seg):
        m = seg == k
        out[m] -= np.sum(w[m] * resid[m]) / np.sum(w[m])
    return out


def spline_columns(t, knots, derivative=False):
    u = (t - 1) / 1024.0
    if derivative:
        cols = [np.ones_like(u), 2 * u, 3 * u**2] + [3 * np.clip(u - (k - 1) / 1024.0, 0, None)**2 for k in knots]
        return np.column_stack(cols) / 1024.0
    return np.column_stack([u, u**2, u**3] + [np.clip(u - (k - 1) / 1024.0, 0, None)**3 for k in knots])


def fit_spline(t, phase, sigma, seg):
    knots = [k for k in range(1 + KNOT_STEP, 1025, KNOT_STEP) if t.min() + MIN_SEGMENT < k < t.max() - MIN_SEGMENT]
    onehot = (seg[:, None] == np.unique(seg)[None, :]).astype(float)
    x = np.column_stack((onehot, spline_columns(t, knots))) / sigma[:, None]
    cov = np.linalg.pinv(x.T @ x)
    beta = cov @ (x.T @ (phase / sigma))
    chi2 = float(np.sum((phase / sigma - x @ beta)**2))
    n_off = onehot.shape[1]
    return dict(knots=knots, beta=beta[n_off:], cov=cov[n_off:, n_off:], chi2=chi2, dof=len(t) - x.shape[1])


def solve(resid, start, free):
    sol = least_squares(resid, [start[k] for k in free], x_scale=[SCALE[k] for k in free], max_nfev=400,
                        bounds=([LOWER.get(k, -np.inf) for k in free], [UPPER.get(k, np.inf) for k in free]))
    return sol


def fit_phase(t, phase, sigma, seg, start, free, fixed, period):
    """Weighted nonlinear fit of the settle model to the phase; `free` names the parameters that vary."""
    w = 1 / sigma**2

    def resid(x):
        par = {**fixed, **dict(zip(free, x))}
        return offsets_out(phase - phase_settle(t, **par, period=period), w, seg) / sigma
    sol = solve(resid, start, free)
    cov = np.linalg.pinv(sol.jac.T @ sol.jac)
    return dict(par=dict(zip(free, sol.x)), se=dict(zip(free, np.sqrt(np.diag(cov)))),
                chi2=float(2 * sol.cost), dof=len(t) - len(free) - len(np.unique(seg)))


def fit_curve(model, centers, values, se, start, free, fixed, period=None):
    """Weighted fit of a tune model to an ensemble curve of window-center values."""
    extra = {} if period is None else dict(period=period)

    def resid(x):
        return (values - model(centers - 1, **fixed, **dict(zip(free, x)), **extra)) / se
    sol = solve(resid, start, free)
    return dict(zip(free, sol.x)), float(2 * sol.cost)



PERIOD_TERMS = ('revival_turn', 'minima_spacing')
SHOT_COLUMNS = ('target_ms', 'panel', 'plane', 'n_channels', 'q_ref', 'flagged', 'n_turns', 'n_segments', 'last_turn_1',
                'spline_chi2_per_dof', 'settle_chi2_per_dof', 'q_inf', 'c0', 'c1', 'tau', 't0', 'q_inf_se', 'c0_se',
                'c1_se', 'tau_se', 't0_se', 'net_shift', 'peak_turn_1', 'peak_shift',
                *(f'{term}_{metric}' for term in PERIOD_TERMS for metric in ('c', 's', 'chi2_drop')))
CURVE_COLUMNS = ('plane', 'quantity', 'center_turn_1', 'n', 'median', 'se', 'model_plan_step', 'model_settle',
                 *(f'model_settle_periodic_{term}' for term in PERIOD_TERMS), 'q25', 'q75')


def periodic_statistic(vec, covariance):
    """The two-degree-of-freedom test requires two independent quadratures."""
    if not np.isfinite(covariance).all() or np.linalg.matrix_rank(covariance) < 2:
        return None
    return float(vec @ np.linalg.solve(covariance, vec))


def ensemble_models(p, pt, sd, tm, flagged, min_s14, min_s13, periods, rng, n_boot, curve_rows):
    good = pt[(pt.plane == p) & pt.passed & (pt.window_turns == 64) & ~pt.target_ms.isin(tm[flagged])]
    p64 = good.pivot(index='target_ms', columns='center_turn_1', values='q_phase').reindex(tm)
    s128 = sd[(sd.plane == p) & (sd.window_turns == 128)].pivot(index='target_ms', columns='center_turn_1', values='q').reindex(tm)
    use64 = p64.columns[(p64.notna().sum() >= min_s14).to_numpy()]
    last = use64.max() if len(use64) else -np.inf
    use128 = s128.columns[((s128.notna().sum() >= min_s13) & (s128.columns > last + 32)).to_numpy()]
    table = np.column_stack((p64[use64].to_numpy(float), s128[use128].to_numpy(float)))
    centers = np.concatenate((use64.to_numpy(float), use128.to_numpy(float)))
    count = np.isfinite(table).sum(axis=0)
    if len(centers) == 0:
        return dict(status='insufficient_support', points=0), None
    median = np.nanmedian(table, axis=0)
    se = 1.2533 * (np.nanquantile(table, 0.75, axis=0) - np.nanquantile(table, 0.25, axis=0)) / 1.349 / np.sqrt(count)
    positive = np.isfinite(se) & (se > 0)
    if positive.sum() <= 5:
        for c, n, m, e in zip(centers, count, median, se):
            curve_rows.append(dict(plane=p, quantity='ensemble_tune', center_turn_1=c, n=int(n), median=m, se=e))
        return dict(status='insufficient_support', points=int(positive.sum())), None
    centers, count, median, se = centers[positive], count[positive], median[positive], se[positive]
    table = table[:, positive]
    sign = 1.0 if p == 'H' else -1.0
    base = ['q_inf', 'c0', 'c1', 'tau', 't0']
    start = dict(q_inf=median[-1], c0=median[0] - median[-1], c1=sign * 3e-5, tau=350.0, t0=100.0, c=0.0, s=0.0,
                 a=-sign * 0.010, b=sign * 0.004, tau1=120.0, tau2=2500.0)
    plan_free = ['q_inf', 'a', 'b', 'tau1', 'tau2']
    plan_par, plan_chi2 = fit_curve(tune_step, centers, median, se, start, plan_free, {})
    fits = {}
    par, chi2 = fit_curve(tune_settle, centers, median, se, start, base, dict(c=0.0, s=0.0), 1.0)
    fits['settle'] = dict(par={**par, 'c': 0.0, 's': 0.0}, chi2=chi2, free=base, period=1.0)
    for label, period in periods.items():
        if len(centers) <= len(base) + 2:
            continue
        par, chi2 = fit_curve(tune_settle, centers, median, se, {**start, **fits['settle']['par']}, base + ['c', 's'], {}, period)
        fits[f'settle_periodic_{label}'] = dict(par=par, chi2=chi2, free=base + ['c', 's'], period=period)
    boots = {name: [] for name in fits}
    feats = []
    for _ in range(n_boot):
        pick = rng.integers(0, len(tm), len(tm))
        med_b = np.nanmedian(table[pick], axis=0)
        ok = np.isfinite(med_b)
        for name, f in fits.items():
            if ok.sum() <= len(f['free']):
                continue
            fixed = {k2: v for k2, v in f['par'].items() if k2 not in f['free']}
            par, _ = fit_curve(tune_settle, centers[ok], med_b[ok], se[ok], f['par'], f['free'], fixed, f['period'])
            boots[name].append([par[k2] for k2 in f['free']])
            if name == 'settle':
                feats.append(settle_features(par))
    print(p, 'ensemble fits done', flush=True)
    ensemble = dict(plan_step=dict(
        parameters={k: float(v) for k, v in plan_par.items()}, chi2_per_dof=plan_chi2 / (len(centers) - 5),
        rms_residual=float(np.sqrt(np.mean((median - tune_step(centers - 1, **plan_par))**2))),
        max_abs_residual=float(np.max(np.abs(median - tune_step(centers - 1, **plan_par)))),
        note='no start delay; when tau1 and tau2 converge with opposite amplitudes the form reduces to (c0 + c1 t) exp(-t/tau)'))
    for name, f in fits.items():
        b = np.array(boots[name])
        cov = (np.cov(b.T) if len(b) >= 2 else np.full((len(f['free']), len(f['free'])), np.nan))
        scale = np.sqrt(np.outer(np.diag(cov), np.diag(cov)))
        corr = np.divide(cov, scale, where=scale > 0, out=np.full_like(cov, np.nan))
        resid = median - tune_settle(centers - 1, **f['par'], period=f['period'])
        entry = dict(bootstrap_replicates=int(len(b)), parameters={k: dict(value=float(f['par'][k]), se=float(np.sqrt(cov[i, i]))) for i, k in enumerate(f['free'])},
                     correlation={f"{f['free'][i]}~{f['free'][j]}": float(corr[i, j]) for i in range(len(f['free']))
                                  for j in range(i + 1, len(f['free']))},
                     chi2_per_dof=f['chi2'] / (len(centers) - len(f['free'])), points=int(len(centers)),
                     rms_residual=float(np.sqrt(np.mean(resid**2))), max_abs_residual=float(np.max(np.abs(resid))),
                     max_abs_residual_turn=float(centers[np.argmax(np.abs(resid))]))
        if name == 'settle':
            value = settle_features(f['par'])
            entry['derived'] = {k: dict(value=float(v), se=float(np.std([x[k] for x in feats if k in x]))) for k, v in value.items()}
            entry['tau_ms'] = float(f['par']['tau'] * 1.69e-3)
            entry['t0_ms'] = float(f['par']['t0'] * 1.69e-3)
        else:
            i = [f['free'].index('c'), f['free'].index('s')]
            vec = np.array([f['par']['c'], f['par']['s']])
            t2 = periodic_statistic(vec, cov[np.ix_(i, i)])
            crest = (np.arctan2(vec[1], vec[0]) / (2 * np.pi) * f['period']) % f['period']
            entry.update(period_turns=f['period'], periodic_amplitude=float(np.hypot(*vec)),
                         periodic_amplitude_boot_sd=float(np.hypot(b[:, i[0]], b[:, i[1]]).std()) if len(b) >= 2 else None,
                         crest_turns_1=[float(crest + 1), float(crest + 1 + f['period'])],
                         t2_2dof=t2, passes_3sigma=bool(t2 > CHI2_3SIGMA_2DOF) if t2 is not None else None,
                         chi2_per_dof_without_term=fits['settle']['chi2'] / (len(centers) - 5))
        ensemble[name] = entry
    for c, n, m, e in zip(centers, count, median, se):
        curve_rows.append(dict(plane=p, quantity='ensemble_tune', center_turn_1=c, n=int(n), median=m, se=e,
                               model_plan_step=float(tune_step(c - 1, **plan_par)),
                               **{f'model_{k}': float(tune_settle(c - 1, **f['par'], period=f['period'])) for k, f in fits.items()}))

    return ensemble, fits['settle']['par']


def run(input_dir, output_dir, *, n_boot=N_BOOT):
    if n_boot < 2:
        raise ValueError('bootstrap requires at least two replicates')
    with warnings.catch_warnings():
        warnings.filterwarnings('ignore', category=RuntimeWarning, message='All-NaN slice encountered|Mean of empty slice')
        return _run(Path(input_dir), Path(output_dir), n_boot)


def _run(input_dir, output_dir, n_boot):
    output_dir.mkdir(exist_ok=True, parents=True)
    rng = np.random.default_rng(BOOTSTRAP_SEED)
    with np.load(input_dir / 'phasor.npz') as archive:
        needed = ['target_ms', 'panel', 'turn_1'] + [f'{key}_{plane}' for plane in T.PLANES for key in ('good', 'amp', 'phase')]
        ph = {k: archive[k] for k in needed}
    sh = pd.read_csv(input_dir / 'shots.csv')
    pt = pd.read_csv(input_dir / 'phase_tune.csv', low_memory=False)
    sd = pd.read_csv(input_dir / 'spectral_dense.csv', low_memory=False)
    curves_s1 = pd.read_csv(input_dir / 'ensemble_curves.csv')
    stage1 = json.loads((input_dir / 'stage1_summary.json').read_text())
    tm, panel = ph['target_ms'], ph['panel']
    n_shots = len(tm)
    t_all = ph['turn_1'].astype(float) - 1
    summary, curve_rows, shot_rows = {}, [], []

    # Use Stage 1's center support for spectral estimates. Require at least
    # three eighths of the cohort for phase estimates (100 of the reference 266).
    min_s13 = int(stage1.get('minimum_support', min(30, max(3, int(np.ceil(n_shots / 4))))))
    min_s14 = max(min_s13, int(np.ceil(3 * n_shots / 8)))
    summary['support'] = dict(shots=n_shots, spectral=min_s13, phase=min_s14, bootstrap_replicates=n_boot)
    # envelope period: revival turn from Stage 1, and the spacing of the two horizontal envelope minima
    env = curves_s1[(curves_s1.plane == 'H') & (curves_s1.quantity == 'envelope_s13_64_mm') & (curves_s1.n >= min_s13)]
    env = env.dropna(subset=['median'])
    first_min = env[(env.center_turn_1 > 300) & (env.center_turn_1 < 800)]
    second_min = env[env.center_turn_1 > 1200]
    m1 = float(first_min.center_turn_1[first_min['median'].idxmin()]) if len(first_min) else None
    m2 = float(second_min.center_turn_1[second_min['median'].idxmin()]) if len(second_min) else None
    revival = stage1.get('envelope', {}).get('H', {}).get('per_shot_revival_turn')
    periods = {}
    if revival and len(revival) > 1 and revival[1] is not None and np.isfinite(revival[1]) and revival[1] > 0:
        periods['revival_turn'] = float(revival[1])
    if m1 is not None and m2 is not None:
        periods['minima_spacing'] = m2 - m1
    summary['envelope_period'] = dict(first_minimum_turn=m1, second_minimum_turn=m2, **periods,
                                      second_minimum_mm=float(second_min['median'].min()),
                                      note='horizontal S1.3 64-turn amplitude')

    for p in T.PLANES:
        rows = sh[sh.plane == p].set_index('target_ms').reindex(tm)
        flagged = rows.shot_flags.fillna('').str.contains('lattice_mismatch|no_phasor').to_numpy()

        ensemble, ens = ensemble_models(p, pt, sd, tm, flagged, min_s14, min_s13, periods, rng, n_boot, curve_rows)
        sign = 1.0 if p == 'H' else -1.0

        # ---- per-shot phase fits over turns 2-1,025
        spline_q = np.full((n_shots, len(GRID)), np.nan)
        for i in range(n_shots):
            row = rows.iloc[i]
            phase = ph[f'phase_{p}'][i].astype(float)
            amp = ph[f'amp_{p}'][i].astype(float)
            good_t = ph[f'good_{p}'][i] & np.isfinite(phase) & np.isfinite(amp) & (amp > 0)
            seg_all = segments(good_t)
            use = good_t & (seg_all >= 0)
            out = dict(target_ms=int(tm[i]), panel=panel[i], plane=p, n_channels=int(row.n_channels), q_ref=row.q_first64,
                       flagged=bool(flagged[i]), n_turns=int(use.sum()), n_segments=int(len(np.unique(seg_all[use]))) if use.any() else 0,
                       last_turn_1=int(t_all[use].max() + 1) if use.any() else None)
            scales = [row.s1, row.s2, row.gain_mm, row.noise_scale]
            if flagged[i] or use.sum() < 200 or not np.isfinite(row.q_first64) or not all(np.isfinite(v) and v > 0 for v in scales):
                shot_rows.append(out)
                continue
            noise_z = row.noise_scale * np.sqrt(0.5 * (1 / row.s1**2 + 1 / row.s2**2))
            t, y, seg = t_all[use], phase[use], seg_all[use]
            sigma = noise_z * row.gain_mm / amp[use]
            sp = fit_spline(t, y, sigma, seg)
            inside = (seg_all[GRID - 1] >= 0)
            d = spline_columns(GRID.astype(float), sp['knots'], derivative=True)
            spline_q[i, inside] = row.q_first64 + (d @ sp['beta'])[inside] / (2 * np.pi)
            out.update(spline_chi2_per_dof=sp['chi2'] / sp['dof'])
            overshoot = p == 'H'                              # the vertical span ends before the overshoot can be seen
            if ens is None:
                shot_rows.append(out)
                continue
            start_i = dict(q_inf=ens['q_inf'] - row.q_first64, c0=ens['c0'], c1=ens['c1'] if overshoot else 0.0,
                           tau=ens['tau'] if overshoot else 120.0, t0=ens['t0'], c=0.0, s=0.0)
            shape = ['q_inf', 'c0'] + (['c1'] if overshoot else []) + ['tau', 't0']
            fixed = dict(c=0.0, s=0.0, **({} if overshoot else dict(c1=0.0)))
            m1 = fit_phase(t, y, sigma, seg, start_i, shape, fixed, 1.0)
            out.update(settle_chi2_per_dof=m1['chi2'] / m1['dof'], q_inf=row.q_first64 + m1['par']['q_inf'],
                       **{k: m1['par'][k] for k in shape[1:]}, **{f'{k}_se': m1['se'][k] for k in shape},
                       **{k: float(v) for k, v in settle_features({**fixed, **m1['par']}).items()})
            if p == 'H' and t.max() > 900:
                for label, period in periods.items():
                    m2 = fit_phase(t, y, sigma, seg, {**start_i, **m1['par']}, shape + ['c', 's'], {}, period)
                    out.update({f'{label}_c': m2['par']['c'], f'{label}_s': m2['par']['s'],
                                f'{label}_chi2_drop': m1['chi2'] - m2['chi2']})
            shot_rows.append(out)

        # ---- ensemble of the per-shot spline tunes, and model-free features of the step
        n_ok = np.isfinite(spline_q).sum(axis=0)
        med = np.where(n_ok >= min_s13, np.nanmedian(spline_q, axis=0), np.nan)
        for g, n, m, lo, hi in zip(GRID, n_ok, med, np.nanquantile(spline_q, 0.25, axis=0), np.nanquantile(spline_q, 0.75, axis=0)):
            curve_rows.append(dict(plane=p, quantity='spline_tune', center_turn_1=float(g + 1), n=int(n), median=m, q25=lo, q75=hi))
        ref = curves_s1[(curves_s1.plane == p) & (curves_s1.quantity == 'tune_s14_64') & (curves_s1.n >= min_s14)]
        diff = np.interp(ref.center_turn_1.to_numpy(float), GRID + 1.0, med) - ref['median'].to_numpy(float)
        turns = GRID + 1.0
        ok = np.isfinite(med)
        spline = dict(shots=int(np.isfinite(spline_q).any(axis=1).sum()),
                      chi2_per_dof_median=float(np.nanmedian([r.get('spline_chi2_per_dof', np.nan)
                                                             for r in shot_rows if r['plane'] == p])),
                      max_abs_difference_from_s14_64=float(np.nanmax(np.abs(diff))) if np.isfinite(diff).any() else None)
        summary[p] = dict(ensemble_fit=ensemble, spline=spline)
        if ok.sum() < 2 or not np.any(ok & (turns <= 60)):
            spline['status'] = 'insufficient_support'
            continue
        slope = np.gradient(med[ok], turns[ok])
        k = int(np.argmax(sign * slope[turns[ok] < 500]))
        level0 = float(np.nanmean(med[turns <= 60]))
        onset = float(turns[ok][k] - (med[ok][k] - level0) / slope[k]) if slope[k] else np.nan
        spline.update(initial_level=level0, steepest_turn=float(turns[ok][k]), steepest_slope_per_turn=float(slope[k]),
                      onset_turn_tangent=onset, onset_ms=onset * 1.69e-3,
                      extreme_turn=float(turns[ok][np.argmax(sign * med[ok])]), extreme_shift=float(sign * np.max(sign * med[ok]) - level0))

    shots = pd.DataFrame(shot_rows, columns=SHOT_COLUMNS)
    shots.to_csv(output_dir / 'phase_model_shots.csv', index=False, float_format='%.8g')
    for p in T.PLANES:
        part = shots[(shots.plane == p) & shots.settle_chi2_per_dof.notna()]
        if part.empty:
            summary[p]['per_shot'] = dict(status='insufficient_support', shots_fitted=0)
            continue
        per = {}
        for k in ('tau', 't0', 'c0', 'c1', 'q_inf', 'net_shift', 'peak_shift', 'peak_turn_1'):
            if k in part and part[k].notna().any():
                per[k] = dict(median=float(part[k].median()), shot_sd=float(part[k].std()), q25=float(part[k].quantile(0.25)),
                              q75=float(part[k].quantile(0.75)))
                if f'{k}_se' in part:
                    per[k]['median_fit_se'] = float(part[f'{k}_se'].median())
        per['correlation_tau_t0_across_shots'] = float(part[['tau', 't0']].corr().iloc[0, 1])
        summary[p]['per_shot'] = dict(
            shots_fitted=int(len(part)), span='turns 2-1,025 where the S1.4 gate passes',
            overshoot_term='free' if p == 'H' else 'fixed at zero',
            chi2_per_dof_median=dict(spline=float(part.spline_chi2_per_dof.median()), settle=float(part.settle_chi2_per_dof.median())),
            settle=per)
        if p == 'H':
            tests = {}
            for label, period in periods.items():
                cs = part.reindex(columns=[f'{label}_c', f'{label}_s']).dropna().to_numpy()
                if len(cs) < 3:
                    tests[label] = dict(status='insufficient_support', period_turns=period, shots=int(len(cs)), passes_3sigma=None)
                    continue
                mean, cov = cs.mean(axis=0), np.cov(cs.T) / len(cs)
                t2 = periodic_statistic(mean, cov)
                tests[label] = dict(period_turns=period, shots=int(len(cs)), mean_c=float(mean[0]), mean_s=float(mean[1]),
                                    amplitude=float(np.hypot(*mean)), t2_2dof=t2, passes_3sigma=bool(t2 > CHI2_3SIGMA_2DOF) if t2 is not None else None,
                                    chi2_drop_median=float(part[f'{label}_chi2_drop'].median()))
            summary[p]['per_shot']['periodic_term'] = tests
    curves = pd.DataFrame(curve_rows, columns=CURVE_COLUMNS)
    curves.to_csv(output_dir / 'phase_model_curves.csv', index=False, float_format='%.8g')
    write_json(output_dir / 'phase_model_summary.json', summary)
    return clean(summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--input', type=Path, required=True, help='directory containing Stage 1 tables and phasor.npz')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--bootstrap', type=int, default=N_BOOT, help='number of whole-shot bootstrap replicates')
    args = parser.parse_args()
    summary = run(args.input, args.output, n_boot=args.bootstrap)
    print(json.dumps(summary['support']))


if __name__ == '__main__':
    main()
