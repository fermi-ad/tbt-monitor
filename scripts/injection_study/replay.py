"""Two-pass verified replay for one machine setting."""
from contextlib import ExitStack
import csv
from functools import partial
import json
import warnings
from multiprocessing import get_context

import numpy as np
import pandas as pd

from captures import capture
import run_stage1 as R
import stage1_tables as ST
import transient_lib as T


def analyze(record, lattice, trusted):
    cap = capture(record)
    # Some dead BPMs store signaling NaNs. Finite masks exclude those samples.
    with warnings.catch_warnings(), np.errstate(invalid='ignore'):
        warnings.filterwarnings('ignore', category=RuntimeWarning, message='Mean of empty slice')
        rows, arrays = R.analyze(cap, lattice, trusted)
    return cap['target_ms'], cap['panel'], rows, arrays


def trust(path, panels):
    alignment = pd.read_csv(path / 'alignment.csv', dtype={'house': str})
    noise = pd.read_csv(path / 'noise.csv')
    with warnings.catch_warnings():
        warnings.filterwarnings('ignore', category=RuntimeWarning, message='Mean of empty slice')
        table = ST.bpm_summary(alignment, noise)
    table['reason'] = table.apply(ST.verdict, axis=1)
    table['detail'] = table.apply(ST.detail, axis=1)
    table['trusted'] = table.reason == ''
    table.to_csv(path / 'trusted_bpms.csv', index=False, float_format='%.6g')
    listing = {p: {r.bpm: f'{r.reason}: {r.detail}' for r in table[(table.plane == p) & ~table.trusted].itertuples()}
               for p in T.PLANES}
    slips = alignment[alignment.house_slip != 0].groupby(['target_ms', 'panel', 'plane', 'house']).house_slip.first()
    result = dict(**listing, criteria=ST.CRITERIA, captures=panels, thresholds=dict(
        noise_max_mm=ST.NOISE_MAX_MM, phase_coherence_min=ST.COHERENCE_MIN,
        house_slip_share=T.SLIP_SHARE, house_slip_phase_deg=T.SLIP_PHASE_DEG),
        trusted_count={p: int(table[table.plane == p].trusted.sum()) for p in T.PLANES},
        house_slips=[dict(target_ms=int(t), panel=str(pn), plane=pl, house=h, turns=int(s))
                     for (t, pn, pl, h), s in slips.items()])
    (path / 'trusted.json').write_text(json.dumps(result, indent=2) + '\n')
    return listing


def write_arrays(records, path):
    target = np.array([r[0] for r in records], dtype='int64')
    panel = np.array([r[1] for r in records])
    offsets = dict(target_ms=target, panel=panel,
                   block_center_turn_1=T.EARLY[0] + 1 + T.BLOCK * np.arange(R.N_BLOCK) + (T.BLOCK - 1) / 2)
    phasor = dict(target_ms=target, panel=panel, turn_1=np.arange(*T.SVD_SPAN) + 1)
    for p in T.PLANES:
        shots = [a[p] for _, _, a in records]
        names = list(dict.fromkeys(n for shot in shots for n in shot['names']))
        name_index = {n: i for i, n in enumerate(names)}
        offsets[f'names_{p}'] = phasor[f'names_{p}'] = np.array(names)
        for key in ('const', 'ref', 'ref2', 'used', 'svd_used', 'amp', 'raw_amp', 'phase', 'good', 'z'):
            if key in ('const', 'ref', 'ref2', 'used', 'svd_used'):
                dtype = shots[0][key].dtype
                array = np.full((len(shots), len(names), *shots[0][key].shape[1:]),
                                False if dtype == bool else np.nan, dtype=dtype)
                for i, shot in enumerate(shots):
                    array[i, [name_index[n] for n in shot['names']]] = shot[key]
            else:
                array = np.stack([shot[key] for shot in shots])
            dest = offsets if key in ('const', 'ref', 'ref2', 'used') else phasor
            dest[f'{key}_{p}'] = array
    np.savez_compressed(path / 'offset_matrix.npz', **offsets)
    np.savez_compressed(path / 'phasor.npz', **phasor)


def run(records, lattice, path, workers):
    records = sorted(records, key=lambda r: (str(r[0].get('panel', r[0].get('plane', 'all'))), r[0]['target_ms']))
    arrays = []
    workers = min(workers, len(records))
    with ExitStack() as stack:
        mapper = (stack.enter_context(get_context('spawn').Pool(workers)).imap if workers > 1 else map)
        trusted = None
        for tables in (R.S11_ONLY, tuple(R.TABLES)):
            panels = {}
            with ExitStack() as files:
                writers = {}
                for name in tables:
                    handle = files.enter_context((path / f'{name}.csv').open('w', newline=''))
                    writers[name] = csv.writer(handle, lineterminator='\n')
                    writers[name].writerow(R.TABLES[name])
                for target, panel, rows, data in mapper(partial(analyze, lattice=lattice, trusted=trusted), records):
                    panels[panel] = panels.get(panel, 0) + 1
                    if data:
                        arrays.append((target, panel, data))
                    for name, writer in writers.items():
                        writer.writerows([R.cell(row.get(c)) for c in R.TABLES[name]] for row in rows[name])
            if trusted is None:
                trusted = trust(path, panels)
    write_arrays(arrays, path)
