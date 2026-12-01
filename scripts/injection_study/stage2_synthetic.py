#!/usr/bin/env python3
"""S2.3 synthetic validation of the Stage 1 estimators.

    stage2_synthetic.py --input DIR --output DIR --lattice FILE

Builds captures from the real lattice and BPM layout with 1 mm per-turn noise and a
known tune, envelope, momentum offset and vertical orbit kick, then runs the same
run_stage1.analyze and trusted-list code the hosts ran. Twenty shots per scenario:

    step    step-and-settle tune; envelope that decays and revives by amplitude alone
    flat    the same envelope and orbit with a constant tune (false-step control)
    beat    the same tune; the horizontal envelope comes from two lines 1/1100 apart
    house   the step scenario with house 6 one turn early on six shots

Every scenario has one BPM a turn off and one dead BPM per plane, and a corrupted
first sample. A median of 20 shots carries noise of its own, so the tune tolerances
are tested as "not exceeded by more than three standard errors"; the raw largest
error and the noise level are written next to each verdict. Turn labels are one-based;
time t in the truth functions is the array index, so turn label = t + 1.
"""
import argparse
import json
import warnings
from pathlib import Path

import numpy as np
import pandas as pd
from scipy.interpolate import PchipInterpolator

import run_stage1 as R
import stage1_tables as ST
import transient_lib as T
from report import clean

SEED = 20261130
N_SHOTS = 20
NOISE_MM = 1.0
SCENARIOS = ('step', 'flat', 'beat', 'house')
TUNE = {'H': dict(q_inf=0.6540, a=-0.0125, tau1=160.0, b=0.0097, tau2=2500.0),
        'V': dict(q_inf=0.7320, a=0.0105, tau1=150.0, b=-0.0087, tau2=3000.0)}
ENVELOPE = {'H': ([0, 100, 250, 400, 559, 700, 866, 1000, 1200, 1600, 2100],
                  [2.3, 2.25, 1.75, 1.0, 0.44, 0.9, 1.23, 1.15, 0.8, 0.32, 0.42]),
            'V': ([0, 240, 400, 600, 740, 900, 1025, 2100], [0.63, 0.76, 0.6, 0.32, 0.15, 0.2, 0.22, 0.26])}
ENV = {p: PchipInterpolator(*ENVELOPE[p]) for p in T.PLANES}
BEAT = dict(dq=-1 / 1100.0, ratio=0.64, strong_mm=1.4, decay_turns=1800.0)      # horizontal plane of the beat scenario
DELTA0, DELTA_SD, DELTA_LATE2 = 5.4e-4, 1.7e-4, 2.9e-4
KICK = dict(phase_turns=9.678, amp=-0.2325, amp_rel_sd=0.3)                     # mm per sqrt(m), vertical
SLIP = {'H': +1, 'V': -1}                                                       # the single slipped BPM per plane
HOUSE, HOUSE_SHIFT, HOUSE_SHOTS = '6', +1, 6
STEP_CENTERS = 600                                                              # "through the step": centers up to here
TUNE_LIMIT, BIAS_LIMIT, SHIFT_LIMIT = 0.0005, 0.0002, 5.0
ESTIMATORS = (('S1.3 64', 'spectral_dense', 64), ('S1.3 128', 'spectral_dense', 128),
              ('S1.4 32', 'phase_tune', 32), ('S1.4 64', 'phase_tune', 64))


class UnavailableLayout(ValueError):
    """The configured channels cannot express the synthetic injection controls."""


