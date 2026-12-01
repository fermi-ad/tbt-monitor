"""Per-shot alignment, noise, block offsets, spectra and lattice phase tune."""

import numpy as np
import transient_lib as T

TABLES = {
    'alignment': ['target_ms', 'panel', 'plane', 'n_channels', 'bpm', 'digitizer', 'house', 's_cm', 'finite',
                  'q_ensemble', 'ensemble_reliable', 'amp_mm', 'amp_over_sqrt_beta', 'amp_ratio', 'phase_resid_deg',
                  'fit_rms_mm', 'offset_mm', 'lag_best', 'corr_lag0', 'corr_best', 'corr_margin',
                  'cluster_phase_deg', 'cluster_amp', 'house_slip', 'shot_verdict', 'trusted', 'reason'],
    'noise': ['target_ms', 'panel', 'plane', 'n_channels', 'bpm', 'finite', 'noise_mm', 'raw_rms_mm',
              'turn_to_turn_mm', 'coherent_rms_mm', 'late_mean_mm', 'late2_mean_mm', 'ref_drift_mm', 'in_mode_fit',
              'mode12_energy', 'mode3_energy'],
    'offsets': ['target_ms', 'panel', 'plane', 'n_channels', 'block', 'turn_start_1', 'turn_stop_1',
                'center_turn_1', 'q_block', 'delta', 'delta_se', 'delta_free', 'delta_free_se', 'intercept_mm',
                'chi2', 'offset_rms_mm', 'orbit_rms_mm', 'orbit_change_rms_mm', 'noise_floor_mm',
                'betatron_amp_mm'],
    'spectral_dense': ['target_ms', 'panel', 'plane', 'n_channels', 'window_turns', 'turn_start_1', 'turn_stop_1',
                       'center_turn_1', 'q_candidate', 'q', 'reliable', 'flags', 'n_digitizers',
                       'support_fraction', 'split_abs_dq', 'prominence_db', 'tolerance_q', 'ensemble_amp_mm'],
    'phase_tune': ['target_ms', 'panel', 'plane', 'n_channels', 'window_turns', 'turn_start_1', 'turn_stop_1',
                   'center_turn_1', 'n_used', 'q_phase', 'q_phase_se', 'chi2', 'amp_mm', 'phase_noise_rad',
                   'passed', 'q_ref', 'shot_flags'],
    'shots': ['target_ms', 'panel', 'plane', 'n_channels', 'n_finite', 'n_offset_channels', 'q_align',
              'align_reliable', 'q_first64', 'slipped_houses', 'inj_amp_mm', 'inj_amp_over_sqrt_beta',
              'late_noise_median_mm', 'early_noise_median_mm', 'ref_drift_rms_mm', 'lattice_coherence',
              'mirror_coherence', 'band_fraction', 'lattice_phase_rms_deg', 'noise_scale', 'gain_mm', 's1', 's2',
              's3', 's4', 's5', 's6', 'shot_flags'],
}
S11_ONLY = ('alignment', 'noise')
COHERENCE_MIN = 0.9         # spatial pair against the lattice; below this the shot is flagged
MIN_SVD_CHANNELS = 20
N_BLOCK = (T.EARLY[1] - T.EARLY[0]) // T.BLOCK
N_SVD = T.SVD_SPAN[1] - T.SVD_SPAN[0]


def cell(value):
    if value is None:
        return ''
    if isinstance(value, (bool, np.bool_)):
        return 'True' if value else 'False'
    if isinstance(value, (float, np.floating)):
        return '' if not np.isfinite(value) else f'{float(value):.8g}'
    return str(value)


