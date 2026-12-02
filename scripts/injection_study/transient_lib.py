"""Stage 1 of the injection tune transient study: verified loading and estimators.

Turn 1 is capture array index 0. Positions use mm (raw x 70.9) unless a name ends in _raw.
"""
from pathlib import Path

import numpy as np
from drift_method import BAND, NOMINAL_POSITION_SCALE, analyze_plane, injection_fit

MM_PER_RAW = NOMINAL_POSITION_SCALE
EARLY = (1, 2049)          # array indexes of turns 2-2,049
LATE = (10000, 12048)      # turns 10,001-12,048: reference orbit and noise
LATE2 = (20000, 22048)     # turns 20,001-22,048: reference-orbit drift check
PLANES = ('H', 'V')


def load_lattice(path):
    """Lattice rows keyed by BPM name (HP301, VP202). Lengths cm -> mm; phases in turns."""
    table = {}
    for number, line in enumerate(Path(path).read_text().splitlines(), 1):
        line = line.partition('#')[0].strip()
        if not line:
            continue
        p = line.split()
        if len(p) != 13:
            raise ValueError(f'{path}, line {number}: expected 13 optics columns')
        name, v = p[1], [float(x) for x in p[2:]]
        if not np.isfinite(v).all() or v[1] <= 0 or v[3] <= 0:
            raise ValueError(f'{path}, line {number}: optics must be finite and beta must be positive')
        row = dict(s_cm=v[0], beta_x_mm=10 * v[1], alpha_x=v[2], beta_y_mm=10 * v[3], alpha_y=v[4],
                   disp_x_mm=10 * v[5], disp_xp=v[6], disp_y_mm=10 * v[7], disp_yp=v[8], nu_x=v[9], nu_y=v[10])
        if name.startswith(('iBPH', 'iBPV')):
            name = name[3] + 'P' + name[4:]
        elif name != 'END':
            raise ValueError(f'unexpected lattice element {name}')
        if name in table:
            raise ValueError(f'{path}, line {number}: duplicate lattice element {name}')
        table[name] = row
    if 'END' not in table:
        raise ValueError(f'{path}: missing END row with ring tunes')
    return table


def lattice_arrays(lattice, names, plane):
    """beta (mm), phase advance (turns), dispersion (mm) and s (cm) for BPM names of one plane."""
    k = 'x' if plane == 'H' else 'y'
    rows = [lattice[n] for n in names]
    return dict(beta=np.array([r[f'beta_{k}_mm'] for r in rows]), nu=np.array([r[f'nu_{k}'] for r in rows]),
                disp=np.array([r[f'disp_{k}_mm'] for r in rows]), s_cm=np.array([r['s_cm'] for r in rows]),
                model_tune=lattice['END'][f'nu_{k}'] % 1.0)


# ---------------------------------------------------------------------------
# Shared numerical pieces
# ---------------------------------------------------------------------------

def tone_fit(x, q, index):
    """Constant + cos + sin least squares per row, the design drift_method._fit uses.

    x[row, k] is sampled at array indexes `index`; the phase origin is array index 0,
    so x = const + Re(z exp(2 pi i q index)). Returns const, z and residual RMS per row.
    """
    omega = 2 * np.pi * q * np.asarray(index, dtype=float)
    design = np.column_stack((np.ones(len(omega)), np.cos(omega), np.sin(omega)))
    coef = x @ np.linalg.pinv(design).T
    resid = x - coef @ design.T
    return coef[:, 0], coef[:, 1] - 1j * coef[:, 2], np.sqrt(np.mean(resid**2, axis=1))


def wrap(angle):
    return (np.asarray(angle) + np.pi) % (2 * np.pi) - np.pi


def finite_rows(*blocks):
    ok = np.ones(blocks[0].shape[0], dtype=bool)
    for b in blocks:
        ok &= np.isfinite(b).all(axis=1)
    return ok


# ---------------------------------------------------------------------------
# S1.1 alignment and noise
# ---------------------------------------------------------------------------

ALIGN_FIT = (1, 101)        # turns 2-101
LAG_SPAN = (4, 204)         # 200 turns; leaves room for the lags without index 0
# Lags of +-1 only: with Qx near 2/3 a three-turn shift is nearly invisible, so -2 and +1 cannot be told apart.
LAGS = (-1, 0, 1)