def layout(input_dir, lattice_path):
    lattice = T.load_lattice(lattice_path)
    al = pd.read_csv(input_dir / 'alignment.csv', usecols=['target_ms', 'plane', 'bpm', 'digitizer'])
    if al.empty:
        raise UnavailableLayout('alignment contains no BPMs')
    al = al[al.target_ms == al.target_ms.iloc[0]]
    geo = {}
    for p in T.PLANES:
        part = al[al.plane == p]
        names = list(part.bpm)
        houses = {T.house(n) for n in names}
        if not {'4', '5', HOUSE} <= houses:
            raise UnavailableLayout(f'{p}: synthetic slipped and dead BPMs and slipped house require houses 4, 5 and {HOUSE}')
        if len(names) - 2 < R.MIN_SVD_CHANNELS:
            raise UnavailableLayout(f'{p}: the phase test needs at least {R.MIN_SVD_CHANNELS} BPMs after two injected faults')
        lat = T.lattice_arrays(lattice, names, p)
        if p == 'H' and not np.ptp(lat['disp']) > 0:
            raise UnavailableLayout('horizontal BPMs have no dispersion variation')
        geo[p] = dict(names=names, digitizers=list(part.digitizer), lat=lat,
                      ring_tune=lattice['END']['nu_x' if p == 'H' else 'nu_y'],
                      slipped=next(n for n in names if T.house(n) == '4'), dead=next(n for n in names if T.house(n) == '5'))
    psi = 2 * np.pi * geo['V']['lat']['nu']
    geo['V']['kick_pattern'] = np.sqrt(geo['V']['lat']['beta'] / 1000.0) * np.cos(
        np.abs(psi - 2 * np.pi * KICK['phase_turns']) - np.pi * geo['V']['ring_tune'])
    return lattice, geo


# ---- truth ---------------------------------------------------------------------------------------------------

def tune_true(t, plane, shot):
    """Tune of the (stronger) betatron line at time t."""
    m, s = TUNE[plane], shot['step_scale'][plane]
    return m['q_inf'] + m['a'] + m['b'] + shot['q_shift'][plane] + s * (
        m['a'] * (np.exp(-t / m['tau1']) - 1) + m['b'] * (np.exp(-t / m['tau2']) - 1))


def phase_true(t, plane, shot):
    """2 pi times the integral of tune_true from 0 to t."""
    m, s = TUNE[plane], shot['step_scale'][plane]
    base = m['q_inf'] + m['a'] + m['b'] + shot['q_shift'][plane] - s * (m['a'] + m['b'])
    return 2 * np.pi * (base * t + s * (m['a'] * m['tau1'] * (1 - np.exp(-t / m['tau1']))
                                         + m['b'] * m['tau2'] * (1 - np.exp(-t / m['tau2']))))


def beat_terms(t):
    """Envelope factor and tune offset of the sum of a line and a weaker line BEAT['dq'] away."""
    r, d = BEAT['ratio'], 2 * np.pi * BEAT['dq'] * t
    norm = 1 + r * r + 2 * r * np.cos(d)
    return np.sqrt(norm), BEAT['dq'] * r * (r + np.cos(d)) / norm


def centroid_tune(t, plane, shot, scenario):
    """Rate of the centroid phase: the line tune, plus the beat term where two lines are present."""
    q = tune_true(t, plane, shot)
    return q + beat_terms(t)[1] if (scenario == 'beat' and plane == 'H') else q


def amplitude_true(t, plane, shot, scenario):
    tt = np.clip(t, 0, None)
    if scenario == 'beat' and plane == 'H':
        return shot['amp_scale'][plane] * BEAT['strong_mm'] * np.exp(-tt / BEAT['decay_turns']) * beat_terms(tt)[0]
    return shot['amp_scale'][plane] * ENV[plane](tt)


def delta_true(t, shot):
    return shot['delta0'] - 1.45e-4 * np.clip((t - 600) / 1450.0, 0, 1)


def kick_true(t, shot):
    rise = 1 - np.exp(-(np.clip(t - 100, 0, None) / 250.0)**2)
    return KICK['amp'] * shot['kick_scale'] * rise * (1 - 0.3 * np.clip((t - 700) / 1000.0, 0, 1))


# ---- synthesis -----------------------------------------------------------------------------------------------

