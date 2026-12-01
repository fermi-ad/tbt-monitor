"""Read immutable capture packages from local archive directories or uncompressed tar bundles."""
from dataclasses import dataclass
import hashlib
import io
import json
from pathlib import Path
import subprocess
import tarfile

import numpy as np
import pandas as pd

import transient_lib as T


def digest(data):
    return hashlib.sha256(data).hexdigest()


@dataclass(frozen=True)
class Member:
    path: Path
    offset: int
    size: int

    def read(self):
        with self.path.open('rb') as handle:
            handle.seek(self.offset)
            data = handle.read(self.size)
        if len(data) != self.size:
            raise ValueError(f'{self.path} changed during replay')
        return data


def sources(paths, wanted):
    """Index matching regular-file members once, allowing workers independent random reads."""
    result = {}
    wanted = set(wanted)
    wanted |= {name + '.receipt.json' for name in wanted}

    def add(name, member):
        if name in result:
            raise ValueError(f'{name} appears twice in the capture sources')
        result[name] = member

    for path in paths:
        if path.is_dir():
            for file in path.rglob('spill_*.tar.zst*'):
                if file.name in wanted and file.is_file():
                    add(file.name, Member(file, 0, file.stat().st_size))
        else:
            with tarfile.open(path, 'r:') as outer:
                for entry in outer:
                    name = Path(entry.name).name
                    if name in wanted and entry.isfile():
                        add(name, Member(path, entry.offset_data, entry.size))
    if missing := sorted(wanted - result.keys()):
        raise ValueError(f'missing archive or receipt: {missing[0]}')
    return result


def inventory_records(inventory, paths):
    """Resolve selected targets to their archive and receipt without inspecting signal quality."""
    records = json.loads(inventory.read_text())
    if not isinstance(records, list):
        raise ValueError('inventory must be a JSON array')
    selected = {}
    for r in records:
        if type(r.get('in_window', True)) is not bool:
            raise ValueError('in_window must be a boolean')
        if not r.get('in_window', True):
            continue
        target = r['target_ms']
        if type(target) is not int or target <= 0 or target in selected:
            raise ValueError(f'invalid or repeated inventory target {target}')
        name = r['file']
        if name != f'spill_{target}.tar.zst':
            raise ValueError(f'archive filename differs from target {target}')
        selected[target] = r
    if not selected:
        raise ValueError('empty capture inventory')
    members = sources(paths, [r['file'] for r in selected.values()])
    return [(r, members[r['file']], members[r['file'] + '.receipt.json']) for r in selected.values()]


def inputs(inventory, settings, paths):
    records = inventory_records(inventory, paths)
    selected = {r['target_ms'] for r, _, _ in records}
    meta = pd.read_csv(settings, dtype=str, keep_default_na=False)
    if not {'target_ms', 'setting'}.issubset(meta.columns):
        raise ValueError('settings CSV requires target_ms and setting')
    if not meta.target_ms.str.fullmatch(r'[1-9][0-9]*').all():
        raise ValueError('invalid target_ms in settings')
    meta['target_ms'] = meta.target_ms.astype('int64')
    if (set(meta.target_ms) != set(selected) or meta.target_ms.duplicated().any()
            or meta.setting.str.strip().eq('').any()):
        raise ValueError('settings must name each selected target exactly once, with a nonempty setting')
    return meta, records


def verified_waveforms(record):
    """Verify the complete package before exposing its manifest and exact-length float32 streams."""
    row, archive, receipt_file = record
    target = row['target_ms']
    receipt = json.loads(receipt_file.read())
    packed = archive.read()
    if (receipt.get('verified') is not True or receipt['target_ms'] != target
            or receipt.get('event_id', f'spill_{target}') != f'spill_{target}'
            or row.get('bytes', len(packed)) != len(packed)
            or receipt['bytes'] != len(packed) or receipt['sha256'] != row['sha256']
            or digest(packed) != row['sha256']):
        raise ValueError(f'{target}: archive SHA-256, size, identity or verification receipt differs')
    raw = subprocess.run(['zstd', '-dc'], input=packed, stdout=subprocess.PIPE, check=True).stdout
    with tarfile.open(fileobj=io.BytesIO(raw), mode='r:') as package:
        members = {}
        for entry in package:
            if entry.isfile():
                if entry.name in members:
                    raise ValueError(f'{target}: duplicate archive member {entry.name}')
                members[entry.name] = entry
            elif not entry.isdir():
                raise ValueError(f'{target}: invalid archive member {entry.name}')

        def read(name):
            return package.extractfile(members.pop(name)).read()
        content = read('manifest.json')
        if digest(content) != receipt['manifest_sha256'] or receipt['manifest_sha256'] != row['manifest_sha256']:
            raise ValueError(f'{target}: manifest SHA-256 differs')
        manifest = json.loads(content)
        if (manifest['target_ms'] != target or manifest['synthetic'] is not False
                or manifest['beam_evidence']['passed'] is not True
                or len(manifest['streams']) != receipt['captured_streams']
                or manifest['raw_payload_format'] != 'redis_stream_field_underscore_little_endian_f32_bytes'):
            raise ValueError(f'{target}: invalid beam evidence, sample format, stream count or manifest identity')
        data = {}
        for s in manifest['streams']:
            name = s['source_id']
            payload = read(s['payload_file'])
            if (name in data or digest(payload) != s['checksum_sha256'] or len(payload) != 4 * s['sample_count']
                    or len(payload) != s['payload_bytes'] or s['plane'] != name[:1]):
                raise ValueError(f'{target}: invalid or duplicate payload for {name}')
            data[name] = np.frombuffer(payload, dtype='<f4')
        members.pop('capture_summary.txt', None)  # Optional producer metadata, covered by the archive digest.
        if members:
            raise ValueError(f'{target}: undeclared files in capture')
    layout = manifest['stream_inventory']
    names = [s['source_id'] for s in layout]
    if len(names) != len(set(names)) or not data.keys() <= set(names):
        raise ValueError(f'{target}: manifest stream layout differs from payloads')
    return manifest, data


def capture(record):
    row = record[0]
    manifest, data = verified_waveforms(record)
    target = row['target_ms']
    layout = manifest['stream_inventory']
    out = dict(target_ms=target, archive=row['file'], panel=str(row.get('panel', row.get('plane', 'all'))))
    # Keep the configured BPM order. Absent streams and short windows carry missing values.
    for plane in T.PLANES:
        channels = [s for s in layout if s['plane'] == plane]
        if not channels:
            raise ValueError(f'{target}: configured layout has no {plane} BPMs')
        d = dict(names=[s['source_id'] for s in channels], digitizers=[s['digitizer'] for s in channels])
        for key, (lo, hi) in [('early', (0, T.EARLY[1])), ('late', T.LATE), ('late2', T.LATE2)]:
            block = np.full((len(channels), hi - lo), np.nan, dtype='<f4')
            for i, name in enumerate(d['names']):
                if name in data:
                    span = data[name][lo:hi]
                    block[i, :len(span)] = span
            d[key] = block
        out[plane] = d
    return out