def alignment(raw_early, names, digitizers, plane, lattice):
    """Per-BPM alignment evidence for one plane of one capture.

    Phase test: fit turns 2-101 at the ensemble tune, remove the lattice phase and
    sqrt(beta), and compare each BPM with the robust cluster center.
    Lag test: correlate each BPM with the lattice-phased ensemble built from all
    other BPMs at integer lags; lag s > 0 means the channel is s turns ahead.
    """
    lat = lattice_arrays(lattice, names, plane)
    x = raw_early.astype(float) * MM_PER_RAW
    span = x[:, 1:LAG_SPAN[1] + max(LAGS) + 1]
    ok = finite_rows(span)
    first = injection_fit(raw_early[:, 1:], names, plane, turns=ALIGN_FIT[1] - ALIGN_FIT[0], digitizers=digitizers)
    q0 = first['q_candidate']
    rows = [dict(bpm=n, digitizer=d, s_cm=s, finite=bool(f), q_ensemble=q0, ensemble_reliable=first['reliable'])
            for n, d, s, f in zip(names, digitizers, lat['s_cm'], ok)]
    if q0 is None or ok.sum() < 8:
        return rows
    idx = np.arange(*ALIGN_FIT)
    const, z, rms = tone_fit(x[ok][:, idx], q0, idx)
    root = np.sqrt(lat['beta'][ok] / 1000.0)
    theta = 2 * np.pi * lat['nu'][ok]
    w = z * np.exp(-1j * theta) / root
    center = np.median(w.real) + 1j * np.median(w.imag)
    resid = np.angle(w * np.conj(center))
    # Lag test against the leave-one-out, lattice-phased ensemble.
    k = np.arange(1, LAG_SPAN[1] + max(LAGS) + 1)
    y = x[ok][:, k]
    y = y - y.mean(axis=1, keepdims=True)
    a = np.column_stack((root * np.cos(theta), -root * np.sin(theta)))
    gram, rhs = a.T @ a, a.T @ y
    best = np.zeros(len(a), dtype=int)
    corr = np.zeros((len(a), len(LAGS)))
    seg = slice(LAG_SPAN[0] - 1, LAG_SPAN[1] - 1)       # positions of LAG_SPAN inside k
    for i in range(len(a)):
        gram_other = gram - np.outer(a[i], a[i])
        if np.linalg.matrix_rank(gram_other) < 2:
            return rows
        sol = np.linalg.solve(gram_other, rhs - np.outer(a[i], y[i]))
        template = a[i] @ sol
        own = y[i, seg] - y[i, seg].mean()
        for j, lag in enumerate(LAGS):
            t = template[seg.start + lag:seg.stop + lag]
            t = t - t.mean()
            corr[i, j] = float(own @ t / np.sqrt((own @ own) * (t @ t)))
        best[i] = LAGS[int(np.argmax(corr[i]))]
    j = 0
    for row in rows:
        if not row['finite']:
            continue
        order = np.sort(corr[j])
        row.update(amp_mm=float(abs(z[j])), amp_over_sqrt_beta=float(abs(w[j])), amp_ratio=float(abs(w[j]) / abs(center)),
                   phase_resid_deg=float(np.rad2deg(resid[j])), fit_rms_mm=float(rms[j]), offset_mm=float(const[j]),
                   lag_best=int(best[j]), corr_lag0=float(corr[j, LAGS.index(0)]), corr_best=float(order[-1]),
                   corr_margin=float(order[-1] - order[-2]), cluster_phase_deg=float(np.rad2deg(np.angle(center))),
                   cluster_amp=float(abs(center)))
        j += 1
    return rows


SLIP_SHARE = 0.7            # share of a house's finite BPMs that must agree on the lag
SLIP_PHASE_DEG = 45.0       # tolerance on the house phase residual against 2 pi q s


def house(name):
    """Service building of a BPM: the first digit of its number (HP619 -> '6')."""
    return name[2]


def house_slips(rows):
    """Houses of one plane of one capture that sit a whole turn off the others.

    A house is slipped by s turns when at least SLIP_SHARE of its finite BPMs have
    best lag s (s != 0) and the circular mean of their phase residuals lies within
    SLIP_PHASE_DEG of 360 q s, the residual such a shift produces. Returns {house: s}.
    """
    out = {}
    for h in sorted({house(r['bpm']) for r in rows}):
        group = [r for r in rows if house(r['bpm']) == h and r.get('lag_best') is not None]
        if len(group) < 4:
            continue
        lags = [r['lag_best'] for r in group]
        s = max(set(lags), key=lags.count)
        if s == 0 or lags.count(s) < SLIP_SHARE * len(group):
            continue
        mean = np.angle(np.mean(np.exp(1j * np.deg2rad([r['phase_resid_deg'] for r in group]))))
        expected = 2 * np.pi * group[0]['q_ensemble'] * s
        if abs(np.rad2deg(wrap(mean - expected))) <= SLIP_PHASE_DEG:
            out[h] = int(s)
    return out


