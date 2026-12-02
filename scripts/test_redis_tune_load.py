#!/usr/bin/env python3
"""Measure isolated Redis AOF ingest, rewrite and restart with waveform-sized bytes."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import shutil
import socket
import tempfile
import threading
import time

from test_redis_tune_release import REDIS_ENV, Redis, execute


MIB = 1024 * 1024
BYTES_PER_SHOT = 120 * 30_000 * 4 * 2
CHUNK_BYTES = 4 * MIB
APP_TEST_PREFIX = "tune::history::redis_saved::tests::"


class Connection:
    """Binary Redis commands directed only at the server owned by this test."""

    def __init__(self, port):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=30)
        self.socket.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.stream = self.socket.makefile("rb")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.stream.close()
        self.socket.close()

    def command(self, *args):
        self.socket.sendall(f"*{len(args)}\r\n".encode())
        for arg in args:
            if isinstance(arg, str):
                arg = arg.encode()
            self.socket.sendall(f"${len(arg)}\r\n".encode())
            self.socket.sendall(arg)
            self.socket.sendall(b"\r\n")
        line = self.stream.readline()
        if line[:1] == b"+":
            return line[1:-2]
        if line[:1] == b":":
            return int(line[1:-2])
        if line[:1] == b"$":
            length = int(line[1:-2])
            if length == -1:
                return None
            result = self.stream.read(length)
            if len(result) != length or self.stream.read(2) != b"\r\n":
                raise RuntimeError("short binary Redis reply")
            return result
        raise RuntimeError(f"invalid or failed Redis reply: {line!r}")


def prepare_shot(shot):
    # Incompressible deterministic bytes approximate the upper storage bound for
    # 120 pairs of 30,000 float32 samples. This is an I/O test, not beam data.
    random_bytes = random.Random(shot)
    return [
        random_bytes.randbytes(min(CHUNK_BYTES, BYTES_PER_SHOT - start))
        for start in range(0, BYTES_PER_SHOT, CHUNK_BYTES)
    ]


def stage_shot(client, shot, chunks):
    entries = []
    for index, data in enumerate(chunks):
        key = f"release-load:{shot}:chunk:{index}"
        if client.command("SET", key, data) != b"OK":
            raise RuntimeError("waveform chunk write failed")
        entries.append({"key": key, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()})
    key = f"release-load:{shot}:manifest"
    if client.command("SET", key, json.dumps(entries)) != b"OK":
        raise RuntimeError("waveform manifest write failed")
    return entries


def remove_shot(client, shot, entries):
    keys = [entry["key"] for entry in entries]
    if client.command("DEL", f"release-load:{shot}:manifest", *keys) != len(keys) + 1:
        raise RuntimeError("oldest waveform did not retire cleanly")


def check_saved_shot(client, shot, expected):
    encoded = client.command("GET", f"release-load:{shot}:manifest")
    if encoded is None or json.loads(encoded) != expected:
        raise AssertionError(f"shot {shot}: waveform manifest missing or changed")
    for entry in expected:
        result = client.command("GET", entry["key"])
        if result is None or len(result) != entry["bytes"]:
            raise AssertionError(f"shot {shot}: waveform chunk missing or truncated")
        if hashlib.sha256(result).hexdigest() != entry["sha256"]:
            raise AssertionError(f"shot {shot}: waveform checksum mismatch")


def data_bytes(directory):
    total = 0
    for path in directory.rglob("*"):
        # Include Redis's temporary rewrite files while they coexist with the
        # old AOF. Redis can rename one between discovery and stat.
        try:
            if path.name != "redis.log" and path.is_file():
                total += path.stat().st_size
        except FileNotFoundError:
            continue
    return total


class DiskSample:
    def __init__(self, directory):
        self.directory = directory
        self.peak = data_bytes(directory)
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.sample, name="aof-disk-sampler")

    def sample(self):
        while not self.stop.is_set():
            self.peak = max(self.peak, data_bytes(self.directory))
            self.stop.wait(0.025)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stop.set()
        self.thread.join()
        self.peak = max(self.peak, data_bytes(self.directory))


def check_capacity(args, directory):
    projected = (args.shots + 1) * BYTES_PER_SHOT
    available = shutil.disk_usage(directory).free
    if available < 3 * projected:
        raise RuntimeError(f"need {3 * projected // MIB} MiB free for an isolated AOF rewrite")


def rewrite_aof(redis, directory, timeout, rotate=None):
    pre = redis.info("persistence")
    with DiskSample(directory) as disk:
        start = time.monotonic()
        if "rewriting started" not in redis.command("BGREWRITEAOF"):
            raise AssertionError("Redis did not start an AOF rewrite")
        while True:
            stats = redis.info("persistence")
            if stats.get("aof_rewrite_in_progress") == "1":
                if rotate:
                    rotate(True)
                    rotate = None
            else:
                if rotate:
                    rotate(False)
                break
            if time.monotonic() - start >= timeout:
                raise TimeoutError("isolated Redis AOF rewrite timed out")
            time.sleep(0.05)
    if stats.get("aof_last_bgrewrite_status") != "ok" or (
        "aof_rewrites" in pre and int(stats["aof_rewrites"]) <= int(pre["aof_rewrites"])
    ):
        raise AssertionError("Redis did not complete an AOF rewrite successfully")
    return {
        "rewrite_seconds": round(time.monotonic() - start, 3),
        "reported_rewrite_cow_bytes": int(stats["aof_last_cow_size"]),
        "sampled_peak_persistence_bytes_during_rewrite": disk.peak,
    }


def app_test(args, redis, test_name, marker):
    env = os.environ.copy()
    env.pop(f"{REDIS_ENV}_FILE", None)
    env.update({REDIS_ENV: redis.url, "TBT_TUNE_FIXTURE_SHOTS": str(args.shots)})
    output = execute(
        [args.app_test_binary, APP_TEST_PREFIX + test_name, "--exact", "--ignored", "--nocapture"],
        env=env,
        timeout=args.timeout,
    )
    for line in output.splitlines():
        _, flag, value = line.partition(marker + " ")
        if flag:
            return json.loads(value)
    raise RuntimeError(f"{test_name} did not emit {marker}; verify the selected test executable")


def measure_application(args, directory):
    check_capacity(args, directory)
    redis = Redis(directory, args.redis_server, args.redis_cli, args.redis_maxmemory)
    try:
        redis.start()
        version = redis.info("server")["redis_version"]
        load = app_test(args, redis, "filled_saved_redis_store", "TUNE_REDIS_LOAD_JSON")
        pre_disk = data_bytes(directory)
        rewrite = rewrite_aof(redis, directory, args.timeout)
        memory = redis.info("memory")
        post_disk = data_bytes(directory)
        redis.stop()
        start = time.monotonic()
        redis.start(timeout=args.timeout)
        restart = time.monotonic() - start
        verify = app_test(args, redis, "verify_filled_saved_redis_store", "TUNE_REDIS_VERIFY_JSON")
    finally:
        redis.stop()
    return {
        "scope": "production saved-capture storage with synthetic waveform data in isolated Redis",
        "redis_version": version,
        "appendfsync": "always",
        "load": load,
        "verification_after_restart": verify,
        "aof_bytes_before_rewrite": pre_disk,
        "aof_bytes_after_rewrite": post_disk,
        "maxmemory_bytes": int(memory["maxmemory"]),
        "used_memory_peak_bytes": int(memory["used_memory_peak"]),
        "sampled_post_rewrite_rss_bytes": int(memory["used_memory_rss"]),
        "restart_seconds": round(restart, 3),
        **rewrite,
    }


def measure(args, directory):
    check_capacity(args, directory)
    redis = Redis(directory, args.redis_server, args.redis_cli, args.redis_maxmemory)
    expected = {}
    write_seconds = []
    try:
        redis.start()
        with Connection(redis.port) as client:
            for shot in range(args.shots):
                chunks = prepare_shot(shot)
                start = time.monotonic()
                expected[shot] = stage_shot(client, shot, chunks)
                write_seconds.append(time.monotonic() - start)
            incoming = prepare_shot(args.shots)
            pre_disk = data_bytes(directory)

            def rotate(active):
                # Insert a new shot and evict the oldest while rewriting.
                nonlocal during, rotation_seconds
                during = active
                started = time.monotonic()
                expected[args.shots] = stage_shot(client, args.shots, incoming)
                remove_shot(client, 0, expected.pop(0))
                rotation_seconds = time.monotonic() - started

            during, rotation_seconds = False, 0.0
            rewrite = rewrite_aof(redis, directory, args.timeout, rotate)
            memory = redis.info("memory")
            version = redis.info("server")["redis_version"]
            post_disk = data_bytes(directory)
        redis.stop()
        started = time.monotonic()
        redis.start(timeout=args.timeout)
        restart_seconds = time.monotonic() - started
        with Connection(redis.port) as client:
            if client.command("GET", "release-load:0:manifest") is not None:
                raise AssertionError("retired shot was restored from AOF")
            for shot, entries in expected.items():
                check_saved_shot(client, shot, entries)
    finally:
        redis.stop()
    return {
        "scope": "synthetic isolated Redis I/O and persistence, independent of the application",
        "redis_version": version,
        "appendfsync": "always",
        "retained_shots": args.shots,
        "bpms_per_shot": 120,
        "turns_per_waveform": 30_000,
        "waveforms_per_bpm": 2,
        "bytes_per_shot": BYTES_PER_SHOT,
        "retained_waveform_bytes": args.shots * BYTES_PER_SHOT,
        "initial_writes_seconds": round(sum(write_seconds), 3),
        "slowest_shot_seconds": round(max(write_seconds), 3),
        "rewrite_active_when_rotating": during,
        "rotation_seconds": round(rotation_seconds, 3),
        "restart_seconds": round(restart_seconds, 3),
        "maxmemory_bytes": int(memory["maxmemory"]),
        "used_memory_peak_bytes": int(memory["used_memory_peak"]),
        "sampled_post_rewrite_rss_bytes": int(memory["used_memory_rss"]),
        "aof_bytes_before_rewrite": pre_disk,
        "aof_bytes_after_rewrite": post_disk,
        "retained_checksums_verified_after_restart": True,
        **rewrite,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--shots", type=int, default=12, help="retained shots (default 12, full window 128)")
    parser.add_argument("--timeout", type=int, default=120, help="rewrite and restart timeout in seconds")
    parser.add_argument("--temp-root", type=Path, help="existing scratch directory for isolated AOF")
    parser.add_argument("--app-test-binary", type=Path, help="run the storage workload through the Rust lib test executable")
    parser.add_argument("--redis-maxmemory", default="6gb", help="Redis noeviction limit (default 6gb)")
    parser.add_argument("--redis-server", default=shutil.which("redis-server") or "redis-server")
    parser.add_argument("--redis-cli", default=shutil.which("redis-cli") or "redis-cli")
    parser.add_argument("--report", type=Path, help="write the measurements as JSON")
    args = parser.parse_args()
    if not 2 <= args.shots <= 128 or args.timeout < 10:
        parser.error("shots must be between 2 and 128 and timeout must be at least 10 seconds")
    workload = measure
    if args.app_test_binary is not None:
        args.app_test_binary = args.app_test_binary.resolve(strict=True)
        workload = measure_application
    with tempfile.TemporaryDirectory(prefix="delivery-ring-redis-load-", dir=args.temp_root) as path:
        result = json.dumps(workload(args, Path(path)), indent=2)
    if args.report is not None:
        args.report.write_text(result + "\n")
    print(result)


if __name__ == "__main__":
    main()
