#!/usr/bin/env python3
"""Replay verified Delivery Ring injection captures by shot setting."""
import argparse
import hashlib
import math
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import warnings

# Multiprocess replay does its parallel work across shots.
for variable in ('OPENBLAS_NUM_THREADS', 'OMP_NUM_THREADS', 'MKL_NUM_THREADS', 'VECLIB_MAXIMUM_THREADS'):
    os.environ.setdefault(variable, '1')

import numpy as np
import pandas as pd
import scipy

import captures
import replay
import stage1_analysis
import transient_lib
from report import write_json


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def analyze(args):
    if args.workers < 1 or (args.min_support is not None and args.min_support < 1) or args.bootstrap < 2:
        raise ValueError('workers and minimum support must be positive; bootstrap must be at least two')
    output = args.output.resolve()
    if output.exists() and (not output.is_dir() or any(output.iterdir())):
        raise ValueError(f'output must be a new or empty directory: {output}')
    meta, rows = captures.inputs(args.inventory, args.settings, args.source)
    lattice = transient_lib.load_lattice(args.optics)
    selected = {r[0]['target_ms']: r for r in rows}
    index = dict(schema_version=1, captures=len(rows), units=dict(position='mm', phase='rad', tune='cycles/turn'),
                 first_turn_label=1, hashes={key: sha256(getattr(args, key)) for key in ('inventory', 'optics', 'settings')},
                 code_sha256={f.name: sha256(f) for f in sorted(Path(__file__).parent.glob('*.py')) if not f.name.startswith('test')},
                 numpy=np.__version__, pandas=pd.__version__, scipy=scipy.__version__, settings=[])
    output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output.parent, prefix='.injection-study-') as temp:
        staged = Path(temp) / 'result'
        staged.mkdir()
        groups = meta.groupby('setting', sort=False)
        for number, (setting, shots) in enumerate(groups, 1):
            dirname = '.' if len(groups) == 1 else f'setting-{number:03d}'
            path = staged / dirname
            path.mkdir(exist_ok=True)
            support = args.min_support or min(30, max(3, math.ceil(len(shots) / 4)))
            print(f'{setting}: replaying {len(shots)} shots ({support} required per ensemble center)', flush=True)
            shots.to_csv(path / 'settings.csv', index=False)
            replay.run([selected[t] for t in shots.target_ms], lattice, path, args.workers)
            with warnings.catch_warnings():
                # Missing windows deliberately yield unavailable values in sparse settings.
                warnings.filterwarnings('ignore', category=RuntimeWarning)
                summary = stage1_analysis.run(path, args.optics, support)
            import stage2_phase_models
            stage2_phase_models.run(path, path, n_boot=args.bootstrap)
            if args.synthetic:
                import stage2_synthetic
                stage2_synthetic.run(path, path, args.optics)
            index['settings'].append(dict(setting=setting, directory=dirname, shots=len(shots), minimum_support=support,
                                          status_by_plane=summary['status_by_plane']))
        index['phase_model_bootstrap'] = args.bootstrap
        index['synthetic_recovery'] = args.synthetic
        write_json(staged / 'study.json', index)
        staged.rename(output)
    print(f'{output / "study.json"}', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', type=Path, action='append', required=True,
                        help='directory of archive/receipt pairs (searched recursively), or outer uncompressed tar; repeatable')
    parser.add_argument('--inventory', type=Path, required=True, help='capture inventory JSON')
    parser.add_argument('--optics', type=Path, required=True, help='lattice table with BPMs and END row')
    parser.add_argument('--settings', type=Path, required=True, help='per-shot CSV with target_ms and setting')
    parser.add_argument('--output', type=Path, required=True, help='new or empty output directory')
    parser.add_argument('--workers', type=int, default=1, help='archive reader/fit worker processes')
    parser.add_argument('--min-support', type=int, help='minimum accepted shots per ensemble center')
    parser.add_argument('--bootstrap', type=int, default=200, help='phase-model bootstrap samples')
    parser.add_argument('--synthetic', action='store_true', help='also run four synthetic recovery scenarios per setting')
    args = parser.parse_args()
    try:
        analyze(args)
    except (ValueError, KeyError, OSError) as exc:
        parser.exit(1, f'{parser.prog}: {exc}\n')


if __name__ == '__main__':
    main()
