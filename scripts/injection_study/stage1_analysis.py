"""Numerical ensemble summaries, paired-plane ratios, bootstrap regressions and orbit fits."""
import numpy as np
import pandas as pd

import transient_lib as T
from report import write_json

N_BOOT = 1000
MID = (330, 410)                                  # window centers with near-full support in both planes
PEAK = {'H': (480, 620), 'V': (450, 570)}         # window centers around the largest shift
ENVELOPE_EDGE = 8                                 # turns dropped at each end of the S1.4 envelope
def wide(frame, value, index, centers=None):
    table = frame.pivot(index='target_ms', columns='center_turn_1', values=value).reindex(index)
    return table if centers is None else table.reindex(columns=centers)


def stats(table, quantity, plane, n_shots):
    """Median and quartiles per column of a shots x centers table, as long rows."""
    return pd.DataFrame(dict(plane=plane, quantity=quantity, center_turn_1=table.columns.astype(float),
                             n=table.notna().sum().to_numpy(), n_shots=n_shots,
                             q25=table.quantile(0.25).to_numpy(), median=table.median().to_numpy(),
                             q75=table.quantile(0.75).to_numpy()))


def band_mean(table, lo, hi, share=0.6):
    """Per-shot mean over centers in [lo, hi]; missing unless `share` of those windows passed."""
    part = table.loc[:, (table.columns >= lo) & (table.columns <= hi)]
    return part.mean(axis=1).where(part.notna().sum(axis=1) >= share * part.shape[1])


def regress(y, x, label, plane, rows, rng):
    """Least-squares slope of y on x across shots with bootstrap error and a shuffled-pairing control."""
    ok = np.isfinite(y) & np.isfinite(x)
    yy, xx = y[ok].to_numpy(float), x[ok].to_numpy(float)
    if len(xx) < 3 or np.ptp(xx) == 0:
        row = dict.fromkeys(('r', 'slope', 'slope_se_bootstrap', 'shuffled_slope_sd', 'shuffled_p',
                             'x_median', 'x_sd', 'y_median', 'y_sd', 'y_explained_sd'), np.nan)
        row.update(plane=plane, regression=label, n=len(xx), status='insufficient_support')
        rows.append(row)
        return row
    slope = np.polyfit(xx, yy, 1)[0]
    boot = [np.polyfit(xx[i], yy[i], 1)[0] for i in (rng.integers(0, len(xx), len(xx)) for _ in range(N_BOOT)) if np.ptp(xx[i]) > 0]
    shuffled = np.array([np.polyfit(rng.permutation(xx), yy, 1)[0] for _ in range(N_BOOT)])
    row = dict(plane=plane, regression=label, n=int(ok.sum()), status='ok', r=np.corrcoef(xx, yy)[0, 1], slope=slope,
               slope_se_bootstrap=np.std(boot), shuffled_slope_sd=shuffled.std(),
               shuffled_p=float(np.mean(np.abs(shuffled) >= abs(slope))), x_median=np.median(xx), x_sd=xx.std(),
               y_median=np.median(yy), y_sd=yy.std(), y_explained_sd=abs(slope) * xx.std())
    rows.append(row)
    return row


def crossing(centers, curve, start, stop, fraction):
    """First center, by linear interpolation, where the curve has covered `fraction` of start -> stop."""
    level = (curve - start) / (stop - start)
    for i in range(1, len(level)):
        if level[i - 1] < fraction <= level[i]:
            return centers[i - 1] + (fraction - level[i - 1]) / (level[i] - level[i - 1]) * (centers[i] - centers[i - 1])
    return np.nan


def kick_fit(pattern, lat, tune):
    """Best single-dipole closed-orbit pattern sqrt(beta) cos(|psi - psi_k| - pi Q) for a spatial pattern."""
    w = pattern / np.sqrt(lat['beta'] / 1000.0)
    psi = 2 * np.pi * lat['nu']
    grid = np.linspace(0, 2 * np.pi * tune, 8000, endpoint=False)
    shape = np.cos(np.abs(psi[None, :] - grid[:, None]) - np.pi * tune)
    r2 = (shape @ w)**2 / ((w @ w) * np.sum(shape**2, axis=1))
    if not np.isfinite(r2).any():
        return dict(r2=np.nan, phase_turns=np.nan, phase_lo=np.nan, phase_hi=np.nan,
                    amplitude_mm_per_sqrt_m=np.nan, shape=np.full_like(w, np.nan))
    k = int(np.nanargmax(r2))
    near = grid[r2 > r2[k] - 0.05] / (2 * np.pi)
    return dict(r2=float(r2[k]), phase_turns=float(grid[k] / (2 * np.pi)), phase_lo=float(near.min()),
                phase_hi=float(near.max()), amplitude_mm_per_sqrt_m=float(shape[k] @ w / (shape[k] @ shape[k])),
                shape=shape[k] * np.sqrt(lat['beta'] / 1000.0))


