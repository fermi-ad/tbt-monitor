"""Compare the native fixed-window estimator with NumPy on every selected verified capture."""
import argparse
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from captures import inventory_records, verified_waveforms
from drift_method import analyze_plane

WINDOWS = {'early': (1, 129), 'late': (337, 465)}  # zero-based half-open stored samples
MIN_LATTICE_OVERLAP = {'injection-tune-delta-v1': 0.80, 'injection-tune-delta-v2': 0.60}


def stream_identity(stream):
    return dict(id=stream['source_id'], digitizer=stream['digitizer'], source_key=stream['stream_key'],
                source_stream_id=stream['stream_id'], intensity_stream_id=None)


def native_result(manifest, channels, binary, optics):
    streams = manifest['streams']
    mode = manifest.get('mode_evidence', {})
    if not (mode.get('qualified') is True and all(
            mode.get('digitizers', {}).get(s['digitizer'], {}).get('qualified') is True for s in streams)):
        raise ValueError(f"{manifest['target_ms']}: archive lacks a qualified global or digitizer mode")
    layout = {s['source_id']: s for s in manifest['stream_inventory']}
    traces = []
    for s in streams:
        name = s['source_id']
        raw = channels[name][:WINDOWS['late'][1]]
        samples = raw.astype(object)
        samples[~np.isfinite(raw)] = None  # JSON null round-trips to a nonfinite Rust sample.
        traces.append(dict(**stream_identity(s), plane=s['plane'], ring_order=layout[name]['ring_order'],
                           beam_threshold=0, samples=samples.tolist(), intensity=None))
    ms = manifest['target_ms']
    proof = {'reason': '', **manifest['beam_evidence']}
    record = dict(input=dict(schema_version=1, acquisition_id=f'spill_{ms}', source_time_ms=ms,
                  captured_at_ms=ms, synthetic=manifest['synthetic'], injection_modes=mode, traces=traces),
                  beam_evidence=proof)
    result = subprocess.run([binary], input=json.dumps(record, allow_nan=False), text=True, check=True,
                            stdout=subprocess.PIPE, env={**os.environ, 'TBT_INJECTION_OPTICS_FILE': str(optics)})
    return json.loads(result.stdout)


def reference_window(streams, channels, optics, plane, bounds, beam, min_overlap):
    lo, hi = bounds
    members, positions = [], []
    for s in streams:
        name = s['source_id']
        raw = channels[name][lo:hi]
        if (s['plane'] == plane and s['digitizer'] and name in optics and len(raw) == hi-lo
                and np.isfinite(raw).all() and np.ptp(raw) > 0):
            members.append(s)
            positions.append(raw)
    expected = dict(q=None, candidate_q=None, spatial_overlap=None, mirror_overlap=None,
                    split_abs_dq=None, support_fraction=None, prominence_db=None, numerical_passed=False,
                    n_channels=len(members), n_digitizers=len({s['digitizer'] for s in members}),
                    contributing_bpms=[s['source_id'] for s in members],
                    contributing_sources=[stream_identity(s) for s in members],
                    turn_start_1=lo+1, turn_stop_1=hi)
    if not positions:
        return expected
    names = [s['source_id'] for s in members]
    matrix = np.asarray(positions, dtype=float)
    spectral, = analyze_plane(matrix, names, plane, starts=(0,), window=hi-lo,
                              digitizers=[s['digitizer'] for s in members])
    q = spectral['q_candidate']
    phase = np.arange(hi-lo) * (2*np.pi*q)
    design = np.column_stack((np.ones(hi-lo), np.cos(phase), np.sin(phase)))
    _, cosine, sine = np.linalg.lstsq(design, matrix.T, rcond=None)[0]
    measured = cosine - 1j*sine
    lattice = np.array([optics[name] for name in names])
    norm = np.linalg.norm(lattice)*np.linalg.norm(measured)
    expected.update(candidate_q=q, **{k: spectral[k] for k in ('split_abs_dq', 'support_fraction', 'prominence_db')})
    if norm > 0 and np.isfinite(norm):
        direct = float(abs(np.vdot(lattice, measured))/norm)
        mirror = float(abs(lattice @ measured)/norm)
        passed = len(names) >= 20 and spectral['reliable'] and direct >= min_overlap and direct - mirror >= 0.10
        covered = (beam['gate_version'] == 'raw-intensity-fixed-pairs-v1' and beam['passed']
                   and beam['joint_supported_turns'] > 0 and beam['window_start'] is not None
                   and beam['window_end'] is not None and beam['window_start'] <= lo and hi <= beam['window_end'])
        expected.update(q=q if passed and covered else None, spatial_overlap=direct, mirror_overlap=mirror,
                        numerical_passed=bool(passed))
    return expected