def late_noise(raw_late, names):
    """Per-BPM noise (mm) on the late block after removing the mean and two leading singular modes.

    The two temporal modes come from channels whose robust scale is within twice the
    plane median, so one noisy digitizer cannot define the coherent motion. They are
    then regressed out of every finite channel.
    """
    x = raw_late.astype(float) * MM_PER_RAW
    ok = finite_rows(x)
    rows = [dict(bpm=n, finite=bool(f)) for n, f in zip(names, ok)]
    if ok.sum() < 4:
        return rows
    y = x[ok] - x[ok].mean(axis=1, keepdims=True)
    scale = 1.4826 * np.median(np.abs(y - np.median(y, axis=1, keepdims=True)), axis=1)
    scale[scale <= 0] = 1.0
    quiet = scale <= 2 * np.median(scale)
    u, s, vt = np.linalg.svd(y[quiet] / scale[quiet, None], full_matrices=False)
    coherent = (y @ vt[:2].T) @ vt[:2]
    resid = y - coherent
    energy = s**2 / np.sum(s**2)
    j = 0
    for row in rows:
        if not row['finite']:
            continue
        row.update(noise_mm=float(np.sqrt(np.mean(resid[j]**2))), raw_rms_mm=float(np.sqrt(np.mean(y[j]**2))),
                   turn_to_turn_mm=float(np.sqrt(np.mean(np.diff(resid[j])**2) / 2)),
                   coherent_rms_mm=float(np.sqrt(np.mean(coherent[j]**2))), late_mean_mm=float(x[ok][j].mean()),
                   in_mode_fit=bool(quiet[j]), mode12_energy=float(energy[:2].sum()), mode3_energy=float(energy[2]) if len(energy) > 2 else None)
        j += 1
    return rows


# ---------------------------------------------------------------------------
# S1.3 dense short-window spectra (existing estimator, gates unchanged)
# ---------------------------------------------------------------------------

DENSE_WINDOWS = (64, 128)
DENSE_STRIDE = 16
DENSE_KEEP = ('turn_start_1', 'turn_stop_1', 'window_turns', 'q_candidate', 'q', 'reliable', 'flags', 'n_channels',
              'n_digitizers', 'support_fraction', 'split_abs_dq', 'prominence_db', 'tolerance_q')


def dense_starts(window, stride=DENSE_STRIDE, span=EARLY):
    return tuple(range(span[0], span[1] - window + 1, stride))


def dense_spectra(raw_early, names, digitizers, plane):
    """analyze_plane at 64 and 128 turns, stride 16, over turns 2-2,049. All channels of the plane."""
    rows = []
    for window in DENSE_WINDOWS:
        for r in analyze_plane(raw_early, names, plane, starts=dense_starts(window), window=window, digitizers=digitizers):
            row = {k: r[k] for k in DENSE_KEEP}
            row['center_turn_1'] = 0.5 * (r['turn_start_1'] + r['turn_stop_1'])
            amp = r['ensemble_amp_raw_median']
            row['ensemble_amp_mm'] = None if amp is None else amp * MM_PER_RAW
            rows.append(row)
    return rows


# ---------------------------------------------------------------------------
# S1.2 block offsets
# ---------------------------------------------------------------------------

BLOCK = 32


def block_offsets(x_mm, tunes):
    """Constant of the constant + cos + sin fit per BPM in 32-turn blocks over turns 2-2,049.

    x_mm[bpm, k] covers array indexes EARLY; tunes[block] is the ensemble tune used
    for that block. Returns offsets, betatron amplitudes and fit residual RMS, each [bpm, block].
    """
    n_block = (EARLY[1] - EARLY[0]) // BLOCK
    const = np.empty((x_mm.shape[0], n_block))
    amp = np.empty_like(const)
    rms = np.empty_like(const)
    for b in range(n_block):
        idx = np.arange(EARLY[0] + b * BLOCK, EARLY[0] + (b + 1) * BLOCK)
        const[:, b], z, rms[:, b] = tone_fit(x_mm[:, idx - EARLY[0]], tunes[b], idx)
        amp[:, b] = np.abs(z)
    return const, amp, rms