def compare_tune_estimators(tune, n_shots, min_support):
    """Window-length bias and agreement of spectra with the SVD phase estimates."""
    acceptance = {}
    for p in T.PLANES:
        s64, s128, p64 = tune[p]['s64'], tune[p]['s128'], tune[p]['p64']
        shared = [c for c in s64.columns if c in s128.columns]
        rows = []
        for c in shared:
            both = s64[c].notna() & s128[c].notna()
            rows.append(dict(center=c, n64=int(s64[c].notna().sum()), n128=int(s128[c].notna().sum()), n_both=int(both.sum()),
                             median_diff=s64[c].median() - s128[c].median(),
                             paired_diff=(s64[c] - s128[c])[both].median() if both.any() else np.nan))
        t = pd.DataFrame(rows)
        late, early = t[t.center > 400], t[t.center <= 400]
        sup = late[(late.n64 >= min_support) & (late.n128 >= min_support)]
        half = late[(late.n64 >= n_shots / 2) & (late.n128 >= n_shots / 2)]
        fail = sup[sup.median_diff.abs() > 0.001]
        largest = early.dropna(subset=['median_diff'])
        largest = largest.loc[largest.median_diff.abs().idxmax()] if not largest.empty else None
        acceptance[f'S1.3_{p}'] = dict(
            shared_centers_after_400=int(len(late)), compared_with_support=int(len(sup)),
            max_abs_median_diff=float(sup.median_diff.abs().max()), max_abs_paired_diff=float(sup.paired_diff.abs().max()),
            max_abs_median_diff_half_support=float(half.median_diff.abs().max()), centers_half_support=int(len(half)),
            centers_over_0p001=[dict(center=float(r.center), n64=int(r.n64), n128=int(r.n128),
                                     median_diff=float(r.median_diff), paired_diff=float(r.paired_diff))
                                for r in fail.itertuples()],
            passed_half_support=bool((half.median_diff.abs() <= 0.001).all()) if len(half) else None,
            passed_all_supported=bool(len(fail) == 0) if len(sup) else None,
            bias_first_400=dict(max_abs_median_diff=float(early.median_diff.abs().max()),
                                median_paired_diff=float(early.paired_diff.median()),
                                largest=dict(center=largest.center, median_diff=largest.median_diff) if largest is not None else None))
        lo, hi = (400, 1000) if p == 'H' else (400, 600)
        rows = []
        for c in [c for c in p64.columns if c in s128.columns and lo <= c <= hi]:
            both = p64[c].notna() & s128[c].notna()
            rows.append(dict(center=c, n=int(p64[c].notna().sum()), n_both=int(both.sum()),
                             median_diff=p64[c].median() - s128[c].median(),
                             paired_diff=(p64[c] - s128[c])[both].median()))
        t = pd.DataFrame(rows)
        supported = t[t.n_both >= min_support]
        acceptance[f'S1.4_{p}'] = dict(turns=[lo, hi], centers=int(len(t)), min_shots=int(t.n.min()),
                                       max_abs_median_diff=float(t.median_diff.abs().max()),
                                       max_abs_paired_diff=float(t.paired_diff.abs().max()),
                                       compared_with_support=len(supported),
                                       passed=bool((supported.median_diff.abs() <= 0.001).all()) if len(supported) else None)
    return acceptance


def within_shot_shape(delta, tune, orbit, n_shots, min_support):
    """Correlate the time profiles of same-shot tune and orbit/dispersion changes."""
    shape = {}
    d64 = (delta.to_numpy()[:, :-1] + delta.to_numpy()[:, 1:]) / 2            # 64-turn means starting at each block
    for p in T.PLANES:
        centers = 33.5 + 32 * np.arange(31)
        y = tune[p]['p64'].reindex(columns=centers).to_numpy()
        y = y - y[:, :1]
        c = orbit[p]['coef'].to_numpy()
        c64 = (c[:, :-1] + c[:, 1:]) / 2
        cv = orbit['V']['coef'].to_numpy()
        cv64 = (cv[:, :-1] + cv[:, 1:]) / 2
        out = {}
        for label, x in (('delta', d64[:, :31] - d64[:, :1]), ('orbit_mode1', c64[:, :31] - c64[:, :1]),
                         ('vertical_orbit_mode1', cv64[:, :31] - cv64[:, :1])):
            rs, slopes = [], []
            for i in range(n_shots):
                ok = np.isfinite(y[i]) & np.isfinite(x[i])
                if ok.sum() >= 20 and np.ptp(x[i, ok]) > 0:
                    rs.append(np.corrcoef(x[i, ok], y[i, ok])[0, 1])
                    slopes.append(np.polyfit(x[i, ok], y[i, ok], 1)[0])
            out[label] = dict(shots=len(rs), r_median=float(np.median(rs)), r_q25=float(np.quantile(rs, 0.25)) if rs else np.nan,
                              r_q75=float(np.quantile(rs, 0.75)) if rs else np.nan, slope_median=float(np.median(slopes)),
                              slope_q25=float(np.quantile(slopes, 0.25)) if slopes else np.nan, slope_q75=float(np.quantile(slopes, 0.75)) if slopes else np.nan)
        # ensemble medians over turns 2-2,049 with the 128-turn spectra (four blocks per window)
        c128 = 65.5 + 32 * np.arange(61)
        m = tune[p]['s128'].reindex(columns=c128)
        ym = (m.median().where(m.notna().sum() >= min_support) - m.iloc[:, 0].median()).to_numpy()
        for label, x in (('delta', delta.median().to_numpy()), ('orbit_mode1', orbit[p]['coef'].median().to_numpy()),
                         ('vertical_orbit_mode1', orbit['V']['coef'].median().to_numpy())):
            x128 = np.array([x[i:i + 4].mean() for i in range(61)])
            ok = np.isfinite(ym)
            out[label].update(ensemble_r_turns_2_2049=float(np.corrcoef(x128[ok], ym[ok])[0, 1]),
                              ensemble_r_turns_2_600=float(np.corrcoef(x128[:17][ok[:17]], ym[:17][ok[:17]])[0, 1]),
                              ensemble_centers=int(ok.sum()))
        shape[p] = out
    return shape