def make_capture(scenario, i, rng, geo):
    shot = dict(q_shift={p: rng.normal(0, 3e-4) for p in T.PLANES},
                step_scale={p: 0.0 if scenario == 'flat' else 1 + rng.normal(0, 0.04) for p in T.PLANES},
                amp_scale={p: rng.uniform(0.75, 1.25) for p in T.PLANES},
                phi0={p: rng.uniform(0, 2 * np.pi) for p in T.PLANES},
                delta0=rng.normal(DELTA0, DELTA_SD), kick_scale=1 + rng.normal(0, KICK['amp_rel_sd']),
                house_slip=scenario == 'house' and i < HOUSE_SHOTS)
    cap = dict(target_ms=1_000_000 * (1 + SCENARIOS.index(scenario)) + i, panel='S')
    for p in T.PLANES:
        g = geo[p]
        names, lat = g['names'], g['lat']
        shift = np.array([SLIP[p] if n == g['slipped'] else (HOUSE_SHIFT if shot['house_slip'] and T.house(n) == HOUSE else 0)
                          for n in names], dtype=float)
        root = np.sqrt(lat['beta'] / np.median(lat['beta']))
        static = rng.normal(0, 0.3, len(names))
        blocks = {}
        for key, (lo, hi) in (('early', (0, T.EARLY[1])), ('late', T.LATE), ('late2', T.LATE2)):
            t = np.arange(lo, hi)[None, :] + shift[:, None]              # a shifted channel stores turn k + s at sample k
            x = np.repeat(static[:, None], hi - lo, axis=1)
            if key == 'early':
                carrier = phase_true(t, p, shot) + shot['phi0'][p] + 2 * np.pi * lat['nu'][:, None]
                if scenario == 'beat' and p == 'H':
                    tt = np.clip(t, 0, None)
                    a = shot['amp_scale'][p] * BEAT['strong_mm'] * np.exp(-tt / BEAT['decay_turns'])
                    x += root[:, None] * a * (np.cos(carrier) + BEAT['ratio'] * np.cos(carrier + 2 * np.pi * BEAT['dq'] * t))
                else:
                    x += root[:, None] * amplitude_true(t, p, shot, scenario) * np.cos(carrier)
                if p == 'H':
                    x += lat['disp'][:, None] * delta_true(t, shot)
                else:
                    x += g['kick_pattern'][:, None] * kick_true(t, shot)
                x[:, 0] += 8.0                                            # the corrupted first stored sample
            elif key == 'late2' and p == 'H':
                x += lat['disp'][:, None] * DELTA_LATE2
            x += rng.normal(0, NOISE_MM, x.shape)
            x[names.index(g['dead'])] = np.nan
            blocks[key] = (x / T.MM_PER_RAW).astype('<f4')
        cap[p] = dict(names=names, digitizers=g['digitizers'], **blocks)
    return cap, shot


# ---- evaluation ----------------------------------------------------------------------------------------------

def trusted_list(alignment, noise):
    table = ST.bpm_summary(pd.DataFrame(alignment), pd.DataFrame(noise))
    table['reason'] = table.apply(ST.verdict, axis=1)
    table['detail'] = table.apply(ST.detail, axis=1)
    listing = {p: {r.bpm: f'{r.reason}: {r.detail}' for r in table[(table.plane == p) & (table.reason != '')].itertuples()}
               for p in T.PLANES}
    return table, listing


def best_shift(centers, est, truth_at):
    """Turn shift tau that best maps the truth onto the estimates: est(c) = truth(c - tau)."""
    grid = np.arange(-40, 40.25, 0.25)
    cost = [np.nansum((est - truth_at(centers - tau))**2) for tau in grid]
    return float(grid[int(np.argmin(cost))])


