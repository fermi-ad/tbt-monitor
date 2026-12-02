"""Bounded NumPy replay of Delivery Ring TBT_POSITION_RAW, by plane and shot.

Turn 1 denotes capture array index 0. Tune bands and upper (1-f) branch follow
config/best_bpm_mining.yaml and scripts/bpm_mining/spectra.py. Quality gates
here are engineering checks chosen for this short-window replay. The fit is a
local BPM displacement, in raw DSP position units or separately labeled ×70.9
host-scaled units. Its phase is the +Q cosine phase at the first sample in the
window, with no lattice phase transport or ACNET application reference offset.
"""
import re

import numpy as np

BAND = {'H': (0.60, 0.70), 'V': (0.67, 0.75)}
REFERENCE = {'H': 'HP203', 'V': 'VP206'}
STARTS = (0, 256, 512, 1024, 1536, 1744, 10000)
NOMINAL_POSITION_SCALE = 70.9
FIT_FIELDS = ('ref_amp_raw', 'ref_amp_scaled_70p9', 'ref_phase_deg', 'ref_fit_r2',
              'first_turn_offset_raw', 'ref_phase_halfdiff_deg', 'ref_dc_raw',
              'ref_min_raw', 'ref_max_raw', 'ensemble_amp_raw_median', 'ensemble_fit_r2_median')


def _inputs(positions, names, plane, reference, digitizers):
    plane = plane.upper()
    if plane not in BAND:
        raise ValueError('plane must be H or V')
    data = np.asarray(positions)
    labels = []
    groups = []
    if data.ndim != 2 or len(names) != data.shape[0]:
        raise ValueError('positions must have shape (len(names), samples)')
    if digitizers is not None and len(digitizers) != len(names):
        raise ValueError('digitizers must correspond one-to-one with names')
    for i, name in enumerate(names):
        match = re.search(r'(?<![a-z0-9])([HV]P)(\d{3})(?!\d)', str(name), re.I)
        if not match or match[1][0].upper() != plane:
            raise ValueError(f'invalid {plane} BPM name: {name}')
        number = int(match[2])
        labels.append(match[0].upper())
        # Two devices per plane per digitizer. House direction can reverse the
        # actual board number; this key identifies membership, not board IP.
        groups.append(str(digitizers[i]) if digitizers is not None else
                      f'{number // 100}:{(number % 100 - 1) // 4}')
    if len(set(labels)) != len(labels):
        raise ValueError('duplicate BPM names in plane')
    return data, np.array(labels, dtype=str), np.array(groups, dtype=str), plane, (reference or REFERENCE[plane]).upper()


def _peak(curve, grid):
    k = int(np.argmax(curve))
    if k == 0 or k == len(curve) - 1:
        return float(grid[k]), k
    y0, y1, y2 = np.log(np.maximum(curve[k-1:k+2], np.finfo(float).tiny))
    curvature = y0 - 2 * y1 + y2
    shift = np.clip(0.5 * (y0 - y2) / curvature, -0.5, 0.5) if curvature < 0 else 0.0
    return float(grid[k] + shift * (grid[k+1] - grid[k])), k


def _phase(coef):
    return np.rad2deg(np.arctan2(-coef[..., 2], coef[..., 1]))


def _fit(row, block, labels, reference, q):
    n = block.shape[1]
    omega = 2 * np.pi * q * np.arange(n)
    design = np.column_stack((np.ones(n), np.cos(omega), np.sin(omega)))
    coefficients = np.einsum('kn,bn->bk', np.linalg.pinv(design), block)
    fitted = np.einsum('bk,nk->bn', coefficients, design)
    ss = np.sum((block - block.mean(axis=1, keepdims=True))**2, axis=1)
    r2 = np.clip(1 - np.sum((block - fitted)**2, axis=1) / ss, 0, 1)
    amplitude = np.hypot(coefficients[:, 1], coefficients[:, 2])
    row['ensemble_amp_raw_median'] = float(np.median(amplitude))
    row['ensemble_fit_r2_median'] = float(np.median(r2))
    ref = np.flatnonzero(labels == reference)
    if ref.size != 1:
        return
    i = int(ref[0])
    coef = coefficients[i]
    half = n // 2
    # Same origin for both half fits; difference is wrapped on the circle.
    phases = [_phase(np.linalg.lstsq(design[s], block[i, s], rcond=None)[0])
              for s in (slice(0, half), slice(half, n))]
    halfdiff = float((phases[1] - phases[0] + 180) % 360 - 180)
    row.update(ref_amp_raw=float(amplitude[i]), ref_amp_scaled_70p9=float(amplitude[i] * NOMINAL_POSITION_SCALE),
               ref_phase_deg=float(_phase(coef)), ref_fit_r2=float(r2[i]), ref_dc_raw=float(coef[0]),
               first_turn_offset_raw=float(coef[1]), ref_phase_halfdiff_deg=halfdiff,
               ref_min_raw=float(np.min(block[i])), ref_max_raw=float(np.max(block[i])),
               ref_phase_usable=bool(row['reliable'] and r2[i] >= 0.20 and abs(halfdiff) <= 45))


