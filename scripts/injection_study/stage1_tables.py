"""Across-shot BPM quality metrics and trusted-channel selection."""
import numpy as np
import pandas as pd

# Trusted-list criteria, applied per BPM over every in-window capture.
CRITERIA = dict(
    nonfinite='nonfinite samples in the fitted spans on more than half of the captures',
    phase_incoherent='resultant length of the lattice-corrected phase residual across captures below 0.5',
    one_turn_off='best integer lag is nonzero on more than half of the captures and the typical phase residual exceeds 90 deg',
    noisy='median late-block noise above 2.0 mm',
)
NOISE_MAX_MM = 2.0
COHERENCE_MIN = 0.5


def bpm_summary(alignment, noise):
    """Per-BPM alignment and noise figures over all captures; houses that slipped on a shot are left out of the phase figures."""
    def phase(group):
        z = np.exp(1j * np.deg2rad(group.phase_resid_deg.dropna()))
        lag = group.lag_best.dropna()
        return pd.Series(dict(
            phase_coherence=abs(z.mean()) if len(z) else np.nan,
            typical_phase_resid_deg=np.rad2deg(np.angle(z.mean())) if len(z) else np.nan,
            lag0_share=(lag == 0).mean() if len(lag) else np.nan,
            lag_mode=lag.mode().iloc[0] if len(lag) else np.nan,
            corr_lag0_median=group.corr_lag0.median(), amp_ratio_median=group.amp_ratio.median()))
    aligned = alignment[alignment.house_slip == 0]
    out = aligned.groupby(['plane', 'bpm'], sort=False).apply(phase, include_groups=False)
    counts = alignment.groupby(['plane', 'bpm'], sort=False).size()
    out = out.reindex(counts.index)
    out['captures'] = counts
    out['finite_share'] = alignment.groupby(['plane', 'bpm'], sort=False).finite.mean()
    out['house_slip_captures'] = alignment.groupby(['plane', 'bpm'], sort=False).house_slip.apply(lambda s: int((s != 0).sum()))
    group = noise.groupby(['plane', 'bpm'], sort=False)
    out['noise_finite_share'] = group.finite.mean()
    out['noise_median_mm'] = group.noise_mm.median()
    out['noise_p90_mm'] = group.noise_mm.quantile(0.9)
    out['turn_to_turn_median_mm'] = group.turn_to_turn_mm.median()
    out['coherent_rms_median_mm'] = group.coherent_rms_mm.median()
    out['ref_drift_median_mm'] = group.ref_drift_mm.median()
    first = alignment.drop_duplicates(['plane', 'bpm']).set_index(['plane', 'bpm'])
    out['digitizer'], out['s_cm'] = first.digitizer, first.s_cm
    return out.reset_index()


def verdict(row):
    if row.finite_share < 0.5 or row.noise_finite_share < 0.5:
        return 'nonfinite'
    if not np.isfinite(row.phase_coherence) or not np.isfinite(row.noise_median_mm):
        return 'insufficient_support'
    if row.phase_coherence < COHERENCE_MIN:
        return 'phase_incoherent'
    if row.lag0_share < 0.5 and abs(row.typical_phase_resid_deg) > 90:
        return 'one_turn_off'
    if row.noise_median_mm > NOISE_MAX_MM:
        return 'noisy'
    return ''


def detail(row):
    if row.reason == 'nonfinite':
        return f'finite on {row.finite_share:.0%} of captures'
    if row.reason == 'phase_incoherent':
        return f'phase coherence {row.phase_coherence:.2f}; late noise {row.noise_median_mm:.1f} mm'
    if row.reason == 'one_turn_off':
        return (f'best lag {int(row.lag_mode):+d} on {1 - row.lag0_share:.0%} of captures; typical phase residual '
                f'{row.typical_phase_resid_deg:+.0f} deg; lag-0 correlation {row.corr_lag0_median:+.2f}')
    if row.reason == 'noisy':
        return f'late noise {row.noise_median_mm:.2f} mm'
    return ''
