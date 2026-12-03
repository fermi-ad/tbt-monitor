#!/usr/bin/env python3
"""Verified, key-only transfer of immutable Delivery Ring position archives.

The receive command is suitable for an SSH authorized_keys forced command. It
uses only its configured root and never evaluates SSH_ORIGINAL_COMMAND. The
wire protocol is one bounded JSON line followed by the declared archive bytes.
"""
from __future__ import annotations

import argparse
import contextlib
import datetime as dt
import fcntl
import hashlib
import io
import json
import math
import os
from pathlib import Path, PurePosixPath
import random
import re
import selectors
import shutil
import signal
import sqlite3
import struct
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import uuid


HEADER_LIMIT = 64 * 1024
REPLY_LIMIT = 1024 * 1024
UNCOMPRESSED_LIMIT = 512 * 1024 * 1024
COMPRESSED_LIMIT = UNCOMPRESSED_LIMIT + 16 * 1024 * 1024
MANIFEST_LIMIT = 2 * 1024 * 1024
CHUNK = 1024 * 1024
INTENSITY_PREFIX_TURNS = 1000
RELATIVE_ARCHIVE = re.compile(r"(\d{4})/(\d{2})/(\d{2})/spill_(\d+)\.tar\.zst\Z")
SHA256 = re.compile(r"[0-9a-f]{64}\Z")
STREAM_ID = re.compile(r"(\d+)-(\d+)\Z")


class TransferError(Exception):
    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


def now_ms() -> int:
    return time.time_ns() // 1_000_000


@contextlib.contextmanager
def receiver_deadline(seconds: float):
    """Bound every receiver stage, including a caller that never sends EOF."""
    if not math.isfinite(seconds) or seconds <= 0:
        raise TransferError("configuration_error", "receiver deadline must be finite and positive")
    if threading.current_thread() is not threading.main_thread():
        raise TransferError("configuration_error", "receiver must run in the Unix main thread")
    previous_handler = signal.getsignal(signal.SIGALRM)
    previous_timer = signal.setitimer(signal.ITIMER_REAL, 0)
    started = time.monotonic()

    def expired(_signal, _frame):
        raise TransferError("receiver_timeout", "archive receiver request exceeded its deadline")

    try:
        signal.signal(signal.SIGALRM, expired)
        duration = min(seconds, previous_timer[0]) if previous_timer[0] > 0 else seconds
        signal.setitimer(signal.ITIMER_REAL, duration)
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous_handler)
        if previous_timer[0] > 0:
            remaining = max(.000001, previous_timer[0] - (time.monotonic() - started))
            signal.setitimer(signal.ITIMER_REAL, remaining, previous_timer[1])


def integer(value: object, name: str, minimum: int = 0) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < minimum:
        raise TransferError("protocol_error", f"invalid {name}")
    return value


def fsync_directory(path: Path) -> None:
    descriptor = os.open(path, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def atomic_json(path: Path, value: object) -> None:
    data = (json.dumps(value, sort_keys=True, allow_nan=False) + "\n").encode()
    temporary = path.with_name(f".{path.name}.{uuid.uuid4().hex}.tmp")
    try:
        with temporary.open("xb") as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, path)
        fsync_directory(path.parent)
    finally:
        with contextlib.suppress(FileNotFoundError):
            temporary.unlink()


def safe_relative(value: object) -> str:
    if not isinstance(value, str) or not value or "\\" in value or "\x00" in value:
        raise TransferError("protocol_error", "invalid relative path")
    path = PurePosixPath(value)
    if path.is_absolute() or any(part in (".", "..", "") for part in value.split("/")):
        raise TransferError("protocol_error", "unsafe relative path")
    return value


def rooted_path(root: Path, relative: str, create_parents: bool = False) -> Path:
    relative = safe_relative(relative)
    current = root
    for part in PurePosixPath(relative).parts[:-1]:
        child = current / part
        if child.is_symlink():
            raise TransferError("unsafe_path", "archive path contains a symbolic link")
        if create_parents and not child.exists():
            child.mkdir()
            fsync_directory(current)
        if child.exists() and not child.is_dir():
            raise TransferError("unsafe_path", "archive parent is not a directory")
        current = child
    target = current / PurePosixPath(relative).name
    if target.is_symlink():
        raise TransferError("unsafe_path", "archive file is a symbolic link")
    target.resolve(strict=False).relative_to(root.resolve())
    return target


def validate_header(header: object) -> dict:
    if not isinstance(header, dict) or header.get("op") not in ("health", "status", "put"):
        raise TransferError("protocol_error", "unknown receiver operation")
    if header["op"] == "health":
        return header
    relative = safe_relative(header.get("relative_path"))
    match = RELATIVE_ARCHIVE.fullmatch(relative)
    if not match:
        raise TransferError("protocol_error", "archive path is not canonical")
    target_ms = int(match.group(4))
    expected_date = dt.datetime.fromtimestamp(target_ms / 1000, dt.timezone.utc)
    if tuple(map(int, match.group(1, 2, 3))) != (expected_date.year, expected_date.month, expected_date.day):
        raise TransferError("protocol_error", "archive date disagrees with event timestamp")
    if header.get("event_id") != f"spill_{target_ms}":
        raise TransferError("protocol_error", "archive identity disagrees with path")
    if not isinstance(header.get("sha256"), str) or not SHA256.fullmatch(header["sha256"]):
        raise TransferError("protocol_error", "invalid archive SHA256")
    size = integer(header.get("bytes"), "archive byte count", 1)
    if size > COMPRESSED_LIMIT:
        raise TransferError("archive_too_large", "compressed archive exceeds the receiver limit")
    return header