def _window(data, labels, groups, plane, reference, start, window):
    lo, hi = BAND[plane]
    tolerance = max(0.0025, 1.0 / window)
    row = dict(plane=plane, reference=reference, turn_start_1=start+1, turn_stop_1=start+window,
               window_turns=window, band_lo=lo, band_hi=hi, q_candidate=None, q=None,
               delta_q=None, delta_q_candidate=None, reliable=False, flags='', n_channels=0,
               n_digitizers=0, support_fraction=None, split_abs_dq=None, split_q_a=None, split_q_b=None,
               prominence_db=None, tolerance_q=tolerance, ref_phase_usable=False)
    row.update(dict.fromkeys(FIT_FIELDS))
    if data.shape[1] < start + window:
        row['flags'] = 'short_window'
        return row
    block = np.asarray(data[:, start:start+window], dtype=float)
    valid = np.isfinite(block).all(axis=1)
    valid[valid] &= np.ptp(block[valid], axis=1) > 0
    block, labels, groups = block[valid], labels[valid], groups[valid]
    row['n_channels'] = len(labels)
    row['n_digitizers'] = len(set(groups.tolist()))
    if not len(labels):
        row['flags'] = 'no_valid_channels'
        return row
    centered = block - block.mean(axis=1, keepdims=True)
    nfft = 4 * window
    qgrid = 1 - np.fft.rfftfreq(nfft)
    band = (qgrid >= lo) & (qgrid <= hi)
    grid = qgrid[band]
    power = np.abs(np.fft.rfft(centered * np.hanning(window), n=nfft, axis=1)[:, band])**2
    # Normalize each channel by its own in-band median before pooling. The
    # median across BPMs limits domination by a single large-amplitude pickup.
    floors = np.maximum(np.median(power, axis=1), np.finfo(float).tiny)
    spectra = power / floors[:, None]
    ensemble = np.median(spectra, axis=0)
    q, k = _peak(ensemble, grid)
    row['q_candidate'] = q
    floor = max(float(np.median(ensemble)), np.finfo(float).tiny)
    row['prominence_db'] = float(10*np.log10(max(float(ensemble[k]) / floor, np.finfo(float).tiny)))
    per_bpm = grid[np.argmax(spectra, axis=1)]
    row['support_fraction'] = float(np.mean(np.abs(per_bpm - q) <= tolerance))
    unique = sorted(set(groups.tolist()))
    if len(unique) >= 2:
        left = np.isin(groups, unique[::2])
        qa, _ = _peak(np.median(spectra[left], axis=0), grid)
        qb, _ = _peak(np.median(spectra[~left], axis=0), grid)
        row.update(split_abs_dq=abs(qa-qb), split_q_a=qa, split_q_b=qb)
    issues = []
    if len(unique) < 4:
        issues.append('few_digitizers')
    if min(q-lo, hi-q) <= 0.5 / window:
        issues.append('band_edge')
    if row['prominence_db'] < 3.0:
        issues.append('weak_peak')
    if row['support_fraction'] < 0.35:
        issues.append('low_bpm_support')
    if row['split_abs_dq'] is None or row['split_abs_dq'] > tolerance:
        issues.append('split_disagreement')
    row.update(q=None if issues else q, reliable=not issues, flags='|'.join(issues))
    _fit(row, block, labels, reference, q)
    return row


def analyze_plane(positions, names, plane, reference=None, starts=STARTS, window=256, digitizers=None):
    """One flat record per requested zero-based start. Accepted delta = q minus first q."""
    starts = tuple(starts)
    if window < 32 or any(int(s) != s or s < 0 for s in starts):
        raise ValueError('window >= 32 and nonnegative integer start indexes required')
    args = _inputs(positions, names, plane, reference, digitizers)
    rows = [_window(*args, int(start), window) for start in starts]
    if rows:
        for field, delta in [('q', 'delta_q'), ('q_candidate', 'delta_q_candidate')]:
            early = rows[0][field]
            if early is not None:
                for row in rows:
                    if row[field] is not None:
                        row[delta] = row[field] - early
    return rows


def injection_fit(positions, names, plane, reference=None, turns=100, digitizers=None):
    """Independent first-100-turn ensemble tune and fixed-reference sinusoidal fit."""
    return analyze_plane(positions, names, plane, reference, starts=(0,), window=turns,
                         digitizers=digitizers)[0]
