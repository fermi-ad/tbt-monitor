#!/usr/bin/env python3
"""Check the Delivery Ring Redis migration against saved measurement fixtures."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time


REDIS_ENV = "TBT_TUNE_STATE_REDIS_URL"
FIXTURE_IDS = (
    "spill_1795292091936",
    "spill_1795292106937",
    "spill_1796196985403",
    "1796241154481-d628ae3ae6c5b929",
    "1796241913961-2abfbc56d6b531c9",
)
RANGES = (
    (2, 465, 20),
    (2, 1000, 200),
    (337, 713, 20),
    (389, 389, 20),
    (1000, 1000, 20),
    (2, 1000, 1),
)
ARCHIVE_GAP = "archive_beam_gate_does_not_cover_window"


def execute(args, *, env=None, timeout=20):
    run = subprocess.run(
        args,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=timeout,
        check=False,
    )
    if run.returncode != 0:
        detail = run.stderr.strip() or run.stdout.strip()[-1000:]
        raise RuntimeError(f"{Path(args[0]).name} {args[1]} failed: {detail}")
    return run.stdout


def snapshots(directory: Path) -> dict[str, str]:
    """Detect a write or a newly created SQLite sidecar, even on failure paths."""
    return {
        str(path.relative_to(directory)): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in sorted(directory.rglob("*"))
        if path.is_file()
    }


def first_difference(old, new, location):
    """Return a precise field path without logging an entire recorded payload."""
    if type(old) != type(new):
        return f"{location}: {type(old).__name__} != {type(new).__name__}"
    if isinstance(old, dict):
        if old.keys() != new.keys():
            return f"{location}: keys differ: {sorted(old.keys() ^ new.keys())}"
        for key in old:
            if difference := first_difference(old[key], new[key], f"{location}.{key}"):
                return difference
    elif isinstance(old, list):
        if len(old) != len(new):
            return f"{location}: lengths {len(old)} != {len(new)}"
        for index, (a, b) in enumerate(zip(old, new)):
            if difference := first_difference(a, b, f"{location}[{index}]"):
                return difference
    elif old != new:
        return f"{location}: {old!r} != {new!r}"
    return None


def compare(old, new, case):
    # Revisions are tied to each backend and should never be shared across them.
    for page in (old, new):
        if not isinstance(page.get("revision"), str) or not page["revision"]:
            raise AssertionError(f"{case}: missing page revision")
    old_payload = {key: item for key, item in old.items() if key != "revision"}
    new_payload = {key: item for key, item in new.items() if key != "revision"}
    if difference := first_difference(old_payload, new_payload, case):
        raise AssertionError(difference)


def query(processor, state_dir, case, env):
    start, end, limit = case
    result = execute(
        [
            processor, "recent-query", "--state-dir", state_dir,
            "--limit", str(limit), "--start-turn", str(start), "--end-turn", str(end),
        ],
        env=env,
    )
    page = json.loads(result)
    expected_query = {"limit": limit, "start_turn": start, "end_turn": end}
    if page.get("query") != expected_query:
        raise AssertionError(f"recent-query did not echo {expected_query}")
    shots = page["shots"]
    if len(shots) != min(limit, len(FIXTURE_IDS)):
        raise AssertionError(f"{expected_query}: expected {min(limit, len(FIXTURE_IDS))} shots")
    if [shot["id"] for shot in shots] != list(FIXTURE_IDS[-len(shots):]):
        raise AssertionError(f"{expected_query}: fixture IDs or sort order changed")
    for plane, gap_name in (("H", "HP201"), ("V", "VP204")):
        names = page["bpms"][plane]
        if len(names) != 60 or len(set(names)) != 60 or gap_name not in names:
            raise AssertionError(f"{expected_query}: incomplete {plane} BPM layout")
        for shot in shots:
            positions = shot[plane]["orbit"]
            counts = shot[plane]["orbit_counts"]
            if len(positions) != 60 or len(counts) != 60:
                raise AssertionError(f"{shot['id']}: incomplete {plane} orbit")
            gap_index = names.index(gap_name)
            if positions[gap_index] is not None or counts[gap_index] != 0:
                raise AssertionError(f"{shot['id']}: {gap_name} must remain a gap")
    return page


def fit_acceptance(page):
    overnight, late_vertical, rejected = page["shots"][-3:]
    for plane, expected in (("H", 14), ("V", 16)):
        fits = overnight[plane]["early_trajectory"]
        accepted = sum(point["q"] is not None for point in fits)
        archive_gaps = sum(ARCHIVE_GAP in point.get("reasons", ()) for point in fits)
        if (len(fits), accepted, archive_gaps) != (37, expected, 21):
            raise AssertionError(f"overnight {plane}: unexpected fit or coverage count")
    late = [
        (point["turn_start_1"] + point["turn_stop_1"]) / 2
        for point in late_vertical["V"]["early_trajectory"]
        if point["q"] is not None and point["turn_start_1"] > 700
    ]
    if late != [809.5, 833.5, 857.5, 881.5, 905.5, 929.5]:
        raise AssertionError(f"unexpected late vertical fit centers: {late}")
    fits = rejected["V"]["early_trajectory"]
    quality_rejects = [
        point for point in fits
        if point["q"] is None and any(
            reason != ARCHIVE_GAP for reason in point.get("reasons", ())
        )
    ]
    if len(fits) != 37 or len(quality_rejects) != 20:
        raise AssertionError("2:05 p.m. shot did not retain 20 vertical quality rejections")
    if any(ARCHIVE_GAP in point.get("reasons", ()) for point in fits):
        raise AssertionError("2:05 p.m. shot unexpectedly lost paired intensity coverage")
    return {
        "overnight_accepted": {"H": 14, "V": 16},
        "overnight_coverage_gaps_per_plane": 21,
        "late_vertical_fit_centers": late,
        "paired_live_vertical_quality_rejections": len(quality_rejects),
    }


class Redis:
    """Own an isolated, persistent loopback Redis process and its data directory."""

    def __init__(self, directory, redis_server, redis_cli, maxmemory="0"):
        self.directory = directory
        self.redis_server = redis_server
        self.redis_cli = redis_cli
        self.maxmemory = maxmemory
        self.cli_env = os.environ.copy()
        self.cli_env.pop("REDISCLI_AUTH", None)
        self.process = None
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as reserved:
            reserved.bind(("127.0.0.1", 0))
            self.port = reserved.getsockname()[1]

    @property
    def url(self):
        return f"redis://127.0.0.1:{self.port}/"

    def command(self, *args):
        return execute(
            [self.redis_cli, "--raw", "-h", "127.0.0.1", "-p", str(self.port), *args],
            env=self.cli_env,
            timeout=5,
        ).strip()

    def info(self, section):
        return dict(
            line.split(":", 1)
            for line in self.command("INFO", section).splitlines()
            if ":" in line and not line.startswith("#")
        )

    def start(self, timeout=30):
        with (self.directory / "redis.log").open("ab") as log:
            self.process = subprocess.Popen(
                [
                    self.redis_server, "--bind", "127.0.0.1", "--port", str(self.port),
                    "--protected-mode", "yes", "--dir", str(self.directory),
                    "--save", "", "--appendonly", "yes", "--appendfsync", "always",
                    "--no-appendfsync-on-rewrite", "no", "--databases", "1",
                    "--maxmemory", self.maxmemory, "--maxmemory-policy", "noeviction",
                    "--auto-aof-rewrite-percentage", "0",
                ],
                stdout=log,
                stderr=subprocess.STDOUT,
            )
        deadline = time.monotonic() + timeout
        while self.process.poll() is None and time.monotonic() < deadline:
            try:
                info = self.info("server")
            except RuntimeError:
                time.sleep(0.05)
                continue
            if "process_id" not in info:
                time.sleep(0.05)
                continue
            # Avoid querying a different Redis if another process took the port.
            if info.get("process_id") != str(self.process.pid):
                raise RuntimeError("wrong Redis process answered on the chosen port")
            persistence = self.info("persistence")
            if persistence.get("loading") != "0" or self.command("PING") != "PONG":
                time.sleep(0.05)
                continue
            if persistence.get("aof_enabled") != "1":
                raise RuntimeError("test Redis does not have append-only persistence")
            return
        raise RuntimeError(f"isolated Redis did not start: {(self.directory / 'redis.log').read_text()}")

    def stop(self):
        if self.process is None:
            return
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=10)
            except subprocess.TimeoutExpired as exc:
                # Escalate only the subprocess this test itself created.
                self.process.kill()
                self.process.wait()
                raise RuntimeError("isolated Redis did not stop cleanly") from exc
        if self.process.returncode:
            raise RuntimeError(f"isolated Redis exited with {self.process.returncode}")
        self.process = None


def write_spec_fixture(processor, directory, env):
    spec = json.loads(execute([processor, "defaults"], env=env))
    spec["quality"]["beam_threshold_override"] = 420.0
    revision = 17
    generation = 712
    request_id = "migration-check"
    settings = {
        "revision": revision,
        "spec": spec,
        "requests": [{
            "request": {"request_id": request_id, "expected_revision": revision - 1, "spec": spec},
            "receipt": {
                "request_id": request_id, "accepted": True, "revision": revision,
                "message": "revision applied",
            },
        }],
    }
    (directory / "accepted-spec.json").write_text(json.dumps(settings) + "\n")
    (directory / "generation.json").write_text(json.dumps(generation) + "\n")
    return settings, generation


def compare_rollback(processor, directory, settings, generation, env):
    execute([processor, "redis-export", "--state-dir", directory], env=env)
    exported = json.loads((directory / "accepted-spec.json").read_text())
    if difference := first_difference(settings, exported, "restored settings"):
        raise AssertionError(difference)
    if json.loads((directory / "generation.json").read_text()) != generation:
        raise AssertionError("rollback lost the saved generation")


def check(args):
    snapshot = snapshots(args.fixture)
    if "recent-injections/history.sqlite" not in snapshot:
        raise FileNotFoundError("fixture lacks recent-injections/history.sqlite")
    # Clear external Redis settings so the baseline cannot consult a live server.
    baseline_env = os.environ.copy()
    baseline_env.pop(REDIS_ENV, None)
    baseline_env.pop(f"{REDIS_ENV}_FILE", None)
    baseline = {}
    try:
        for case in RANGES:
            baseline[case] = query(args.legacy_processor or args.processor, args.fixture, case, baseline_env)
        expected_fits = fit_acceptance(baseline[(2, 1000, 200)])
        with tempfile.TemporaryDirectory(prefix="delivery-ring-redis-") as path:
            directory = Path(path)
            no_local_state = directory / "absent-replay-state"
            migration = directory / "migration-input"
            shutil.copytree(args.fixture, migration)
            settings, generation = write_spec_fixture(args.processor, migration, baseline_env)
            input_hashes = snapshots(migration)
            redis = Redis(directory, args.redis_server, args.redis_cli)
            redis_env = dict(baseline_env, **{REDIS_ENV: redis.url})
            try:
                redis.start()
                version = redis.info("server")["redis_version"]
                import_report = json.loads(execute(
                    [args.processor, "redis-import", "--state-dir", migration], env=redis_env,
                ))
                if (
                    import_report["settings_revision"] != settings["revision"]
                    or import_report["generation"] != generation
                    or import_report["recent"] != len(FIXTURE_IDS)
                ):
                    raise AssertionError("import did not preserve fixture state")
                for case in RANGES:
                    compare(baseline[case], query(args.processor, no_local_state, case, redis_env), f"initial {case}")
                redis.stop()
                # The Redis-backed process must recover with no local replay database.
                redis.start()
                for case in RANGES:
                    compare(baseline[case], query(args.processor, no_local_state, case, redis_env), f"restarted {case}")
                compare_rollback(args.processor, directory / "restart-export", settings, generation, redis_env)
                execute([args.processor, "redis-import", "--state-dir", migration], env=redis_env)
                # A historical fixture without settings must not roll back the
                # revision or generation already stored in Redis.
                execute([args.processor, "redis-import", "--state-dir", args.fixture], env=redis_env)
                compare_rollback(args.processor, directory / "reimport-export", settings, generation, redis_env)
                last = query(args.processor, no_local_state, (2, 1000, 200), redis_env)
                compare(baseline[(2, 1000, 200)], last, "reimport")
                fit_acceptance(last)
                if no_local_state.exists():
                    raise AssertionError("Redis queries created local replay state")
            finally:
                redis.stop()
                if difference := first_difference(input_hashes, snapshots(migration), "migration input files"):
                    raise AssertionError(f"migration input was modified: {difference}")
    finally:
        if difference := first_difference(snapshot, snapshots(args.fixture), "fixture files"):
            raise AssertionError(f"legacy input was modified: {difference}")
    return {
        "redis_version": version,
        "redis_appendonly_restart_verified": True,
        "fixture_sha256": snapshot["recent-injections/history.sqlite"],
        "fixture_unchanged": True,
        "shot_count": len(FIXTURE_IDS),
        "orbit_slots_per_shot": 120,
        "all_fit_and_orbit_fields_verified": True,
        "ranges_start_end_limit": RANGES,
        "idempotent_reimport_and_revision_preservation_verified": True,
        "rollback_settings_receipts_and_generation_verified": True,
        **expected_fits,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--processor", type=Path, required=True, help="Redis-capable tbt-processor")
    parser.add_argument("--legacy-processor", type=Path, help="optional pre-migration tbt-processor")
    parser.add_argument("--fixture", type=Path, required=True, help="five-shot saved state fixture")
    parser.add_argument("--redis-server", default=shutil.which("redis-server") or "redis-server")
    parser.add_argument("--redis-cli", default=shutil.which("redis-cli") or "redis-cli")
    parser.add_argument("--report", type=Path, help="write the verification JSON to this file")
    args = parser.parse_args()
    for field in ("processor", "legacy_processor", "fixture"):
        value = getattr(args, field)
        if value is not None:
            setattr(args, field, value.resolve(strict=True))
    result = json.dumps(check(args), indent=2)
    if args.report is not None:
        args.report.write_text(result + "\n")
    print(result)


if __name__ == "__main__":
    main()