def analyze(cap, lattice, trusted):
    """Rows and arrays for both planes of one capture. trusted is None for the S1.1-only pass."""
    rows = {name: [] for name in TABLES}
    arrays = {}
    for plane in T.PLANES:
        d = cap[plane]
        names = d['names']
        ident = dict(target_ms=cap['target_ms'], panel=cap['panel'], plane=plane)
        excluded = {} if trusted is None else trusted[plane]

        # S1.1 alignment, per-shot house verdict and late-block noise.
        arows = T.alignment(d['early'], names, d['digitizers'], plane, lattice)
        slips = T.house_slips(arows)
        n_cluster = sum(1 for r in arows if r['finite'])
        for r in arows:
            slip = slips.get(T.house(r['bpm']), 0)
            verdict = 'nonfinite' if not r['finite'] else (f'house_slip_{slip:+d}' if slip else 'ok')
            rows['alignment'].append({**ident, **r, 'n_channels': n_cluster, 'house': T.house(r['bpm']),
                                      'house_slip': slip, 'shot_verdict': verdict,
                                      'trusted': None if trusted is None else r['bpm'] not in excluded,
                                      'reason': excluded.get(r['bpm'], '')})
        nrows = T.late_noise(d['late'], names)
        late = d['late'].astype(float) * T.MM_PER_RAW
        late2 = d['late2'].astype(float) * T.MM_PER_RAW
        fin_late, fin_late2 = T.finite_rows(late), T.finite_rows(late2)
        ref = np.where(fin_late, np.nan_to_num(late).mean(axis=1), np.nan)
        ref2 = np.where(fin_late2, np.nan_to_num(late2).mean(axis=1), np.nan)
        n_noise = sum(1 for r in nrows if r['finite'])
        for i, r in enumerate(nrows):
            rows['noise'].append({**ident, **r, 'n_channels': n_noise, 'late2_mean_mm': ref2[i],
                                  'ref_drift_mm': ref2[i] - ref[i]})
        if trusted is None:
            continue

        # S1.3 dense spectra on every channel the estimator accepts.
        drows = T.dense_spectra(d['early'], names, d['digitizers'], plane)
        for r in drows:
            rows['spectral_dense'].append({**ident, **r})

        # S1.2 block offsets for every finite channel, then the fits on trusted channels.
        x = d['early'].astype(float) * T.MM_PER_RAW
        fin_early = T.finite_rows(x[:, 1:])
        noise = np.array([r.get('noise_mm', np.nan) for r in nrows])
        lat = T.lattice_arrays(lattice, names, plane)
        q_align = arows[0]['q_ensemble']
        qb, centers = T.block_tunes(drows, q_align if q_align is not None else lat['model_tune'])
        const = np.full((len(names), N_BLOCK), np.nan)
        amp, rms = const.copy(), const.copy()
        const[fin_early], amp[fin_early], rms[fin_early] = T.block_offsets(x[fin_early][:, 1:], qb)
        static = np.array([n not in excluded for n in names])
        use = fin_early & fin_late & np.isfinite(noise) & (noise > 0) & (np.median(rms, axis=1) > 0) & static
        rel = const[use] - ref[use, None]
        dof = T.BLOCK / (T.BLOCK - 3)
        early_noise = np.median(rms[use], axis=1) * np.sqrt(dof)          # measured in the fitted span
        sigma_offset = early_noise / np.sqrt(T.BLOCK)
        fit = None
        if plane == 'H' and use.sum() >= 2 and np.ptp(lat['disp'][use]) > 0:
            fit = T.dispersion_fit(rel, lat['disp'][use], sigma_offset)
            resid = fit['resid']
        else:
            resid = rel if plane == 'V' else np.full_like(rel, np.nan)
        change = resid - resid[:, :2].mean(axis=1, keepdims=True)
        for b in range(N_BLOCK):
            start = T.EARLY[0] + 1 + b * T.BLOCK
            row = {**ident, 'n_channels': int(use.sum()), 'block': b, 'turn_start_1': start,
                   'turn_stop_1': start + T.BLOCK - 1, 'center_turn_1': centers[b], 'q_block': qb[b],
                   'offset_rms_mm': np.sqrt(np.mean(rel[:, b]**2)), 'orbit_rms_mm': np.sqrt(np.mean(resid[:, b]**2)),
                   'orbit_change_rms_mm': np.sqrt(np.mean(change[:, b]**2)),
                   'noise_floor_mm': np.sqrt(np.mean(sigma_offset**2)), 'betatron_amp_mm': np.median(amp[use][:, b])}
            if fit is not None:
                row.update(delta=fit['delta'][b], delta_se=fit['delta_se'][b], delta_free=fit['delta_free'][b],
                           delta_free_se=fit['delta_free_se'][b], intercept_mm=fit['intercept'][b], chi2=fit['chi2'][b])
            rows['offsets'].append(row)

        # S1.4 phasor from trusted channels outside any house that slipped on this shot.
        in_slip = np.array([T.house(n) in slips for n in names])
        svd_use = use & ~in_slip
        q_first = next((r['q_candidate'] for r in drows if r['window_turns'] == 64), None)
        flags = [f'house_slip_{h}{s:+d}' for h, s in slips.items()]
        shot = {**ident, 'n_channels': int(svd_use.sum()), 'n_finite': int(fin_early.sum()),
                'n_offset_channels': int(use.sum()), 'q_align': q_align,
                'align_reliable': arows[0]['ensemble_reliable'], 'q_first64': q_first,
                'slipped_houses': '|'.join(f'{h}:{s:+d}' for h, s in slips.items()),
                'late_noise_median_mm': np.median(noise[use]), 'early_noise_median_mm': np.median(early_noise),
                'ref_drift_rms_mm': np.sqrt(np.nanmean((ref2[use] - ref[use])**2))}
        amps = [r['amp_mm'] for r in arows if r.get('amp_mm') is not None and r['bpm'] not in excluded]
        if amps:
            shot.update(inj_amp_mm=np.median(amps), inj_amp_over_sqrt_beta=arows[0].get('cluster_amp')
                        if arows[0].get('cluster_amp') is not None else
                        next(r['cluster_amp'] for r in arows if r.get('cluster_amp') is not None))
        per_turn = dict(amp=np.full(N_SVD, np.nan), raw_amp=np.full(N_SVD, np.nan), phase=np.full(N_SVD, np.nan),
                        good=np.zeros(N_SVD, dtype=bool), z=np.full(N_SVD, np.nan + 0j))
        if q_first is None or svd_use.sum() < MIN_SVD_CHANNELS:
            flags.append('no_phasor')
        else:
            lat_use = {k: (v[svd_use] if isinstance(v, np.ndarray) else v) for k, v in lat.items()}
            ph = T.svd_phasor(x[svd_use][:, 1:], const[svd_use], noise[svd_use], lat_use, q_first, plane)
            prows, turn = T.phase_tune(ph, q_first)
            if ph['lattice_coherence'] < COHERENCE_MIN:
                flags.append('lattice_mismatch')
            shot.update(lattice_coherence=ph['lattice_coherence'], mirror_coherence=ph['mirror_coherence'],
                        band_fraction=ph['band_fraction'], lattice_phase_rms_deg=ph['lattice_phase_rms_deg'],
                        noise_scale=ph['noise_scale'], gain_mm=ph['gain_mm'],
                        **{f's{i + 1}': ph['singular'][i] for i in range(6)})
            for r in prows:
                rows['phase_tune'].append({**ident, **r, 'n_channels': int(svd_use.sum()), 'q_ref': q_first,
                                           'shot_flags': '|'.join(flags)})
            per_turn = dict(amp=turn['amp_mm'], raw_amp=turn['raw_amp_mm'], phase=turn['phase'], good=turn['good'],
                            z=ph['gain_mm'] * ph['z'])
        shot['shot_flags'] = '|'.join(flags)
        rows['shots'].append(shot)
        arrays[plane] = dict(const=const.astype('<f4'), ref=ref.astype('<f4'), ref2=ref2.astype('<f4'), used=use,
                             svd_used=svd_use, names=names, amp=per_turn['amp'].astype('<f4'),
                             raw_amp=per_turn['raw_amp'].astype('<f4'), phase=per_turn['phase'].astype('<f4'),
                             good=per_turn['good'], z=per_turn['z'].astype('<c8'))
    return rows, arrays