def block_tunes(dense_rows, fallback):
    """Tune per 32-turn block: the 64-turn window candidate with the nearest center."""
    rows = [r for r in dense_rows if r['window_turns'] == 64 and r['q_candidate'] is not None]
    n_block = (EARLY[1] - EARLY[0]) // BLOCK
    centers = EARLY[0] + 1 + BLOCK * np.arange(n_block) + (BLOCK - 1) / 2      # one-based turn label
    if not rows:
        return np.full(n_block, fallback), centers
    c = np.array([r['center_turn_1'] for r in rows])
    q = np.array([r['q_candidate'] for r in rows])
    return q[np.argmin(np.abs(c[None, :] - centers[:, None]), axis=1)], centers


def dispersion_fit(offsets, disp_mm, sigma):
    """Per block: offsets[bpm] = D[bpm] * delta + residual, weighted by 1/sigma^2.

    Returns delta, its noise-propagated standard error, the same fit with a free
    common intercept, the residuals [bpm, block] and reduced chi-square per block.
    """
    w = 1.0 / sigma**2
    sdd = np.sum(w * disp_mm**2)
    delta = (w * disp_mm) @ offsets / sdd
    resid = offsets - np.outer(disp_mm, delta)
    chi2 = (w[:, None] * resid**2).sum(axis=0) / max(len(disp_mm) - 1, 1)
    design = np.column_stack((disp_mm, np.ones(len(disp_mm))))
    cov = np.linalg.inv(design.T @ (w[:, None] * design))
    both = cov @ (design.T @ (w[:, None] * offsets))
    return dict(delta=delta, delta_se=np.full(offsets.shape[1], 1 / np.sqrt(sdd)), delta_free=both[0],
                intercept=both[1], delta_free_se=np.full(offsets.shape[1], np.sqrt(cov[0, 0])),
                resid=resid, chi2=chi2)


# ---------------------------------------------------------------------------
# S1.4 turn-resolved tune from the BPM matrix
# ---------------------------------------------------------------------------

SVD_SPAN = (1, 1025)        # array indexes of turns 2-1,025
PHASE_WINDOWS = (32, 64)
PHASE_STRIDE = 16
PHASE_GATE = 0.5            # rad
MIN_USED = 0.75             # fraction of unmasked turns a window needs
NOISE_MODES = 6             # singular modes beyond this index are treated as noise


def slow_trend(const, n_turns):
    """Piecewise-linear orbit through the 32-turn block constants, extrapolated at the ends."""
    centers = np.arange(const.shape[1]) * BLOCK + (BLOCK - 1) / 2
    k = np.arange(n_turns)
    seg = np.clip(np.searchsorted(centers, k) - 1, 0, len(centers) - 2)
    frac = (k - centers[seg]) / BLOCK
    return const[:, seg] + (const[:, seg + 1] - const[:, seg]) * frac


def svd_phasor(x_mm, const, sigma, lat, q_ref, plane):
    """Betatron phasor z(n) over turns 2-1,025 from the leading singular mode pair.

    x_mm[bpm, k] covers array indexes EARLY for trusted finite channels; const are
    their 32-turn block offsets, used to remove the slow orbit; sigma is the per-BPM
    noise (mm) used as the scale. With the two temporal quadratures orthogonal and
    of equal norm over the span, the unit temporal vectors v1 + i v2 are a rotation
    of the true phasor, so the phase needs no ellipse correction.
    """
    n = SVD_SPAN[1] - SVD_SPAN[0]
    y = (x_mm[:, :n] - slow_trend(const, n)) / sigma[:, None]
    u, s, vt = np.linalg.svd(y, full_matrices=False)
    z = vt[0] + 1j * vt[1]
    index = np.arange(*SVD_SPAN)
    # Handedness: the phasor must rotate at the upper-branch tune.
    lo, hi = BAND[plane]
    spec = np.abs(np.fft.fft(z * np.hanning(n), 8 * n))**2
    freq = np.fft.fftfreq(8 * n) % 1.0
    upper = spec[(freq >= lo) & (freq <= hi)].sum()
    lower = spec[(freq >= 1 - hi) & (freq <= 1 - lo)].sum()
    spatial = (s[0] * u[:, 0] - 1j * s[1] * u[:, 1]) * sigma        # mm per unit z
    if lower > upper:
        z, spatial, upper = np.conj(z), np.conj(spatial), lower
    model = np.sqrt(lat['beta'] / 1000.0) * np.exp(2j * np.pi * lat['nu'])
    overlap = np.vdot(model, spatial)
    coherence = abs(overlap) / (np.linalg.norm(model) * np.linalg.norm(spatial))
    mirror = abs(np.vdot(model, np.conj(spatial))) / (np.linalg.norm(model) * np.linalg.norm(spatial))
    phase_resid = wrap(np.angle(spatial) - np.angle(model) - np.angle(overlap))
    gain = np.median(np.abs(spatial))                                # mm at the median BPM per unit |z|
    # The scale sigma comes from turns 10,001-12,048. The trailing singular values measure
    # the noise actually present in this span in the same units (1.0 = the late-block level).
    noise_scale = float(np.sqrt(np.mean(s[NOISE_MODES:]**2) / n))
    noise_z = noise_scale * np.sqrt(0.5 * (1 / s[0]**2 + 1 / s[1]**2))     # per quadrature
    zeta = z * np.exp(-2j * np.pi * q_ref * index)
    return dict(z=z, zeta=zeta, index=index, gain_mm=gain, noise_z=noise_z, noise_scale=noise_scale,
                singular=s[:6].copy(),
                band_fraction=float(upper / spec.sum()), lattice_coherence=float(coherence),
                mirror_coherence=float(mirror),
                lattice_phase_rms_deg=float(np.rad2deg(np.sqrt(np.mean(phase_resid**2)))),
                spatial=spatial)