def read_header(stream) -> dict:
    line = stream.readline(HEADER_LIMIT + 1)
    if not line or len(line) > HEADER_LIMIT or not line.endswith(b"\n"):
        raise TransferError("protocol_error", "missing or oversized receiver header")
    try:
        return validate_header(json.loads(line))
    except (ValueError, UnicodeDecodeError, OverflowError) as exc:
        raise TransferError("protocol_error", f"invalid receiver header: {exc}") from exc


def capacity(root: Path, reserve_bytes: int, reserve_fraction: float) -> dict:
    usage = shutil.disk_usage(root)
    reserve = max(reserve_bytes, math.ceil(usage.total * reserve_fraction))
    return {"total_bytes": usage.total, "free_bytes": usage.free,
            "reserve_bytes": reserve, "available_for_archives_bytes": max(0, usage.free - reserve)}


def hash_file(path: Path) -> tuple[str, int]:
    result = hashlib.sha256()
    size = 0
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(CHUNK), b""):
            result.update(block)
            size += len(block)
    return result.hexdigest(), size


def validate_beam_evidence(evidence: object, streams: list[dict]) -> None:
    if not isinstance(evidence, dict) or evidence.get("passed") is not True:
        raise TransferError("invalid_archive", "archive has no qualified beam evidence")
    version = evidence.get("gate_version")
    if not isinstance(version, str) or not re.fullmatch(r"[a-z0-9][a-z0-9._-]{0,127}", version):
        raise TransferError("invalid_archive", "beam gate version is missing or invalid")
    start = integer(evidence.get("window_start"), "beam window_start")
    end = integer(evidence.get("window_end"), "beam window_end", 1)
    supported = integer(evidence.get("joint_supported_turns"), "joint_supported_turns")
    if end - start != 512 or end > 50000 or not 487 <= supported <= 512:
        raise TransferError("invalid_archive", "beam evidence does not meet the qualified 512-turn window")
    channels, digitizers, houses = (evidence.get(name) for name in ("channels", "digitizers", "houses"))
    for name, values in (("channels", channels), ("digitizers", digitizers), ("houses", houses)):
        if not isinstance(values, list) or not all(isinstance(value, str) and value for value in values):
            raise TransferError("invalid_archive", f"invalid supporting beam {name}")
        if len(values) != len(set(values)):
            raise TransferError("invalid_archive", f"duplicate supporting beam {name}")
    if not 3 <= len(digitizers) <= 30 or len(houses) != len(digitizers) or len(channels) != 2 * len(digitizers):
        raise TransferError("invalid_archive", "beam evidence needs H/V pairs across at least three houses")
    thresholds = evidence.get("thresholds")
    if not isinstance(thresholds, dict) or set(thresholds) != set(channels):
        raise TransferError("invalid_archive", "beam thresholds do not match the supporting channels")
    by_id = {}
    for row in streams:
        identity = row.get("source_id")
        if not isinstance(identity, str) or not identity or identity in by_id:
            raise TransferError("invalid_archive", "captured source identities are missing or duplicated")
        if not all(isinstance(row.get(field), str) and row[field] for field in ("digitizer", "house")):
            raise TransferError("invalid_archive", "captured source locations are missing")
        by_id[identity] = row
    supporting_boards = set()
    for index, digitizer in enumerate(digitizers):
        pair = channels[index * 2:index * 2 + 2]
        if any(identity not in by_id for identity in pair):
            raise TransferError("invalid_archive", "beam evidence names an uncaptured source")
        rows = [by_id[identity] for identity in pair]
        if [row.get("plane") for row in rows] != ["H", "V"] or rows[0].get("bpm_ip") != rows[1].get("bpm_ip"):
            raise TransferError("invalid_archive", "beam evidence does not use a fixed H/V pair on each board")
        supporting_boards.add(rows[0]["bpm_ip"])
        for identity, row in zip(pair, rows):
            if row["digitizer"] != digitizer or row["house"] != houses[index]:
                raise TransferError("invalid_archive", "beam evidence disagrees with the captured source location")
            if integer(row.get("sample_count"), "supporting sample_count", 1) < end:
                raise TransferError("invalid_archive", "beam window exceeds its supporting position recording")
            threshold = thresholds[identity]
            try:
                valid_threshold = not isinstance(threshold, bool) and isinstance(threshold, (int, float)) and math.isfinite(threshold) and threshold >= 0
            except OverflowError:
                valid_threshold = False
            if not valid_threshold:
                raise TransferError("invalid_archive", "invalid supporting raw-intensity threshold")
    if len(supporting_boards) != len(digitizers):
        raise TransferError("invalid_archive", "beam evidence repeats a physical digitizer")


def rows_by_source_id(rows: object, name: str) -> dict[str, dict]:
    if not isinstance(rows, list) or not 1 <= len(rows) <= 120:
        raise TransferError("invalid_archive", f"invalid {name} inventory")
    indexed = {}
    for row in rows:
        source_id = row.get("source_id") if isinstance(row, dict) else None
        if not isinstance(source_id, str) or not 1 <= len(source_id) <= 64 or source_id in indexed:
            raise TransferError("invalid_archive", f"invalid or duplicate {name} identity")
        indexed[source_id] = row
    return indexed