def run(path, optics, min_support, seed=20261121):
    rng = np.random.default_rng(seed)
    sd = pd.read_csv(path / 'spectral_dense.csv', low_memory=False)
    pt = pd.read_csv(path / 'phase_tune.csv', low_memory=False)
    sh = pd.read_csv(path / 'shots.csv')
    of = pd.read_csv(path / 'offsets.csv')
    om, ph = np.load(path / 'offset_matrix.npz'), np.load(path / 'phasor.npz')
    lattice = T.load_lattice(optics)
    tm, panel = om['target_ms'], om['panel']
    n_shots = len(tm)
    if not np.array_equal(ph['target_ms'], tm) or not np.array_equal(ph['panel'], panel):
        raise ValueError('offset and phasor shot identities differ')
    if n_shots == 0 or min_support < 1:
        raise ValueError('empty capture set or invalid minimum support')
    blocks = om['block_center_turn_1']
    summary = dict(captures={p: int((panel == p).sum()) for p in np.unique(panel)}, minimum_support=min_support)
    curves, regressions = [], []

    # ---- tune tables (S1.3 accepted values, S1.4 gated values on shots without a lattice flag)
    flagged = {p: set(sh[(sh.plane == p) & sh.shot_flags.fillna('').str.contains('lattice_mismatch|no_phasor')].target_ms)
               for p in T.PLANES}
    summary['shots_flagged_s14'] = {p: sorted(int(t) for t in flagged[p]) for p in T.PLANES}
    tune = {}
    for p in T.PLANES:
        good = pt[(pt.plane == p) & pt.passed & ~pt.target_ms.isin(flagged[p])]
        n_turns = T.SVD_SPAN[1] - T.SVD_SPAN[0]
        c64, c32 = (T.SVD_SPAN[0] + 1 + np.arange(0, n_turns - w + 1, T.PHASE_STRIDE) + (w - 1) / 2
                    for w in (64, 32))
        tune[p] = dict(p64=wide(good[good.window_turns == 64], 'q_phase', tm, c64),
                       p32=wide(good[good.window_turns == 32], 'q_phase', tm, c32),
                       p64_se=wide(good[good.window_turns == 64], 'q_phase_se', tm, c64),
                       s64=wide(sd[(sd.plane == p) & (sd.window_turns == 64)], 'q', tm),
                       s128=wide(sd[(sd.plane == p) & (sd.window_turns == 128)], 'q', tm),
                       amp64=wide(sd[(sd.plane == p) & (sd.window_turns == 64)], 'ensemble_amp_mm', tm))
        for key, name in (('s64', 'tune_s13_64'), ('s128', 'tune_s13_128'), ('p32', 'tune_s14_32'), ('p64', 'tune_s14_64'),
                          ('amp64', 'envelope_s13_64_mm')):
            curves.append(stats(tune[p][key], name, p, n_shots))

    summary['acceptance'] = compare_tune_estimators(tune, n_shots, min_support)

    # ---- envelope per turn (S1.4) and its minimum and revival
    turn = ph['turn_1']
    envelope = {}
    for p in T.PLANES:
        amp = ph[f'amp_{p}'].astype(float)
        amp[np.isin(tm, list(flagged[p]))] = np.nan
        amp[:, :ENVELOPE_EDGE] = np.nan           # the 16-turn running power is edge-padded there
        amp[:, -ENVELOPE_EDGE:] = np.nan
        envelope[p] = amp
        curves.append(pd.DataFrame(dict(plane=p, quantity='envelope_s14_mm', center_turn_1=turn.astype(float),
                                        n=np.isfinite(amp).sum(axis=0), n_shots=n_shots,
                                        q25=np.nanquantile(amp, 0.25, axis=0), median=np.nanmedian(amp, axis=0),
                                        q75=np.nanquantile(amp, 0.75, axis=0))))
    smooth = np.apply_along_axis(lambda a: np.convolve(a, np.ones(32) / 32, mode='same'), 1, np.nan_to_num(envelope['H']))
    lo_i, hi_i = np.searchsorted(turn, 300), np.searchsorted(turn, 1000)
    smooth = smooth[np.isfinite(envelope['H'][:, lo_i:hi_i]).any(axis=1)]
    t_min = turn[lo_i + np.argmin(smooth[:, lo_i:hi_i - 150], axis=1)]
    t_rev = np.array([turn[np.searchsorted(turn, tmin) + np.argmax(row[np.searchsorted(turn, tmin):hi_i])]
                      for row, tmin in zip(smooth, t_min)])
    def quartiles(a):
        return np.quantile(a, [0.25, 0.5, 0.75]).tolist() if len(a) else [None] * 3

    med_h, med_v = np.nanmedian(envelope['H'], axis=0), np.nanmedian(envelope['V'], axis=0)
    summary['envelope'] = dict(
        H=dict(start_mm=float(np.nanmedian(med_h[:64])), minimum_mm=float(med_h[lo_i:hi_i].min()),
               minimum_turn=int(turn[lo_i + np.nanargmin(med_h[lo_i:hi_i])]) if np.isfinite(med_h[lo_i:hi_i]).any() else None,
               revival_mm=float(med_h[np.searchsorted(turn, 700):hi_i].max()),
               revival_turn=int(turn[np.searchsorted(turn, 700) + np.nanargmax(med_h[np.searchsorted(turn, 700):hi_i])]) if np.isfinite(med_h[np.searchsorted(turn, 700):hi_i]).any() else None,
               per_shot_minimum_turn=quartiles(t_min),
               per_shot_revival_turn=quartiles(t_rev),
               per_shot_minimum_to_revival=quartiles(t_rev - t_min)),
        V=dict(start_mm=float(np.nanmedian(med_v[:64])), maximum_mm=float(np.nanmax(med_v[:600])),
               maximum_turn=int(turn[np.nanargmax(med_v[:600])]) if np.isfinite(med_v[:600]).any() else None, at_turn_600_mm=float(med_v[np.searchsorted(turn, 600)]),
               at_turn_900_mm=float(med_v[np.searchsorted(turn, 900)])))

    # ---- S1.2 momentum offset
    delta = of[of.plane == 'H'].pivot(index='target_ms', columns='block', values='delta').reindex(tm)
    delta.columns = blocks
    d0 = delta.iloc[:, :3].mean(axis=1)
    curves.append(stats(delta, 'delta', 'H', n_shots))
    curves.append(stats(delta.sub(d0, axis=0), 'delta_change', 'H', n_shots))
    free = of[of.plane == 'H'].pivot(index='target_ms', columns='block', values='delta_free').reindex(tm)
    free.columns = blocks
    curves.append(stats(free, 'delta_free_intercept', 'H', n_shots))
    dmed = delta.median()
    summary['delta'] = dict(
        level_turns_2_97=float(d0.median()), level_shot_sd=float(d0.std()), se_per_block=float(of.delta_se.median()),
        level_free_intercept=float(free.iloc[:, :3].mean(axis=1).median()),
        change_by_turn=[dict(turn=float(c), median_change=float((delta[c] - d0).median()),
                             q25=float((delta[c] - d0).quantile(0.25)), q75=float((delta[c] - d0).quantile(0.75)))
                        for c in blocks[[6, 12, 16, 24, 31, 47, 63]]],
        largest_abs_change_before_turn_600=float((dmed[blocks < 600] - d0.median()).abs().max()),
        chi2_median=float(of[of.plane == 'H'].chi2.median()))

    # ---- S1.2 residual orbit: RMS, leading spatial modes, single-kick fit
    orbit, mode_rows = {}, []
    for p in T.PLANES:
        names, keep = om[f'names_{p}'], om[f'used_{p}'].all(axis=0)
        lat = T.lattice_arrays(lattice, list(names[keep]), p)
        ring_tune = lattice['END']['nu_x' if p == 'H' else 'nu_y']
        const, ref, ref2 = (om[f'{k}_{p}'].astype(float)[:, keep] for k in ('const', 'ref', 'ref2'))
        resid = const - ref[:, :, None]
        absolute_d = None
        if p == 'H':
            absolute_d = np.einsum('b,sbk->sk', lat['disp'], const) / np.sum(lat['disp']**2)
            late_d = (ref @ lat['disp']) / np.sum(lat['disp']**2)
            resid = resid - lat['disp'][None, :, None] * delta.to_numpy()[:, None, :]
        if keep.sum() < 2 or not np.isfinite(resid).all():
            unavailable = pd.DataFrame(np.nan, index=tm, columns=blocks)
            orbit[p] = dict(coef=unavailable, absolute_d=unavailable.to_numpy(),
                            kick=pd.Series(np.nan, index=tm), info=dict(status='insufficient_support', bpms=int(keep.sum())))
            continue
        med = np.median(resid, axis=0)
        static = med.mean(axis=1)
        u, s, vt = np.linalg.svd(med - static[:, None], full_matrices=False)
        root_n = np.sqrt(keep.sum())
        step = np.median(resid[:, :, 17:23].mean(axis=2) - resid[:, :, :3].mean(axis=2), axis=0)
        for k in range(2):                                    # sign: positive along the early -> peak step
            if (u[:, k] @ step) < 0:
                u[:, k], vt[k] = -u[:, k], -vt[k]
        coef = np.einsum('b,sbk->sk', u[:, 0], resid) / root_n               # mm RMS over BPMs, vs the late reference
        coef = pd.DataFrame(coef, index=tm, columns=blocks)
        fit = kick_fit(step, lat, ring_tune)
        order = np.argsort(lat['nu'])
        j = int(np.searchsorted(lat['nu'][order], fit['phase_turns']))
        ordered = names[keep][order]
        kick = pd.Series((resid[:, :, 17:23].mean(axis=2) - resid[:, :, :3].mean(axis=2)) @ fit['shape'] / (fit['shape'] @ fit['shape']), index=tm)
        table = of[of.plane == p]
        for col, name in (('orbit_rms_mm', 'orbit_rms_mm'), ('orbit_change_rms_mm', 'orbit_change_rms_mm')):
            w = table.pivot(index='target_ms', columns='block', values=col).reindex(tm)
            w.columns = blocks
            curves.append(stats(w, name, p, n_shots))
        curves.append(stats(coef, 'orbit_mode1_mm', p, n_shots))
        curves.append(stats(coef.sub(coef.iloc[:, :3].mean(axis=1), axis=0), 'orbit_mode1_change_mm', p, n_shots))
        drift = ref2 - ref
        info = dict(bpms=int(keep.sum()), noise_floor_mm=float(table.noise_floor_mm.median()),
                    static_rms_mm=float(np.sqrt(np.mean(static**2))),
                    transient_rms_mm=float(np.sqrt(np.mean((med - static[:, None])**2))),
                    mode_energy=[float(v) for v in (s**2 / np.sum(s**2))[:3]],
                    step_pattern_rms_mm=float(np.sqrt(np.mean(step**2))),
                    single_kick=dict(r2=fit['r2'], phase_turns=fit['phase_turns'], phase_range=[fit['phase_lo'], fit['phase_hi']],
                                     between=[str(ordered[j - 1]) if j > 0 else str(ordered[-1]),
                                              str(ordered[j]) if j < len(ordered) else str(ordered[0])],
                                     amplitude_mm_per_sqrt_m=fit['amplitude_mm_per_sqrt_m'], ring_tune=float(ring_tune)),
                    per_shot_kick_step=dict(median=float(kick.median()), sd=float(kick.std()),
                                            q25=float(kick.quantile(0.25)), q75=float(kick.quantile(0.75))),
                    mode1_median_by_turn=[dict(turn=float(c), median=float(coef[c].median())) for c in blocks[[0, 6, 12, 18, 24, 31, 47, 63]]],
                    change_rms_by_turn=[dict(turn=float(r.center_turn_1), median=float(r.median)) for r in
                                        curves[-3][curves[-3].center_turn_1.isin(blocks[[0, 6, 12, 18, 24, 31, 47, 63]])].itertuples()],
                    reference_drift=dict(rms_mm_median=float(np.median(np.sqrt(np.mean(drift**2, axis=1)))),
                                         ensemble_pattern_rms_mm=float(np.sqrt(np.mean(np.median(drift, axis=0)**2)))))
        if p == 'H':
            dd = (drift @ lat['disp']) / np.sum(lat['disp']**2)
            info['reference_drift'].update(delta_equivalent_median=float(np.median(dd)),
                                           delta_equivalent_iqr=float(np.subtract(*np.quantile(dd, [0.75, 0.25]))))
            info['absolute_dispersion_coefficient'] = dict(
                note='shot-to-shot SD of the dispersion-pattern coefficient of the unreferenced orbit; BPM offsets cancel in the SD',
                early_sd=float(absolute_d[:, :3].mean(axis=1).std()), late_sd=float(late_d.std()),
                early_minus_late_sd=float((absolute_d[:, :3].mean(axis=1) - late_d).std()))
        orbit[p] = dict(coef=coef, kick=kick, info=info, absolute_d=absolute_d)
        for i, name in enumerate(names[keep]):
            mode_rows.append(dict(plane=p, bpm=name, s_cm=lat['s_cm'][i], phase_turns=lat['nu'][i], beta_m=lat['beta'][i] / 1000,
                                  dispersion_m=lat['disp'][i] / 1000, static_mm=static[i], step_mm=step[i],
                                  single_kick_fit_mm=fit['amplitude_mm_per_sqrt_m'] * fit['shape'][i],
                                  mode1=u[i, 0] * root_n, mode2=u[i, 1] * root_n))
    summary['orbit'] = {p: orbit[p]['info'] for p in T.PLANES}
    pd.DataFrame(mode_rows, columns=['plane', 'bpm', 's_cm', 'phase_turns', 'beta_m', 'dispersion_m', 'static_mm',
                                    'step_mm', 'single_kick_fit_mm', 'mode1', 'mode2']).to_csv(path / 'orbit_modes.csv', index=False, float_format='%.6g')

    # ---- per-shot scalars
    shots = pd.DataFrame(dict(target_ms=tm, panel=panel, plane='HV'))
    shots['minutes_into_panel'] = (tm - pd.Series(tm).groupby(panel).transform('min').to_numpy()) / 60000.0
    for p in T.PLANES:
        s = sh[sh.plane == p].set_index('target_ms').reindex(tm)
        first = tune[p]['p64'].iloc[:, 0]
        shots[f'n_channels_{p.lower()}'] = s.n_channels.to_numpy()
        shots[f'q_first_{p.lower()}'] = first.to_numpy()
        shots[f'step_mid_{p.lower()}'] = (band_mean(tune[p]['p64'], *MID) - first).to_numpy()
        shots[f'step_peak_{p.lower()}'] = (band_mean(tune[p]['p64'], *PEAK[p]) - first).to_numpy()
        shots[f'step_peak_s128_{p.lower()}'] = (band_mean(tune[p]['s128'], *PEAK[p]) - tune[p]['s128'].iloc[:, 0]).to_numpy()
        shots[f'a2_{p.lower()}_mm2_per_m'] = (s.inj_amp_over_sqrt_beta**2).to_numpy()
        shots[f'inj_amp_{p.lower()}_mm'] = s.inj_amp_mm.to_numpy()
        coef = orbit[p]['coef']
        shots[f'orbit_step_{p.lower()}_mm'] = (coef.iloc[:, 10:13].mean(axis=1) - coef.iloc[:, :3].mean(axis=1)).to_numpy()
    shots['delta_level'] = d0.to_numpy()
    shots['delta_change_mid'] = (delta.iloc[:, 10:13].mean(axis=1) - d0).to_numpy()
    shots['dispersion_coefficient_abs'] = orbit['H']['absolute_d'][:, :3].mean(axis=1)
    shots['vertical_kick_step_mm_per_sqrt_m'] = orbit['V']['kick'].to_numpy()
    shots.to_csv(path / 'shot_steps.csv', index=False, float_format='%.8g')
    S = shots.set_index('target_ms')

    step_summary = {}
    for p in T.PLANES:
        k = p.lower()
        step_summary[p] = {name: dict(n=int(S[col].notna().sum()), median=float(S[col].median()), sd=float(S[col].std()),
                                      q25=float(S[col].quantile(0.25)), q75=float(S[col].quantile(0.75)))
                           for name, col in (('first_window_tune', f'q_first_{k}'), ('step_mid', f'step_mid_{k}'),
                                             ('step_peak', f'step_peak_{k}'), ('step_peak_s13_128', f'step_peak_s128_{k}'))}
        step_summary[p]['inj_amp_mm_range'] = [float(S[f'inj_amp_{k}_mm'].min()), float(S[f'inj_amp_{k}_mm'].max())]
        step_summary[p]['a2_ratio_max_to_min'] = float(S[f'a2_{k}_mm2_per_m'].max() / S[f'a2_{k}_mm2_per_m'].min())

    # ---- time course of the ensemble median: rise times, peak, relaxation (bootstrap over shots)
    def course(p, pick):
        p64, s128 = tune[p]['p64'].iloc[pick], tune[p]['s128'].iloc[pick]
        m64 = p64.median().where(p64.notna().sum() >= min_support)
        m128 = s128.median().where(s128.notna().sum() >= min_support)
        c64, c128 = m64.index.to_numpy(float), m128.index.to_numpy(float)
        start = m64.iloc[0]
        in_peak = (c64 >= PEAK[p][0]) & (c64 <= PEAK[p][1])
        plateau = np.nanmean(m64[in_peak])
        sign = np.sign(plateau - start)
        shift = sign * (m128.to_numpy() - start)
        extreme = np.nanargmax(shift) if np.isfinite(shift).any() else None
        out = dict(first=start, plateau=plateau, step=plateau - start,
                   t10=crossing(c64, m64.to_numpy(), start, plateau, 0.1), t50=crossing(c64, m64.to_numpy(), start, plateau, 0.5),
                   t90=crossing(c64, m64.to_numpy(), start, plateau, 0.9), extreme_turn=c128[extreme] if extreme is not None else np.nan,
                   extreme_shift=m128.iloc[extreme] - start if extreme is not None else np.nan)
        for label, lo, hi in (('remaining_at_1000', 950, 1050), ('remaining_at_1500', 1450, 1550), ('remaining_at_1950', 1900, 1990)):
            value = np.nanmean(m128[(c128 >= lo) & (c128 <= hi)])
            out[label.replace('remaining', 'shift')] = value - start
            out[label] = (value - start) / (plateau - start)
        return out
    time_course = {}
    for p in T.PLANES:
        base = course(p, np.arange(n_shots))
        boots = pd.DataFrame([course(p, rng.integers(0, n_shots, n_shots)) for _ in range(300)])
        time_course[p] = {k: dict(value=float(v), se=float(boots[k].std())) for k, v in base.items()}
    summary['tune'] = dict(steps=step_summary, time_course=time_course)

    # ---- decoherence check: how much betatron amplitude is left when the tune has made 10/50/90% of its step
    summary['envelope_at_tune_step'] = {
        p: {k: dict(turn=time_course[p][k]['value'],
                    envelope_fraction=float(np.interp(time_course[p][k]['value'], turn[ENVELOPE_EDGE:-ENVELOPE_EDGE],
                                                      med[ENVELOPE_EDGE:-ENVELOPE_EDGE]) / np.nanmedian(med[:64])))
            for k in ('t10', 't50', 't90')}
        for p, med in (('H', med_h), ('V', med_v))}

    # ---- S1.5 same-shot plane ratio
    qx, qy = tune['H']['p64'], tune['V']['p64']
    ex, ey = tune['H']['p64_se'], tune['V']['p64_se']
    dqx, dqy = qx.sub(qx.iloc[:, 0], axis=0), qy.sub(qy.iloc[:, 0], axis=0)
    sx128, sy128 = tune['H']['s128'], tune['V']['s128']
    rows = []
    for c in qx.columns[1:]:
        both = dqx[c].notna() & dqy[c].notna()
        part = pd.DataFrame(dict(target_ms=tm[both.to_numpy()], panel=panel[both.to_numpy()], plane='HV',
                                 n_channels_h=S.n_channels_h[both].to_numpy(), n_channels_v=S.n_channels_v[both].to_numpy(),
                                 center_turn_1=c, window_turns=64, qx=qx[c][both].to_numpy(), qy=qy[c][both].to_numpy(),
                                 qx_first=qx.iloc[:, 0][both].to_numpy(), qy_first=qy.iloc[:, 0][both].to_numpy(),
                                 dqx=dqx[c][both].to_numpy(), dqy=dqy[c][both].to_numpy(),
                                 dqx_se=np.hypot(ex[c], ex.iloc[:, 0])[both.to_numpy()],
                                 dqy_se=np.hypot(ey[c], ey.iloc[:, 0])[both.to_numpy()]))
        part['ratio_dqy_dqx'] = part.dqy / part.dqx.replace(0, np.nan)
        part['ratio_se'] = np.abs(part.ratio_dqy_dqx) * np.hypot(part.dqx_se / part.dqx, part.dqy_se / part.dqy)
        if c in sx128.columns:
            part['qx_s13_128'] = sx128[c][both].to_numpy()
            part['qy_s13_128'] = sy128[c][both].to_numpy()
        rows.append(part)
    ratio = pd.concat(rows, ignore_index=True).sort_values(['panel', 'target_ms', 'center_turn_1'], kind='stable')
    ratio.to_csv(path / 'plane_ratio.csv', index=False, float_format='%.8g')
    by_center = ratio.groupby('center_turn_1')
    ratio_curve = pd.DataFrame(dict(n=by_center.size(), dqx=by_center.dqx.median(), dqy=by_center.dqy.median(),
                                    ratio_median=by_center.ratio_dqy_dqx.median(), ratio_q25=by_center.ratio_dqy_dqx.quantile(0.25),
                                    ratio_q75=by_center.ratio_dqy_dqx.quantile(0.75)))
    ratio_curve['ratio_of_medians'] = ratio_curve.dqy / ratio_curve.dqx
    for name, col in (('plane_ratio', 'ratio_dqy_dqx'), ('dqx_same_shot', 'dqx'), ('dqy_same_shot', 'dqy')):
        g = ratio.groupby('center_turn_1')[col]
        curves.append(pd.DataFrame(dict(plane='HV', quantity=name, center_turn_1=g.median().index.astype(float), n=g.size().to_numpy(),
                                        n_shots=n_shots, q25=g.quantile(0.25).to_numpy(), median=g.median().to_numpy(),
                                        q75=g.quantile(0.75).to_numpy())))
    pick = [c for c in (97.5, 145.5, 209.5, 305.5, 401.5, 497.5, 561.5) if c in ratio_curve.index]
    by_panel = ratio[(ratio.center_turn_1 >= MID[0]) & (ratio.center_turn_1 <= MID[1])].groupby('panel').ratio_dqy_dqx
    summary['plane_ratio'] = dict(
        rows=int(len(ratio)), captures_with_any_row=int(ratio.target_ms.nunique()),
        by_turn=[dict(turn=float(c), n=int(ratio_curve.n[c]), dqx=float(ratio_curve.dqx[c]), dqy=float(ratio_curve.dqy[c]),
                      ratio_median=float(ratio_curve.ratio_median[c]), q25=float(ratio_curve.ratio_q25[c]),
                      q75=float(ratio_curve.ratio_q75[c])) for c in pick],
        mid_window_by_panel={k: dict(median=float(v.median()), n=int(v.size)) for k, v in by_panel},
        support_at_centers={str(c): int(ratio_curve.n[c]) for c in (305.5, 401.5, 497.5, 561.5, 625.5) if c in ratio_curve.index})

    # ---- regressions across shots (magnitude): causes, amplitude check with shuffled control, panel time
    for p in T.PLANES:
        k = p.lower()
        for target in ('step_mid', 'step_peak'):
            y = S[f'{target}_{k}']
            regress(y, S[f'a2_{k}_mm2_per_m'], f'{target} on own injection A^2 (mm^2/m)', p, regressions, rng)
            regress(y, S.delta_level, f'{target} on delta level, turns 2-97', p, regressions, rng)
            regress(y, S.delta_change_mid, f'{target} on delta change to turns 322-417', p, regressions, rng)
            regress(y, S[f'orbit_step_{k}_mm'], f'{target} on own-plane orbit mode step (mm RMS)', p, regressions, rng)
            regress(y, S.vertical_kick_step_mm_per_sqrt_m, f'{target} on vertical single-kick step (mm/sqrt m)', p, regressions, rng)
            regress(y, S.minutes_into_panel, f'{target} on minutes into panel, all panels', p, regressions, rng)
            for pn in np.unique(panel):
                regress(y[S.panel == pn], S.minutes_into_panel[S.panel == pn], f'{target} on minutes into panel, {pn} panel', p, regressions, rng)
        regress(S[f'q_first_{k}'], S.delta_level, 'first-window tune on delta level', p, regressions, rng)
        regress(S[f'q_first_{k}'], S.dispersion_coefficient_abs, 'first-window tune on unreferenced dispersion coefficient', p, regressions, rng)
        regress(S[f'q_first_{k}'], S.minutes_into_panel, 'first-window tune on minutes into panel', p, regressions, rng)
    regress(S.step_mid_v, S.step_mid_h, 'vertical step_mid on horizontal step_mid, same shot', 'HV', regressions, rng)
    reg = pd.DataFrame(regressions)
    reg.to_csv(path / 'regressions.csv', index=False, float_format='%.6g')

    def pick_reg(plane, label):
        return reg[(reg.plane == plane) & (reg.regression == label)].iloc[0]
    amplitude = {}
    for p in T.PLANES:
        k = p.lower()
        for target in ('step_mid', 'step_peak'):
            r = pick_reg(p, f'{target} on own injection A^2 (mm^2/m)')
            amplitude[f'{p}_{target}'] = dict(n=int(r.n), slope=float(r.slope), slope_se=float(r.slope_se_bootstrap),
                                              shuffled_sd=float(r.shuffled_slope_sd), shuffled_p=float(r.shuffled_p),
                                              a2_median=float(r.x_median), part_scaling_with_a2=float(r.slope * r.x_median),
                                              part_se=float(r.slope_se_bootstrap * r.x_median), step_median=float(r.y_median))
    summary['amplitude_check'] = amplitude

    # proportionality test: what slope would a cause proportional to the regressor need?
    need = {}
    for p in T.PLANES:
        k = p.lower()
        step = S[f'step_mid_{k}'].median()
        for label, col in (('delta level, turns 2-97', 'delta_level'), ('vertical single-kick step (mm/sqrt m)', 'vertical_kick_step_mm_per_sqrt_m'),
                           ('own-plane orbit mode step (mm RMS)', f'orbit_step_{k}_mm')):
            r = pick_reg(p, f'step_mid on {label}')
            need[f'{p}: {label}'] = dict(slope=float(r.slope), slope_se=float(r.slope_se_bootstrap), r=float(r.r),
                                         proportional_slope=float(step / S[col].median()),
                                         fraction_of_proportional=float(r.slope / (step / S[col].median())),
                                         fraction_se=float(r.slope_se_bootstrap / abs(step / S[col].median())),
                                         regressor_relative_sd=float(S[col].std() / abs(S[col].median())),
                                         step_relative_sd=float(S[f'step_mid_{k}'].std() / abs(step)))
    summary['across_shot_proportionality'] = need

    summary['within_shot_shape'] = within_shot_shape(delta, tune, orbit, n_shots, min_support)

    all_curves = pd.concat(curves, ignore_index=True)
    all_curves['supported'] = all_curves.n >= min_support
    summary['status_by_plane'] = {
        p: 'ok' if np.isfinite(time_course[p]['step']['value']) else 'insufficient_support' for p in T.PLANES
    }
    all_curves.to_csv(path / 'ensemble_curves.csv', index=False, float_format='%.8g')
    write_json(path / 'stage1_summary.json', summary)
    return summary