def phase_tune(ph, q_ref):
    """Local tune from the weighted least-squares slope of the unwrapped residual phase.

    Turns whose phase noise estimate exceeds PHASE_GATE are masked. The phase is
    unwrapped on an 8-turn coherent average and each turn is then placed within pi
    of that reference, so a single noisy turn cannot add a cycle. Weights are |z|^2.
    Returns per-window rows and per-turn amplitude (mm), phase and mask.
    """
    z, zeta, index = ph['z'], ph['zeta'], ph['index']
    n = len(z)
    power = np.abs(z)**2
    smooth = np.convolve(np.pad(power, (8, 7), mode='edge'), np.ones(16) / 16, mode='valid')
    signal = np.sqrt(np.maximum(smooth - 2 * ph['noise_z']**2, 0.0))        # noise-debiased local amplitude
    with np.errstate(divide='ignore'):
        sigma_phi = np.where(signal > 0, ph['noise_z'] / np.maximum(signal, 1e-300), np.inf)
    good = sigma_phi <= PHASE_GATE
    reference = np.convolve(np.pad(zeta, (4, 3), mode='edge'), np.ones(8) / 8, mode='valid')
    phase = np.full(n, np.nan)
    if good.sum() >= 2:
        coarse = np.unwrap(np.angle(reference[good]))
        phase[good] = coarse + np.angle(zeta[good] * np.conj(reference[good]))
    rows = []
    for window in PHASE_WINDOWS:
        for start in range(0, n - window + 1, PHASE_STRIDE):
            sl = slice(start, start + window)
            use = good[sl]
            noise = np.median(sigma_phi[sl])
            row = dict(window_turns=window, turn_start_1=int(index[start]) + 1, turn_stop_1=int(index[start]) + window,
                       center_turn_1=float(index[start]) + 1 + (window - 1) / 2, n_used=int(use.sum()),
                       q_phase=None, q_phase_se=None, chi2=None,
                       amp_mm=float(ph['gain_mm'] * np.sqrt(np.mean(signal[sl]**2))),
                       phase_noise_rad=float(noise) if np.isfinite(noise) else None, passed=False)
            if use.sum() >= MIN_USED * window:
                k = index[sl][use].astype(float)
                w = power[sl][use]
                kbar = np.sum(w * k) / np.sum(w)
                sxx = np.sum(w * (k - kbar)**2)
                slope = np.sum(w * (k - kbar) * phase[sl][use]) / sxx
                level = np.sum(w * phase[sl][use]) / np.sum(w)
                resid = phase[sl][use] - level - slope * (k - kbar)
                var = np.sum(w**2 * (k - kbar)**2 * sigma_phi[sl][use]**2) / sxx**2
                row.update(q_phase=float(q_ref + slope / (2 * np.pi)), q_phase_se=float(np.sqrt(var) / (2 * np.pi)),
                           chi2=float(np.mean((resid / sigma_phi[sl][use])**2)), passed=True)
            rows.append(row)
    return rows, dict(amp_mm=ph['gain_mm'] * signal, raw_amp_mm=ph['gain_mm'] * np.abs(z), phase=phase, good=good,
                      sigma_phi=sigma_phi)