def intensity_mask(value: object, turns: int) -> bytes:
    if not isinstance(value, str) or len(value) != 2 * ((turns + 7) // 8) or not re.fullmatch(r"[0-9a-f]+", value):
        raise TransferError("invalid_archive", "invalid early intensity mask")
    mask = bytes.fromhex(value)
    if turns % 8 and mask[-1] >> (turns % 8):
        raise TransferError("invalid_archive", "nonzero intensity mask padding bits")
    return mask


def validate_intensity_prefixes(manifest: dict, expected: dict[str, dict]) -> None:
    if type(manifest.get("intensity_prefix_turns")) is not int or manifest["intensity_prefix_turns"] != INTENSITY_PREFIX_TURNS:
        raise TransferError("invalid_archive", "invalid archived intensity prefix size")
    inventory = rows_by_source_id(manifest.get("stream_inventory"), "position inventory")
    positions = rows_by_source_id(manifest.get("streams"), "position stream")
    partners = rows_by_source_id(manifest.get("source_provenance"), "intensity source provenance")
    prefixes = rows_by_source_id(manifest.get("intensity_prefixes"), "intensity prefix")
    evidence = manifest.get("early_intensity_evidence")
    masks = evidence.get("sources") if isinstance(evidence, dict) else None
    if (inventory.keys() != prefixes.keys() or not isinstance(masks, dict)
            or masks.keys() != positions.keys() or evidence.get("version") != "raw-intensity-threshold-mask-v1"):
        raise TransferError("invalid_archive", "incomplete intensity prefix inventory or paired masks")
    for source_id, row in prefixes.items():
        status, position = row.get("status"), positions.get(source_id)
        unavailable = status in ("missing", "invalid")
        reason = row.get("reason")
        if unavailable and (len(row) != 3 or not isinstance(reason, str) or not 1 <= len(reason) <= 160):
            raise TransferError("invalid_archive", "invalid unavailable intensity prefix row")
        if position is None:
            if unavailable:
                continue
            raise TransferError("invalid_archive", "intensity prefix has no captured position")
        stream_id = position["stream_id"]
        partner = partners.get(source_id, {})
        proof = masks[source_id]
        threshold = partner.get("beam_threshold")
        endpoint = position.get("source_endpoint")
        samples = min(position["sample_count"], INTENSITY_PREFIX_TURNS)
        if (not re.fullmatch(r"(0|[1-9][0-9]{0,19})-(0|[1-9][0-9]{0,19})", stream_id)
                or any(int(part) >= 2**64 for part in stream_id.split("-"))
                or not re.fullmatch(r"[HV]P[0-9]{3}", source_id)
                or position["stream_key"] != f"{{BPM}}:{source_id}:POSITION_RAW_R"
                or not isinstance(endpoint, str) or not endpoint.startswith("redis://") or len(endpoint) <= 8
                or any(inventory[source_id].get(field) != position.get(field)
                       for field in ("stream_key", "digitizer", "bpm_ip", "house", "plane", "source_endpoint"))
                or partner.get("stream_key") != f"{{BPM}}:{source_id}:INTENSITY_RAW_R"
                or partner.get("source_endpoint") != endpoint or partner.get("digitizer") != position.get("digitizer")
                or partner.get("stream_id") != stream_id or partner.get("position_stream_id") != stream_id
                or partner.get("paired_by_exact_id") is not True or partner.get("qualified_for_gate") is not True
                or partner.get("sample_count") != position["sample_count"]
                or partner.get("payload_bytes") != position["payload_bytes"]
                or type(threshold) not in (int, float) or not 0 <= threshold <= sys.float_info.max
                or not isinstance(proof, dict) or proof.get("stream_id") != stream_id
                or type(proof.get("threshold")) not in (int, float) or proof["threshold"] != threshold
                or type(proof.get("turn_count")) is not int or proof["turn_count"] != samples):
            raise TransferError("invalid_archive", "intensity prefix conflicts with its raw partner")
        source_digest = partner.get("checksum_sha256")
        if not isinstance(source_digest, str) or not SHA256.fullmatch(source_digest.lower()):
            raise TransferError("invalid_archive", "missing raw intensity provenance checksum")
        above = intensity_mask(proof.get("above_threshold_hex"), samples)
        nonfinite = intensity_mask(proof["nonfinite_hex"], samples) if "nonfinite_hex" in proof else bytes(len(above))
        qualified = integer(partner.get("qualified_prefix_samples"), "qualified intensity prefix", 512)
        if (qualified > min(position["sample_count"], 50_000)
                or any(a & b for a, b in zip(above, nonfinite))
                or any(nonfinite[turn // 8] & (1 << (turn % 8)) for turn in range(min(qualified, samples)))):
            raise TransferError("invalid_archive", "invalid nonfinite intensity mask")
        if unavailable:
            if status != "invalid" or reason != "nonfinite_intensity_in_archive_prefix" or not any(nonfinite):
                raise TransferError("invalid_archive", "unavailable prefix conflicts with captured intensity evidence")
            continue
        short = samples < INTENSITY_PREFIX_TURNS
        if (any(nonfinite) or status != ("short" if short else "retained")
                or (reason != "fewer_than_requested_samples" if short else "reason" in row)
                or row.get("position_stream_id") != stream_id or row.get("intensity_stream_id") != stream_id
                or row.get("stream_key") != partner["stream_key"]
                or type(row.get("beam_threshold")) not in (int, float) or row["beam_threshold"] != threshold
                or integer(row.get("sample_start"), "intensity sample_start") != 0
                or integer(row.get("sample_end_exclusive"), "intensity sample_end_exclusive") != samples
                or integer(row.get("sample_count"), "intensity sample_count") != samples
                or integer(row.get("payload_bytes"), "intensity payload_bytes") != samples * 4):
            raise TransferError("invalid_archive", "invalid intensity prefix source, bounds or status")
        prefix_digest, full_digest = row.get("checksum_sha256"), row.get("source_checksum_sha256")
        if (not isinstance(prefix_digest, str) or not SHA256.fullmatch(prefix_digest.lower())
                or not isinstance(full_digest, str) or full_digest.lower() != source_digest.lower()
                or samples == position["sample_count"] and prefix_digest.lower() != full_digest.lower()):
            raise TransferError("invalid_archive", "intensity prefix checksum conflicts with its raw partner")
        path = safe_relative(row.get("payload_file"))
        if not path.startswith("intensity_prefixes/") or not path.endswith(".bin") or len(path.encode()) >= 100 or path in expected:
            raise TransferError("invalid_archive", "invalid or duplicate intensity payload path")
        expected[path] = {"bytes": samples * 4, "sha256": prefix_digest.lower(),
                          "threshold": threshold, "above_threshold": above}


def _manifest(manifest: object, header: dict) -> tuple[dict[str, dict], dict]:
    if not isinstance(manifest, dict) or manifest.get("artifact_type") != "tbt-monitor.captured-spill":
        raise TransferError("invalid_archive", "unrecognized captured-spill manifest")
    target_ms = integer(manifest.get("target_ms"), "target_ms")
    if header["event_id"] != f"spill_{target_ms}":
        raise TransferError("invalid_archive", "manifest identity differs from archive identity")
    evidence = manifest.get("beam_evidence")
    if manifest.get("synthetic") is not False or not isinstance(evidence, dict) or evidence.get("passed") is not True:
        raise TransferError("invalid_archive", "archive is not qualified nonsynthetic beam data")
    inventory = manifest.get("stream_inventory")
    streams = manifest.get("streams")
    if not isinstance(inventory, list) or len(inventory) != 120 or not isinstance(streams, list) or not streams:
        raise TransferError("invalid_archive", "invalid position stream inventory")
    configured = {}
    boards: dict[str, int] = {}
    planes = {"H": 0, "V": 0}
    for row in inventory:
        if not isinstance(row, dict):
            raise TransferError("invalid_archive", "invalid inventory entry")
        pair = (row.get("bpm_ip"), row.get("stream_key"))
        key, plane = pair[1], row.get("plane")
        if not all(isinstance(value, str) and value for value in pair) or pair in configured:
            raise TransferError("invalid_archive", "duplicate or invalid configured source")
        if plane not in planes or not key.endswith((":POSITION_RAW_R", ":TBT_POSITION_RAW")):
            raise TransferError("invalid_archive", "archive inventory contains a non-position source")
        if not re.search(rf":{plane}P\d+:", key):
            raise TransferError("invalid_archive", "position plane disagrees with stream key")
        configured[pair] = plane
        boards[pair[0]] = boards.get(pair[0], 0) + 1
        planes[plane] += 1
    if len(boards) != 30 or set(boards.values()) != {4} or planes != {"H": 60, "V": 60}:
        raise TransferError("invalid_archive", "configured topology is not 30 boards /60 H /60 V")
    if integer(manifest.get("requested_streams"), "requested_streams") != len(configured):
        raise TransferError("invalid_archive", "requested stream count differs from inventory")
    if integer(manifest.get("captured_streams"), "captured_streams") != len(streams):
        raise TransferError("invalid_archive", "captured stream count differs from manifest rows")
    diagnostic = manifest.get("capture_diagnostics")
    status = diagnostic.get("status") if isinstance(diagnostic, dict) else None
    if status not in ("Complete", "Partial") or len(streams) > len(configured):
        raise TransferError("invalid_archive", "invalid capture completeness status")
    tolerance = integer(manifest.get("same_spill_tolerance_ms", 25), "same-spill tolerance")
    if tolerance > 25:
        raise TransferError("invalid_archive", "capture exceeds the qualified timestamp tolerance")
    expected = {}
    present = set()
    for row in streams:
        if not isinstance(row, dict):
            raise TransferError("invalid_archive", "invalid captured source")
        pair = (row.get("bpm_ip"), row.get("stream_key"))
        if not all(isinstance(value, str) and value for value in pair) or pair not in configured or pair in present or row.get("plane") != configured[pair]:
            raise TransferError("invalid_archive", "captured source is duplicate or not configured")
        present.add(pair)
        stream_id = row.get("stream_id")
        match = STREAM_ID.fullmatch(stream_id) if isinstance(stream_id, str) else None
        if not match:
            raise TransferError("invalid_archive", "invalid position stream ID")
        stream_ms = int(match.group(1))
        if row.get("stream_ms", stream_ms) != stream_ms or abs(stream_ms - target_ms) > tolerance:
            raise TransferError("invalid_archive", "position timestamp is outside its event")
        path = safe_relative(row.get("payload_file"))
        if not path.startswith("payloads/") or not path.endswith(".bin") or path in expected:
            raise TransferError("invalid_archive", "invalid or duplicate position payload path")
        size = integer(row.get("payload_bytes"), "payload_bytes", 1)
        samples = integer(row.get("sample_count"), "sample_count", 1)
        digest = row.get("checksum_sha256")
        if size != samples * 4 or not isinstance(digest, str) or not SHA256.fullmatch(digest):
            raise TransferError("invalid_archive", "invalid payload size or SHA256")
        expected[path] = {"bytes": size, "sha256": digest}
    if status == "Complete" and present != set(configured):
        raise TransferError("invalid_archive", "Complete capture is missing configured positions")
    validate_beam_evidence(evidence, streams)
    schema = manifest.get("schema_version", 1)
    if type(schema) is not int or schema not in (1, 2):
        raise TransferError("invalid_archive", "unsupported archive schema version")
    if schema == 2:
        validate_intensity_prefixes(manifest, expected)
    elif "intensity_prefixes" in manifest or "intensity_prefix_turns" in manifest:
        raise TransferError("invalid_archive", "legacy archive declares intensity prefix data")
    return expected, {"capture_status": status, "captured_streams": len(present), "target_ms": target_ms}


class LimitedReader:
    def __init__(self, stream, limit: int):
        self.stream, self.limit, self.count = stream, limit, 0

    def read(self, count: int) -> bytes:
        if count < 0:
            raise ValueError("unbounded decompression read")
        result = self.stream.read(count)
        self.count += len(result)
        if self.count > self.limit:
            raise TransferError("invalid_archive", "uncompressed archive exceeds the receiver limit")
        return result

    def exact(self, count: int) -> bytes:
        blocks = []
        remaining = count
        while remaining:
            block = self.read(remaining)
            if not block:
                raise TransferError("invalid_archive", "truncated tar archive")
            blocks.append(block)
            remaining -= len(block)
        return b"".join(blocks)


def verify_archive(path: Path, header: dict, *, zstd: str = "zstd") -> dict:
    """Validate a tar stream without extracting any payloads or following links."""
    metadata = {}
    expected: dict[str, dict] | None = None
    seen = set()
    manifest_sha = None
    with tempfile.TemporaryFile() as errors:
        process = subprocess.Popen([zstd, "--quiet", "--decompress", "--stdout", "--", str(path)],
                                   stdout=subprocess.PIPE, stderr=errors)
        assert process.stdout is not None
        stream = LimitedReader(process.stdout, UNCOMPRESSED_LIMIT)
        try:
            while True:
                block = stream.exact(512)
                if not any(block):
                    if any(stream.exact(512)):
                        raise TransferError("invalid_archive", "invalid tar end marker")
                    while True:
                        tail = stream.read(CHUNK)
                        if not tail:
                            break
                        if any(tail):
                            raise TransferError("invalid_archive", "nonzero data after tar end marker")
                    break
                try:
                    member = tarfile.TarInfo.frombuf(block, "utf-8", "strict")
                except (tarfile.TarError, ValueError, UnicodeError) as exc:
                    raise TransferError("invalid_archive", f"invalid tar header: {exc}") from exc
                name = safe_relative(member.name)
                if member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE) or member.linkname or name in seen:
                    raise TransferError("invalid_archive", "archive has links, special files, or duplicate entries")
                seen.add(name)
                if member.size < 0 or member.size > UNCOMPRESSED_LIMIT:
                    raise TransferError("invalid_archive", "invalid tar member length")
                if expected is None:
                    if name != "manifest.json" or member.size > MANIFEST_LIMIT:
                        raise TransferError("invalid_archive", "manifest must be the first archive member")
                    raw_manifest = stream.exact(member.size)
                    manifest_sha = hashlib.sha256(raw_manifest).hexdigest()
                    try:
                        manifest = json.loads(raw_manifest)
                    except (ValueError, UnicodeError) as exc:
                        raise TransferError("invalid_archive", "invalid JSON manifest") from exc
                    expected, metadata = _manifest(manifest, header)
                elif name == "capture_summary.txt":
                    if member.size > HEADER_LIMIT:
                        raise TransferError("invalid_archive", "oversized capture summary")
                    stream.exact(member.size)
                else:
                    if name not in expected or member.size != expected[name]["bytes"]:
                        raise TransferError("invalid_archive", "unexpected payload or payload length mismatch")
                    payload = expected[name]
                    digest = hashlib.sha256()
                    if "above_threshold" in payload:
                        data = stream.exact(member.size)
                        digest.update(data)
                        above, threshold = payload["above_threshold"], payload["threshold"]
                        for turn, (value,) in enumerate(struct.iter_unpack("<f", data)):
                            if not math.isfinite(value) or (value > threshold) != bool(above[turn // 8] & (1 << (turn % 8))):
                                raise TransferError("invalid_archive", "intensity prefix values conflict with threshold mask")
                    else:
                        remaining = member.size
                        while remaining:
                            data = stream.exact(min(CHUNK, remaining))
                            digest.update(data)
                            remaining -= len(data)
                    if digest.hexdigest() != payload["sha256"]:
                        raise TransferError("invalid_archive", "payload SHA256 mismatch")
                padding = (-member.size) % 512
                if padding and any(stream.exact(padding)):
                    raise TransferError("invalid_archive", "invalid tar member padding")
            if expected is None or set(expected) != seen - {"manifest.json", "capture_summary.txt"}:
                raise TransferError("invalid_archive", "archive payload set differs from manifest")
            return_code = process.wait(timeout=30)
            if return_code:
                errors.seek(0)
                raise TransferError("invalid_archive", "zstd decompression failed: " + errors.read(4096).decode(errors="replace"))
        finally:
            process.stdout.close()
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)
    return {**metadata, "manifest_sha256": manifest_sha, "uncompressed_bytes": stream.count}


def receipt_path(path: Path) -> Path:
    return path.with_name(path.name + ".receipt.json")


def verified_existing(path: Path, header: dict, *, zstd: str = "zstd") -> dict:
    if not path.is_file() or path.is_symlink():
        raise TransferError("conflict", "archive destination is not a regular file")
    digest, size = hash_file(path)
    if digest != header["sha256"] or size != header["bytes"]:
        raise TransferError("conflict", "an existing archive has different content")
    saved_receipt = receipt_path(path)
    if saved_receipt.is_symlink():
        raise TransferError("unsafe_path", "receipt path is a symbolic link")
    try:
        receipt = json.loads(saved_receipt.read_text())
        check_receipt(receipt, header)
        if receipt.get("remote_path") != str(path):
            raise TransferError("invalid_receipt", "saved receipt path changed")
        return receipt
    except (OSError, ValueError, TypeError, TransferError):
        metadata = verify_archive(path, header, zstd=zstd)
        receipt = {"receipt_version": 1, "verified": True, "event_id": header["event_id"],
                   "relative_path": header["relative_path"], "remote_path": str(path),
                   "sha256": digest, "bytes": size, "verified_at_ms": now_ms(), **metadata}
        atomic_json(saved_receipt, receipt)
        return receipt


def receive(root: Path, source, *, reserve_bytes: int = 100 * 1024**3,
            reserve_fraction: float = .1, zstd: str = "zstd", request_timeout: float = 120) -> dict:
    with receiver_deadline(request_timeout):
        return _receive(root, source, reserve_bytes=reserve_bytes, reserve_fraction=reserve_fraction, zstd=zstd)


def _receive(root: Path, source, *, reserve_bytes: int, reserve_fraction: float, zstd: str) -> dict:
    root.mkdir(parents=True, exist_ok=True)
    root = root.resolve()
    header = read_header(source)
    if header["op"] == "health":
        return {"ok": True, "receiver_version": 1, "capacity": capacity(root, reserve_bytes, reserve_fraction)}
    with (root / ".receiver.lock").open("a+b") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise TransferError("receiver_busy", "another archive receiver request owns the commit lock") from exc
        path = rooted_path(root, header["relative_path"], create_parents=header["op"] == "put")
        # Reclaim this event's uncommitted upload while holding the receiver
        # lock, before checking its reserve. A crash must not leave the retry
        # blocked forever by the partial upload's own allocated space.
        temporary = path.with_name(f".{path.name}.incoming")
        if temporary.is_symlink() or (temporary.exists() and not temporary.is_file()):
            raise TransferError("unsafe_path", "incoming archive path is not a regular file")
        if temporary.exists():
            temporary.unlink()
            fsync_directory(path.parent)
        if path.exists():
            receipt = verified_existing(path, header, zstd=zstd)
            # The sender normally queries status before put. Drain a repeated
            # put so an interrupted receipt can be retried without a broken pipe.
            if header["op"] == "put":
                remaining = header["bytes"]
                digest = hashlib.sha256()
                while remaining:
                    data = source.read(min(CHUNK, remaining))
                    if not data:
                        raise TransferError("protocol_error", "truncated repeated upload")
                    remaining -= len(data)
                    digest.update(data)
                if source.read(1) or digest.hexdigest() != header["sha256"]:
                    raise TransferError("protocol_error", "repeated upload differs from archive")
            return {"ok": True, "exists": True, "receipt": receipt,
                    "capacity": capacity(root, reserve_bytes, reserve_fraction)}
        if header["op"] == "status":
            return {"ok": True, "exists": False, "capacity": capacity(root, reserve_bytes, reserve_fraction)}
        free = capacity(root, reserve_bytes, reserve_fraction)
        if header["bytes"] > free["available_for_archives_bytes"]:
            raise TransferError("disk_full", "archive receiver is preserving its free-space reserve")
        # The receiver lock makes this deterministic staging path exclusive.
        # A retry replaces only its own uncommitted upload after a host crash.
        try:
            result = hashlib.sha256()
            remaining = header["bytes"]
            with temporary.open("xb") as handle:
                while remaining:
                    data = source.read(min(CHUNK, remaining))
                    if not data:
                        raise TransferError("protocol_error", "truncated archive upload")
                    remaining -= len(data)
                    result.update(data)
                    handle.write(data)
                if source.read(1):
                    raise TransferError("protocol_error", "unexpected bytes after archive upload")
                handle.flush()
                os.fsync(handle.fileno())
            if result.hexdigest() != header["sha256"]:
                raise TransferError("invalid_archive", "compressed archive SHA256 mismatch")
            metadata = verify_archive(temporary, header, zstd=zstd)
            # A hard link is an atomic no-replace commit on the same filesystem.
            # An existing event can never be replaced by a retry or conflict.
            try:
                os.link(temporary, path)
            except FileExistsError:
                return {"ok": True, "exists": True, "receipt": verified_existing(path, header, zstd=zstd),
                        "capacity": capacity(root, reserve_bytes, reserve_fraction)}
            fsync_directory(path.parent)
            temporary.unlink()
            fsync_directory(path.parent)
            receipt = {"receipt_version": 1, "verified": True, "event_id": header["event_id"],
                       "relative_path": header["relative_path"], "remote_path": str(path),
                       "sha256": header["sha256"], "bytes": header["bytes"],
                       "verified_at_ms": now_ms(), **metadata}
            atomic_json(receipt_path(path), receipt)
            return {"ok": True, "exists": True, "receipt": receipt,
                    "capacity": capacity(root, reserve_bytes, reserve_fraction)}
        finally:
            with contextlib.suppress(FileNotFoundError):
                temporary.unlink()


def check_receipt(receipt: object, header: dict) -> None:
    if not isinstance(receipt, dict) or receipt.get("verified") is not True or receipt.get("receipt_version") != 1:
        raise TransferError("invalid_receipt", "receiver did not return a verification receipt")
    for key in ("event_id", "relative_path", "sha256", "bytes"):
        if receipt.get(key) != header[key]:
            raise TransferError("invalid_receipt", f"receiver receipt disagrees on {key}")
    if not isinstance(receipt.get("remote_path"), str) or not receipt["remote_path"].startswith("/"):
        raise TransferError("invalid_receipt", "receiver receipt has no absolute archive location")


def ssh_arguments(args) -> list[str]:
    if not re.fullmatch(r"[A-Za-z0-9_.@:\[\]-]+", args.host) or args.host.startswith("-"):
        raise TransferError("configuration_error", "invalid SSH archive host")
    return ["ssh", "-4", "-F", "/dev/null", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
            "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=1",
            "-o", "ClearAllForwardings=yes", "-o", "GSSAPIAuthentication=no",
            "-o", "IgnoreUnknown=GSSAPIKeyExchange", "-o", "GSSAPIKeyExchange=no",
            "-o", "PreferredAuthentications=publickey",
            "-o", "IdentityAgent=none", "-o", "IdentitiesOnly=yes", "-o", "ControlMaster=no",
            "-o", "ControlPath=none", "-o", "StrictHostKeyChecking=yes",
            "-o", "UserKnownHostsFile=" + str(args.known_hosts),
            "-i", str(args.identity_file), args.host, "archive-receiver"]


def ssh_request(args, header: dict, payload: Path | None = None) -> dict:
    """Stream a bounded upload while draining the reply, with an overall deadline."""
    validate_header(header)
    prefix = (json.dumps(header, allow_nan=False) + "\n").encode()
    if len(prefix) > HEADER_LIMIT:
        raise TransferError("protocol_error", "oversized outgoing receiver header")
    reply = bytearray()
    pending = prefix
    payload_handle = payload.open("rb") if payload else None
    eof = payload_handle is None
    with tempfile.TemporaryFile() as errors:
        process = subprocess.Popen(ssh_arguments(args), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=errors, bufsize=0)
        assert process.stdin is not None and process.stdout is not None
        os.set_blocking(process.stdin.fileno(), False)
        os.set_blocking(process.stdout.fileno(), False)
        selector = selectors.DefaultSelector()
        selector.register(process.stdin, selectors.EVENT_WRITE, "write")
        selector.register(process.stdout, selectors.EVENT_READ, "read")
        deadline = time.monotonic() + args.request_timeout
        try:
            while selector.get_map():
                if time.monotonic() >= deadline:
                    raise TransferError("transfer_timeout", "archive receiver request timed out")
                for key, _ in selector.select(min(1.0, max(0, deadline - time.monotonic()))):
                    if key.data == "read":
                        data = os.read(key.fd, 65536)
                        if not data:
                            selector.unregister(key.fileobj)
                            process.stdout.close()
                        else:
                            reply.extend(data)
                            if len(reply) > REPLY_LIMIT:
                                raise TransferError("protocol_error", "oversized archive receiver reply")
                    else:
                        if not pending and not eof:
                            pending = payload_handle.read(65536)
                            eof = not pending
                        if not pending and eof:
                            selector.unregister(key.fileobj)
                            process.stdin.close()
                            continue
                        try:
                            written = os.write(key.fd, pending)
                            pending = pending[written:]
                        except (BrokenPipeError, ConnectionResetError):
                            selector.unregister(key.fileobj)
                            process.stdin.close()
                if process.poll() is not None and not process.stdin.closed:
                    with contextlib.suppress(KeyError):
                        selector.unregister(process.stdin)
                    process.stdin.close()
            code = process.wait(timeout=max(1, deadline - time.monotonic()))
            try:
                response = json.loads(reply)
            except (ValueError, UnicodeError) as exc:
                errors.seek(0)
                diagnostic = errors.read(4096).decode(errors="replace").strip()
                raise TransferError("ssh_error", f"archive receiver returned no valid reply (exit {code}): {diagnostic}") from exc
            if not isinstance(response, dict) or response.get("ok") is not True:
                raise TransferError(response.get("error_code", "remote_error") if isinstance(response, dict) else "remote_error",
                                    response.get("error", "archive receiver rejected request") if isinstance(response, dict) else "invalid receiver reply")
            if code:
                raise TransferError("ssh_error", f"archive receiver exited {code} after its reply")
            return response
        finally:
            selector.close()
            if payload_handle:
                payload_handle.close()
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)
            if not process.stdin.closed:
                process.stdin.close()
            if not process.stdout.closed:
                process.stdout.close()


def open_catalog(state: Path) -> sqlite3.Connection:
    path = state / "catalog.sqlite"
    if not path.is_file():
        raise TransferError("waiting_for_catalog", "collector has not initialized its catalog")
    connection = sqlite3.connect(path, timeout=5)
    connection.row_factory = sqlite3.Row
    connection.execute("PRAGMA busy_timeout=5000")
    connection.execute("PRAGMA synchronous=FULL")
    return connection


def pending_archive(connection: sqlite3.Connection):
    return connection.execute("SELECT * FROM archives WHERE transfer_state='pending' "
                              "OR (transfer_state='verified' AND local_deleted=0) ORDER BY target_ms LIMIT 1").fetchone()


def ship_one(args, connection: sqlite3.Connection, request=ssh_request) -> dict:
    row = pending_archive(connection)
    if row is None:
        return {"state": "idle", "transferred": False}
    header = validate_header({"op": "status", "event_id": row["event_id"],
                              "relative_path": row["relative_path"], "sha256": row["sha256"], "bytes": row["bytes"]})
    path = rooted_path(args.spool_dir.resolve(), header["relative_path"])
    response = request(args, header)
    receipt = response.get("receipt") if response.get("exists") else None
    if receipt is None:
        if not path.is_file():
            raise TransferError("missing_archive", "archive is absent both locally and at the receiver")
        digest, size = hash_file(path)
        if digest != header["sha256"] or size != header["bytes"]:
            raise TransferError("local_corruption", "local archive no longer matches its committed catalog")
        response = request(args, {**header, "op": "put"}, path)
        receipt = response.get("receipt")
    check_receipt(receipt, header)
    # A durable verification receipt is committed before the local copy can go.
    with connection:
        changed = connection.execute("UPDATE archives SET transfer_state='verified', remote_path=?, receipt_json=?, "
                                     "transferred_at_ms=? WHERE event_id=? AND sha256=?",
                                     (receipt["remote_path"], json.dumps(receipt, sort_keys=True), now_ms(),
                                      header["event_id"], header["sha256"])).rowcount
        if changed != 1:
            raise TransferError("catalog_conflict", "archive changed while recording its receipt")
    if path.exists():
        if path.is_symlink():
            raise TransferError("unsafe_path", "local archive changed into a symbolic link")
        # Re-check after receipt persistence, rather than delete a changed file.
        digest, size = hash_file(path)
        if digest != header["sha256"] or size != header["bytes"]:
            raise TransferError("local_corruption", "local archive changed before staging cleanup")
        path.unlink()
        fsync_directory(path.parent)
    with connection:
        connection.execute("UPDATE archives SET local_deleted=1 WHERE event_id=? AND transfer_state='verified'",
                           (header["event_id"],))
    return {"state": "verified", "transferred": True, "event_id": header["event_id"],
            "last_verified_at_ms": now_ms(), "remote_path": receipt["remote_path"],
            "remote_capacity": response.get("capacity")}


def ship(args) -> int:
    args.state_dir.mkdir(parents=True, exist_ok=True)
    args.spool_dir = args.spool_dir.resolve()
    for path in (args.identity_file, args.known_hosts):
        if not path.is_file():
            raise TransferError("configuration_error", f"required SSH file is unavailable: {path}")
    with (args.state_dir / ".offload.lock").open("a+b") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise TransferError("already_running", "another archive offloader owns this state directory") from exc
        status = {"state": "starting", "started_at_ms": now_ms(), "pid": os.getpid(),
                  "host": args.host, "consecutive_failures": 0, "verified_this_process": 0}
        status_lock = threading.Lock()
        stop = threading.Event()

        def publish():
            while not stop.is_set():
                with status_lock:
                    snapshot = {**status, "updated_at_ms": now_ms()}
                atomic_json(args.state_dir / "offload_status.json", snapshot)
                stop.wait(1)

        heartbeat = threading.Thread(target=publish, name="offload-heartbeat", daemon=True)
        heartbeat.start()
        delay = 5.0
        try:
            while True:
                try:
                    with status_lock:
                        status["state"] = "checking_backlog"
                        status["last_attempt_ms"] = now_ms()
                    with contextlib.closing(open_catalog(args.state_dir)) as connection:
                        result = ship_one(args, connection)
                        pending = connection.execute("SELECT count(*),coalesce(sum(bytes),0) FROM archives WHERE transfer_state='pending'").fetchone()
                    with status_lock:
                        status.update(result)
                        status.update(consecutive_failures=0, last_error=None, pending_count=pending[0], pending_bytes=pending[1])
                        status["verified_this_process"] += int(result["transferred"])
                    delay = 5.0
                    if result["transferred"]:
                        print(json.dumps(result, sort_keys=True), flush=True)
                    if args.once:
                        return 0
                    stop.wait(.25 if result["transferred"] else 5)
                except (TransferError, OSError, sqlite3.Error, subprocess.SubprocessError) as exc:
                    code = exc.code if isinstance(exc, TransferError) else "offload_error"
                    with status_lock:
                        status.update(state="remote_storage_pressure" if code == "disk_full" else code,
                                      last_error=str(exc), last_error_at_ms=now_ms())
                        status["consecutive_failures"] += 1
                        failure_number = status["consecutive_failures"]
                    if failure_number == 1 or failure_number & (failure_number - 1) == 0:
                        print(json.dumps({"state": code, "error": str(exc), "consecutive_failures": failure_number}),
                              file=sys.stderr, flush=True)
                    if args.once:
                        return 1
                    stop.wait(delay + random.uniform(0, delay * .1))
                    delay = min(300, delay * 2)
        finally:
            stop.set()
            heartbeat.join(timeout=5)
            with status_lock:
                atomic_json(args.state_dir / "offload_status.json", {**status, "updated_at_ms": now_ms()})


def ship_healthcheck(args) -> int:
    try:
        status = json.loads((args.state_dir / "offload_status.json").read_text())
        age = now_ms() - integer(status.get("updated_at_ms"), "updated_at_ms")
        if age < 0 or age > args.max_age_ms:
            raise TransferError("stale_heartbeat", "archive offloader heartbeat is stale")
        print(json.dumps(status, sort_keys=True))
        return 0
    except (OSError, ValueError, TransferError) as exc:
        print(str(exc), file=sys.stderr)
        return 1


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    receiver = commands.add_parser("receive", help="restricted SSH archive receiver")
    receiver.add_argument("--root", type=Path, required=True)
    receiver.add_argument("--reserve-bytes", type=int, default=100 * 1024**3)
    receiver.add_argument("--reserve-fraction", type=float, default=.1)
    receiver.add_argument("--zstd", default="zstd")
    receiver.add_argument("--request-timeout", type=float, default=120,
                          help="overall Unix deadline for header, body, verification and commit")
    sender = commands.add_parser("ship", help="resume verified offload from the capture catalog")
    sender.add_argument("--state-dir", type=Path, required=True)
    sender.add_argument("--spool-dir", type=Path, required=True)
    sender.add_argument("--host", required=True, help="SSH account and host, for example derekste@spark.fnal.gov")
    sender.add_argument("--identity-file", type=Path, required=True)
    sender.add_argument("--known-hosts", type=Path, required=True)
    sender.add_argument("--request-timeout", type=float, default=300)
    sender.add_argument("--once", action="store_true", help="process at most one archive")
    health = commands.add_parser("ship-healthcheck", help="check the offloader's independent heartbeat")
    health.add_argument("--state-dir", type=Path, required=True)
    health.add_argument("--max-age-ms", type=int, default=15000)
    args = parser.parse_args()
    try:
        if args.command == "receive":
            if args.reserve_bytes < 0 or not 0 <= args.reserve_fraction < 1:
                parser.error("invalid archive reserve")
            response = receive(args.root, sys.stdin.buffer, reserve_bytes=args.reserve_bytes,
                               reserve_fraction=args.reserve_fraction, zstd=args.zstd,
                               request_timeout=args.request_timeout)
            print(json.dumps(response, sort_keys=True, allow_nan=False))
            return 0
        if args.command == "ship":
            if args.request_timeout <= 0:
                parser.error("request timeout must be positive")
            return ship(args)
        return ship_healthcheck(args)
    except (TransferError, OSError, ValueError, sqlite3.Error, subprocess.SubprocessError) as exc:
        code = exc.code if isinstance(exc, TransferError) else "receiver_error"
        if args.command == "receive":
            print(json.dumps({"ok": False, "error_code": code, "error": str(exc)}, allow_nan=False))
        else:
            print(json.dumps({"state": code, "error": str(exc)}, allow_nan=False), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