def run_scenario(scenario, rng, lattice, geo, checks, curves):
    caps = [make_capture(scenario, i, rng, geo) for i in range(N_SHOTS)]
    first = [R.analyze(cap, lattice, None)[0] for cap, _ in caps]
    table, listing = trusted_list([r for rows in first for r in rows['alignment']], [r for rows in first for r in rows['noise']])
    done = [R.analyze(cap, lattice, listing) for cap, _ in caps]
    shots = [shot for _, shot in caps]

    def add(plane, check, value, limit='', passed=None, note=''):
        checks.append(dict(scenario=scenario, plane=plane, check=check, value=value, limit=limit,
                           passed='' if passed is None else bool(passed), note=note))

    # S1.1: the slipped and the dead BPM, false exclusions, per-shot house verdicts
    for p in T.PLANES:
        g = geo[p]
        row = table[(table.plane == p) & (table.bpm == g['slipped'])].iloc[0]
        add(p, 'S1.1 slipped BPM verdict', row.reason, 'one_turn_off', row.reason == 'one_turn_off',
            f"{g['slipped']} stored {SLIP[p]:+d} turn; best lag {int(row.lag_mode):+d} on {1 - row.lag0_share:.0%} of shots, "
            f"typical phase residual {row.typical_phase_resid_deg:+.0f} deg")
        row = table[(table.plane == p) & (table.bpm == g['dead'])].iloc[0]
        add(p, 'S1.1 dead BPM verdict', row.reason, 'nonfinite', row.reason == 'nonfinite', g['dead'])
        extra = sorted(set(listing[p]) - {g['slipped'], g['dead']})
        add(p, 'S1.1 other BPMs excluded', len(extra), 0, len(extra) == 0, ' '.join(extra))
        add(p, 'S1.1 late noise, median over BPMs (mm)', round(float(table[table.plane == p].noise_median_mm.median()), 4),
            f'{NOISE_MM} input', None, 'two singular modes are removed, so about 0.98 of the input is expected')
        found = [{h: s for h, s in ((r['house'], r['house_slip']) for r in rows['alignment'] if r['plane'] == p) if s}
                 for rows, _ in done]
        want = [{HOUSE: HOUSE_SHIFT} if s['house_slip'] else {} for s in shots]
        hits = sum(f == w for f, w in zip(found, want) if w)
        false = sum(bool(f) for f, w in zip(found, want) if not w)
        if scenario == 'house':
            add(p, 'S1.1 house slip found on slipped shots', hits, HOUSE_SHOTS, hits == HOUSE_SHOTS)
        add(p, 'S1.1 house slip reported on aligned shots', false, 0, false == 0)

    # S1.3 and S1.4 against the truth at the stated turn
    for p in T.PLANES:
        for label, source, window in ESTIMATORS:
            key = 'q' if source == 'spectral_dense' else 'q_phase'
            span, stride = (T.SVD_SPAN, T.PHASE_STRIDE) if source == 'phase_tune' else (T.EARLY, T.DENSE_STRIDE)
            cent = np.arange(span[0], span[1] - window + 1, stride) + 1 + (window - 1) / 2
            est, pull = [], []
            for (rows, _), shot in zip(done, shots):
                part = [r for r in rows[source] if r['plane'] == p and r['window_turns'] == window]
                if source == 'phase_tune' and part and any(f in part[0]['shot_flags'] for f in ('lattice_mismatch', 'no_phasor')):
                    part = []
                q = np.array([np.nan if r[key] is None else r[key] for r in part]) if part else np.full(len(cent), np.nan)
                err = q - centroid_tune(cent - 1, p, shot, scenario)
                est.append(err)
                if source == 'phase_tune' and part:
                    pull.append(err / np.array([np.nan if r['q_phase_se'] is None else r['q_phase_se'] for r in part]))
            err = np.array(est)
            n = np.isfinite(err).sum(axis=0)
            med = np.where(n >= N_SHOTS // 2, np.nanmedian(err, axis=0), np.nan)
            nominal = dict(q_shift={q: 0.0 for q in T.PLANES}, step_scale={q: 0.0 if scenario == 'flat' else 1.0 for q in T.PLANES})
            truth = centroid_tune(cent - 1, p, nominal, scenario)
            strong = tune_true(cent - 1, p, nominal)
            for c, k, m, lo, hi, tr, st in zip(cent, n, med, np.nanquantile(err, 0.25, axis=0), np.nanquantile(err, 0.75, axis=0),
                                               truth, strong):
                curves.append(dict(scenario=scenario, plane=p, estimator=label, center_turn_1=c, n=int(k), n_shots=N_SHOTS,
                                   truth=tr, line_tune=st, median_error=m, error_q25=lo if k else np.nan,
                                   error_q75=hi if k else np.nan))
            step, later = cent <= STEP_CENTERS, cent > STEP_CENTERS
            # A median of 20 shots carries noise, so the tolerance is tested as "not exceeded by more than 3 SE".
            spread = (np.nanquantile(err, 0.75, axis=0) - np.nanquantile(err, 0.25, axis=0)) / 1.349
            se = np.where(n >= N_SHOTS // 2, 1.2533 * spread / np.sqrt(np.maximum(n, 1)), np.nan)
            supported = int(np.isfinite(med[step]).sum())
            if supported == 0:
                add(p, f'{label}: supported centers to {STEP_CENTERS}', 0, 'at least one', False, 'insufficient_support')
                continue
            noise_rms = float(np.sqrt(np.nanmean(se[step]**2)))
            over = int(np.nansum(np.abs(med[step]) - 3 * se[step] > TUNE_LIMIT))
            add(p, f'{label}: centers to {STEP_CENTERS} with |median error| above {TUNE_LIMIT} by more than 3 SE', over, 0,
                over == 0, f'{supported} of {int(step.sum())} centers have at least {N_SHOTS // 2} shots')
            add(p, f'{label}: largest |median error|, centers to {STEP_CENTERS}', round(float(np.nanmax(np.abs(med[step]))), 6),
                '', None, f'noise alone gives an RMS of {noise_rms:.6f} per center')
            bias = float(np.nanmean(med[step]))
            bias_se = noise_rms / np.sqrt(max(supported * T.DENSE_STRIDE / window, 1))
            add(p, f'{label}: mean error, centers to {STEP_CENTERS}', round(bias, 6), BIAS_LIMIT,
                abs(bias) - 3 * bias_se <= BIAS_LIMIT, f'standard error {bias_se:.6f}')
            if np.isfinite(med[later]).any():
                add(p, f'{label}: largest |median error|, later centers', round(float(np.nanmax(np.abs(med[later]))), 6), '',
                    None, f'{int(np.isfinite(med[later]).sum())} of {int(later.sum())} centers supported')
            add(p, f'{label}: per-shot RMS error, centers to {STEP_CENTERS}', round(float(np.sqrt(np.nanmean(err[:, step]**2))), 6))
            if pull:
                z = np.array(pull)[:, step]
                add(p, f'{label}: SD of error / reported error', round(float(np.nanstd(z)), 3), '', None,
                    'near 1 when the reported uncertainty matches the scatter')
            if scenario != 'flat':
                edge = cent <= 520
                taus = []
                for e, shot in zip(err, shots):
                    if np.isfinite(e[edge]).sum() >= 0.8 * edge.sum():
                        value = e[edge] + centroid_tune(cent[edge] - 1, p, shot, scenario)
                        taus.append(best_shift(cent[edge], value, lambda c, s=shot: centroid_tune(c - 1, p, s, scenario)))
                if taus:
                    tau = float(np.median(taus))
                    add(p, f'{label}: turn offset of the recovered step (turns)', round(tau, 2), SHIFT_LIMIT,
                        abs(tau) <= SHIFT_LIMIT, f'{len(taus)} shots; shot SD {np.std(taus):.2f}; positive = reported late')
            if scenario == 'flat':
                band = (cent >= 330) & (cent <= 410)
                false_step = np.nanmedian(np.nanmean(err[:, band], axis=1) - err[:, 0])
                add(p, f'{label}: step reported for a constant tune', round(float(false_step), 6), 0.0002,
                    abs(false_step) <= 0.0002, 'centers 330-410 minus the first window')
            if scenario == 'beat' and p == 'H' and label == 'S1.4 64':
                near = (cent >= 500) & (cent <= 600)
                seen = np.nanmax(med[near] + truth[near] - strong[near])
                add(p, 'S1.4 64: apparent excursion at the envelope minimum', round(float(seen), 6), '', None,
                    f"analytic, at one turn: {-BEAT['dq'] * BEAT['ratio'] / (1 - BEAT['ratio']):+.6f}; 64-turn mean: "
                    f"{np.max([np.mean(beat_terms(np.arange(c - 33, c + 31))[1]) for c in cent[near]]):+.6f}")

    # S1.2: momentum offset and the vertical kick
    blocks = np.array([[r['center_turn_1'] for r in done[0][0]['offsets'] if r['plane'] == 'H']])[0]
    d_err = np.array([[r.get('delta', np.nan) for r in rows['offsets'] if r['plane'] == 'H'] - np.array(
        [delta_true(np.arange(c - 16.5, c + 15.5), shot).mean() for c in blocks]) for (rows, _), shot in zip(done, shots)])
    d_se = np.median([r.get('delta_se', np.nan) for r in done[0][0]['offsets'] if r['plane'] == 'H'])
    add('H', 'S1.2 delta: largest |median error| over blocks', float(f'{np.abs(np.median(d_err, axis=0)).max():.3g}'), 2e-5,
        np.abs(np.median(d_err, axis=0)).max() <= 2e-5, f'input level {DELTA0:.2e} with a drift of -1.45e-04 after turn 600')
    add('H', 'S1.2 delta: per-block scatter / reported error', round(float(d_err.std() / d_se), 3), '', None,
        f'reported error {d_se:.2e} per block')
    k_err = []
    for (rows, arrays), shot in zip(done, shots):
        a = arrays['V']
        use, pat = a['used'], geo['V']['kick_pattern']
        rel = a['const'][use].astype(float) - a['ref'][use].astype(float)[:, None]
        got = pat[use] @ rel / (pat[use] @ pat[use])
        k_err.append(got - np.array([kick_true(np.arange(c - 16.5, c + 15.5), shot).mean() for c in blocks]))
    k_err = np.array(k_err)
    add('V', 'S1.2 vertical kick: largest |median error| (mm/sqrt m)', round(float(np.abs(np.median(k_err, axis=0)).max()), 5),
        0.01, np.abs(np.median(k_err, axis=0)).max() <= 0.01, f"input amplitude {KICK['amp']} at its peak")
    add('V', 'S1.2 vertical kick: per-block scatter (mm/sqrt m)', round(float(k_err.std()), 5))
    flags = sorted({f for rows, _ in done for r in rows['shots'] for f in r['shot_flags'].split('|') if f})
    add('HV', 'shot flags raised', ' '.join(flags) if flags else 'none')
    return dict(excluded=listing, slipped={p: geo[p]['slipped'] for p in T.PLANES}, dead={p: geo[p]['dead'] for p in T.PLANES})


def run(input_dir, output_dir, lattice_path):
    output_dir = Path(output_dir)
    output_dir.mkdir(exist_ok=True, parents=True)
    unavailable = None
    try:
        lattice, geo = layout(Path(input_dir), lattice_path)
    except UnavailableLayout as exc:
        unavailable = str(exc)
    rng = np.random.default_rng(SEED)
    checks, curves, record = [], [], {}
    for scenario in (SCENARIOS if unavailable is None else ()):
        with warnings.catch_warnings():
            warnings.filterwarnings('ignore', category=RuntimeWarning, message='All-NaN slice encountered|Mean of empty slice')
            record[scenario] = run_scenario(scenario, rng, lattice, geo, checks, curves)
        print('done', scenario, flush=True)
    checks = pd.DataFrame(checks, columns=['scenario', 'plane', 'check', 'value', 'limit', 'passed', 'note'])
    curves = pd.DataFrame(curves, columns=['scenario', 'plane', 'estimator', 'center_turn_1', 'n', 'n_shots',
                                          'truth', 'line_tune', 'median_error', 'error_q25', 'error_q75'])
    checks.to_csv(output_dir / 'synthetic_recovery.csv', index=False)
    curves.to_csv(output_dir / 'synthetic_curves.csv', index=False, float_format='%.8g')
    judged = checks[checks.passed != '']
    summary = dict(seed=SEED, shots_per_scenario=N_SHOTS, noise_mm=NOISE_MM, tune_model=TUNE, envelope_anchors_mm=ENVELOPE,
                   beat=BEAT, delta=dict(level=DELTA0, shot_sd=DELTA_SD), kick=KICK, single_slip=SLIP,
                   house=dict(house=HOUSE, turns=HOUSE_SHIFT, shots=HOUSE_SHOTS), limits=dict(tune=TUNE_LIMIT, mean_error=BIAS_LIMIT, turns=SHIFT_LIMIT),
                   scenarios=record, checks_judged=int(len(judged)), checks_passed=int((judged.passed == True).sum()),  # noqa: E712
                   failed=judged[judged.passed == False].drop(columns='passed').to_dict('records'))  # noqa: E712
    if unavailable:
        summary.update(status='insufficient_support', reason=unavailable)
    summary = clean(summary)
    (output_dir / 'synthetic_summary.json').write_text(json.dumps(summary, indent=1, allow_nan=False) + '\n')
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--input', type=Path, required=True, help='directory containing alignment.csv')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--lattice', type=Path, required=True)
    args = parser.parse_args()
    summary = run(args.input, args.output, args.lattice)
    print(json.dumps({k: summary[k] for k in ('status', 'reason', 'checks_judged', 'checks_passed', 'failed') if k in summary}, indent=1))


if __name__ == '__main__':
    main()