def compare_value(actual, expected, location):
    if isinstance(expected, (float, np.floating)):
        matches = actual is not None and math.isclose(actual, expected, rel_tol=0, abs_tol=1e-9)
    else:
        matches = actual == expected
    if not matches:
        raise ValueError(f'{location}: native {actual!r}, expected {expected!r}')


def compare(args):
    records = inventory_records(args.inventory, args.source)
    optics_path = args.optics.resolve()
    optics_hash = hashlib.sha256(optics_path.read_bytes()).hexdigest()
    with optics_path.open() as handle:
        optics = {r['bpm']: np.sqrt(float(r['beta_cm']))*np.exp(2j*np.pi*float(r['phase_turns']))
                  for r in csv.DictReader(handle)}
    accepted = dict(H=0, V=0)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=args.output.parent) as directory:
        staged = Path(directory)/'compared.jsonl'
        with staged.open('w') as out:
            for record in records:
                manifest, channels = verified_waveforms(record)
                streams = sorted(manifest['streams'], key=lambda s: s['source_id'])
                ms = manifest['target_ms']
                with np.errstate(invalid='ignore'):  # dead BPMs can carry signaling NaNs
                    native = native_result(manifest, channels, args.native.resolve(), optics_path)
                for field, value in [('source_time_ms', ms), ('acquisition_id', f'spill_{ms}'),
                                     ('beam_evidence', 'archive_gate'), ('optics_table_sha256', optics_hash)]:
                    compare_value(native[field], value, f'{ms}/{field}')
                min_overlap = MIN_LATTICE_OVERLAP[native['algorithm']]
                compare_value(set(native['planes']), {'H', 'V'}, f'{ms}/planes')
                for plane, result in native['planes'].items():
                    tunes = []
                    for label, bounds in WINDOWS.items():
                        ref = reference_window(
                            streams, channels, optics, plane, bounds, manifest['beam_evidence'], min_overlap
                        )
                        for key, value in ref.items():
                            compare_value(result[label][key], value, f'{ms}/{plane}/{label}/{key}')
                        tunes.append(ref['q'])
                    delta = None if None in tunes else tunes[1]-tunes[0]
                    compare_value(result['delta_q'], delta, f'{ms}/{plane}/delta_q')
                    insufficient = any(result[w]['n_channels'] < 20 for w in WINDOWS)
                    expected_state = 'valid' if delta is not None else 'unavailable' if insufficient else 'suppressed'
                    compare_value(result['state'], expected_state, f'{ms}/{plane}/state')
                    accepted[plane] += delta is not None
                row = record[0]
                out.write(json.dumps(dict(archive=row['file'], archive_sha256=row['sha256'],
                          manifest_sha256=row['manifest_sha256'], native=native), allow_nan=False)+'\n')
        staged.replace(args.output)
    return dict(captures=len(records), accepted=accepted, output=str(args.output))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--inventory', type=Path, required=True)
    parser.add_argument('--source', type=Path, action='append', required=True, help='archive directory or outer tar')
    parser.add_argument('--optics', type=Path, required=True, help='pinned native BPM, beta_cm, phase_turns CSV')
    parser.add_argument('--native', type=Path, required=True, help='compiled injection_prefix example')
    parser.add_argument('--output', type=Path, required=True, help='per-capture JSONL, replaced on success')
    print(json.dumps(compare(parser.parse_args())))
