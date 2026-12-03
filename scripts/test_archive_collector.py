#!/usr/bin/env python3
"""Exercise the collector against an isolated real Redis and temporary archives."""
from __future__ import annotations

import argparse
import array
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest

REPO = Path(__file__).resolve().parents[1]
BINARY = REPO / "target/debug/tbt-collector"
BENCHMARK = False


class Redis:
    def __init__(self, port, db=0):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=3)
        self.socket.settimeout(10)
        self.reader = self.socket.makefile("rb")
        if db:
            self.command("SELECT", db)

    def read(self):
        tag = self.reader.read(1)
        line = self.reader.readline().rstrip(b"\r\n")
        if tag == b"+":
            return line
        if tag == b"-":
            raise RuntimeError(line.decode())
        if tag == b":":
            return int(line)
        if tag == b"$":
            length = int(line)
            if length == -1:
                return None
            result = self.reader.read(length)
            if len(result) != length or self.reader.read(2) != b"\r\n":
                raise RuntimeError("incomplete Redis bulk response")
            return result
        if tag == b"*":
            count = int(line)
            return None if count == -1 else [self.read() for _ in range(count)]
        raise RuntimeError("unexpected Redis response %r" % tag)

    def command(self, *arguments):
        values = [a if isinstance(a, bytes) else str(a).encode() for a in arguments]
        self.socket.sendall(b"*%d\r\n" % len(values) + b"".join(b"$%d\r\n" % len(a) + a + b"\r\n" for a in values))
        return self.read()

    def close(self):
        self.reader.close()
        self.socket.close()


def topology(port):
    sources, device, db = [], None, -1
    for line in (REPO / "config/monitor.cfg").read_text().splitlines():
        if line == "[[device]]":
            db += 1
        if line.startswith("bpm_ip="):
            device = "digit" + line.split(".")[-1]
        if not line.startswith("stream_key="):
            continue
        match = re.search(r":([HV]P\d+):TBT_POSITION_RAW$", line)
        if not match:
            continue
        identity = match.group(1)
        sources.append(dict(id=identity, plane=identity[0], digitizer=device,
                            ring_order=int(identity[2:]), host="127.0.0.1", port=port, db=db,
                            position_key="{BPM}:" + identity + ":POSITION_RAW_R",
                            intensity_key="{BPM}:" + identity + ":INTENSITY_RAW_R", beam_threshold=200))
    assert len(sources) == 120 and db == 29
    return dict(version=1, sources=sources,
                test_mode=dict(host="127.0.0.1", port=port, db=31, key="{MUON:BPM}:TEST_MODE_R"))


class CollectorPipeline(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not BINARY.is_file():
            raise unittest.SkipTest("build tbt-collector before running the integration suite")
        if not shutil.which("redis-server"):
            raise unittest.SkipTest("redis-server is required")
        cls.server_root = tempfile.TemporaryDirectory(prefix="dr-archive-redis-")
        with socket.socket() as reserve:
            reserve.bind(("127.0.0.1", 0))
            cls.port = reserve.getsockname()[1]
        cls.redis_log = open(Path(cls.server_root.name) / "redis.log", "wb")
        cls.server = subprocess.Popen(["redis-server", "--bind", "127.0.0.1", "--port", str(cls.port),
                                       "--databases", "64", "--save", "", "--appendonly", "no",
                                       "--dir", cls.server_root.name], stdout=cls.redis_log, stderr=subprocess.STDOUT)
        for _ in range(100):
            try:
                client = Redis(cls.port)
                client.command("PING")
                client.close()
                return
            except (OSError, RuntimeError):
                time.sleep(0.05)
        raise RuntimeError("isolated Redis failed to start")

    @classmethod
    def tearDownClass(cls):
        if hasattr(cls, "server"):
            cls.server.terminate()
            cls.server.wait(timeout=10)
            cls.redis_log.close()
            cls.server_root.cleanup()

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="dr-archive-pipeline-")
        self.root = Path(self.temp.name)
        self.state = self.root / "state"
        self.spool = self.root / "spool"
        self.config = topology(self.port)
        self.sources_path = self.root / "sources.json"
        self.sources_path.write_text(json.dumps(self.config))
        self.policy = json.loads((REPO / "config/archive-policy.json").read_text())
        self.policy.update(retention_enabled=True, local_reserve_bytes=0, local_reserve_fraction=0)
        self.policy_path = self.root / "policy.json"
        self.process = None
        self.process_log = None
        self.clients = [Redis(self.port, db) for db in range(32)]
        self.clients[0].command("FLUSHALL")
        self.last_mode = {}

    def tearDown(self):
        self.stop()
        for client in self.clients:
            client.close()
        self.temp.cleanup()

    def start(self):
        self.policy_path.write_text(json.dumps(self.policy))
        self.process_log = open(self.root / "collector.log", "ab")
        self.process = subprocess.Popen([str(BINARY), "serve", "--sources", str(self.sources_path),
                                         "--policy", str(self.policy_path), "--state-dir", str(self.state),
                                         "--spool-dir", str(self.spool)],
                                        stdout=self.process_log, stderr=subprocess.STDOUT)

    def stop(self, crash=False):
        if self.process is not None:
            if self.process.poll() is None:
                self.process.kill() if crash else self.process.terminate()
            self.process.wait(timeout=10)
            self.process = None
        if self.process_log is not None:
            self.process_log.close()
            self.process_log = None

    def rows(self, table):
        path = self.state / "catalog.sqlite"
        if not path.exists():
            return []
        try:
            with contextlib.closing(sqlite3.connect(path, timeout=1)) as db:
                db.row_factory = sqlite3.Row
                return [dict(row) for row in db.execute("SELECT * FROM " + table)]
        except sqlite3.OperationalError:
            return []

    def wait(self, condition, timeout=25):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if condition():
                return
            if self.process is not None and self.process.poll() is not None:
                self.fail("collector exited:\n" + (self.root / "collector.log").read_text())
            time.sleep(0.05)
        self.fail("timed out; log:\n" + (self.root / "collector.log").read_text())

    def modes(self, target, global_mode=0, missing_board=None):
        if not self.clients[31].command("XLEN", "{MUON:BPM}:TEST_MODE_R"):
            self.clients[31].command("XADD", "{MUON:BPM}:TEST_MODE_R", str(target - 100000) + "-0",
                                     "_", int(global_mode).to_bytes(4, "little"))
        for db in range(30):
            if db == missing_board:
                continue
            for timestamp in range(target - 10000, target + 10001, 1000):
                if timestamp > self.last_mode.get(db, 0):
                    self.clients[db].command("XADD", "{BPM}:DSP_TEST_MODE_R", str(timestamp) + "-0", "_", b"\0" * 4)
                    self.last_mode[db] = timestamp

    def inject(self, target, beam=True, samples=1024, omitted=(), mismatched=(), only=None,
               global_mode=0, missing_board_mode=None, spikes=False, intensity_by_source=None):
        self.modes(target, global_mode, missing_board_mode)
        position = array.array("f", (math.sin(2 * math.pi * .663 * i) for i in range(samples))).tobytes()
        intensity = array.array("f", [1000.0 if beam else 100.0] * samples)
        if spikes:
            for index in range(0, samples, 101):
                intensity[index] = 225.0
        raw_intensity = intensity.tobytes()
        intensity_by_source = intensity_by_source or {}
        for source in self.config["sources"]:
            identity = source["id"]
            if identity in omitted or (only is not None and identity not in only):
                continue
            ident = str(target + source["db"] % 3) + "-17"
            self.clients[source["db"]].command("XADD", source["position_key"], ident, "_", position)
            intensity_id = str(target + source["db"] % 3 + 1) + "-17" if identity in mismatched else ident
            self.clients[source["db"]].command("XADD", source["intensity_key"], intensity_id, "_",
                                               intensity_by_source.get(identity, raw_intensity))

    def archive(self):
        return self.spool / self.rows("archives")[0]["relative_path"]

    def test_complete_archive_export_and_receiver(self):
        self.policy["gate"]["max_turns"] = 512
        measured = array.array("f", [1000.0] * 1024)
        measured[512] = 200.0
        measured[900] = math.nan
        measured[999] = 0.0
        self.inject(int(time.time() * 1000) - 30000, intensity_by_source={"HP101": measured.tobytes()})
        self.start()
        self.wait(lambda: len(self.rows("archives")) == 1)
        archive = self.archive()
        verified = json.loads(subprocess.check_output([str(BINARY), "verify", "--archive", str(archive)]))
        self.assertTrue(verified["valid"])
        self.assertEqual(verified["captured_streams"], 120)
        out = self.root / "exported"
        result = json.loads(subprocess.check_output([str(BINARY), "export", "--archive", str(archive), "--out-dir", str(out)]))
        manifest = json.loads((Path(result["bundle_dir"]) / "manifest.json").read_text())
        self.assertTrue(manifest["beam_evidence"]["passed"])
        self.assertFalse(manifest["synthetic"])
        self.assertEqual(manifest["schema_version"], 1)
        self.assertNotIn("intensity_prefixes", manifest)
        self.assertFalse((Path(result["bundle_dir"]) / "intensity_prefixes").exists())
        self.assertEqual(len(manifest["streams"]), 120)
        self.assertTrue(all(":POSITION_RAW_R" in row["stream_key"] for row in manifest["streams"]))
        early = manifest["early_intensity_evidence"]
        self.assertEqual(early["version"], "raw-intensity-threshold-mask-v1")
        self.assertEqual(len(early["sources"]), 120)
        partner = next(row for row in manifest["source_provenance"] if row["source_id"] == "HP101")
        self.assertEqual(partner["checksum_sha256"], hashlib.sha256(measured.tobytes()).hexdigest())
        self.assertEqual(partner["stream_id"], early["sources"]["HP101"]["stream_id"])
        for row in manifest["streams"]:
            proof = early["sources"][row["source_id"]]
            expected = dict(stream_id=row["stream_id"], threshold=200.0, turn_count=1000,
                            above_threshold_hex="ff" * 125)
            if row["source_id"] == "HP101":
                above = bytearray.fromhex(expected["above_threshold_hex"])
                for turn in (512, 900, 999):
                    above[turn // 8] &= ~(1 << (turn % 8))
                nonfinite = bytearray(125)
                nonfinite[900 // 8] = 1 << (900 % 8)
                expected.update(above_threshold_hex=above.hex(), nonfinite_hex=nonfinite.hex())
            self.assertEqual(proof, expected)
        self.assertEqual(len(list((Path(result["bundle_dir"]) / "payloads").glob("*.bin"))), 120)
        if shutil.which("zstd"):
            row = self.rows("archives")[0]
            header = dict(op="put", event_id=row["event_id"], relative_path=row["relative_path"],
                          sha256=row["sha256"], bytes=row["bytes"])
            remote = self.root / "remote"
            received = subprocess.run([sys.executable, str(REPO / "scripts/archive_transfer.py"), "receive",
                                       "--root", str(remote), "--reserve-bytes", "0", "--reserve-fraction", "0"],
                                      input=json.dumps(header).encode() + b"\n" + archive.read_bytes(), capture_output=True)
            self.assertEqual(received.returncode, 0, received.stderr.decode() + received.stdout.decode())
            self.assertEqual(hashlib.sha256((remote / row["relative_path"]).read_bytes()).hexdigest(), row["sha256"])

    def test_exact_numeric_prefix_preserves_position_and_mask_evidence(self):
        self.policy["intensity_prefix_turns"] = 1000
        self.policy["gate"]["max_turns"] = 512
        measured = array.array("f", (300 + i / 64 for i in range(1024)))
        measured[700] = 200.0
        invalid = array.array("f", measured)
        invalid[900] = math.nan
        target = int(time.time() * 1000) - 30000
        self.inject(target, omitted=("VP102",), intensity_by_source={
            "HP101": measured.tobytes(), "HP103": invalid.tobytes(),
        })
        self.start()
        self.wait(lambda: len(self.rows("archives")) == 1)
        archive = self.archive()
        report = json.loads(subprocess.check_output([str(BINARY), "verify", "--archive", str(archive)]))
        self.assertEqual(report["captured_streams"], 119)
        self.assertEqual(report["capture_status"], "Partial")
        result = json.loads(subprocess.check_output([str(BINARY), "export", "--archive", str(archive),
                                                     "--out-dir", str(self.root / "export")]))
        bundle = Path(result["bundle_dir"])
        manifest = json.loads((bundle / "manifest.json").read_text())
        positions = {row["source_id"]: row for row in manifest["streams"]}
        prefixes = {row["source_id"]: row for row in manifest["intensity_prefixes"]}
        partners = {row["source_id"]: row for row in manifest["source_provenance"]}
        self.assertEqual(manifest["schema_version"], 2)
        self.assertEqual(manifest["intensity_prefix_turns"], 1000)
        self.assertEqual(len(prefixes), 120)
        self.assertEqual(prefixes["VP102"]["status"], "missing")
        self.assertEqual(prefixes["HP103"]["status"], "invalid")
        self.assertNotIn("payload_file", prefixes["HP103"])
        self.assertEqual(manifest["early_intensity_evidence"]["sources"]["HP103"]["turn_count"], 1000)
        row = prefixes["HP101"]
        self.assertEqual(row["status"], "retained")
        self.assertEqual(row["position_stream_id"], positions["HP101"]["stream_id"])
        self.assertEqual(row["intensity_stream_id"], partners["HP101"]["stream_id"])
        self.assertEqual(row["source_checksum_sha256"], hashlib.sha256(measured.tobytes()).hexdigest())
        self.assertEqual((row["sample_start"], row["sample_end_exclusive"], row["payload_bytes"]), (0, 1000, 4000))
        self.assertEqual((bundle / row["payload_file"]).read_bytes(), measured[:1000].tobytes())
        position = (bundle / positions["HP101"]["payload_file"]).read_bytes()
        self.assertEqual(position, array.array("f", (math.sin(2 * math.pi * .663 * i) for i in range(1024))).tobytes())
        self.assertEqual(report["raw_payload_bytes"], 119 * 4096 + 118 * 4000)
        if shutil.which("zstd"):
            record = self.rows("archives")[0]
            header = {key: record[key] for key in ("event_id", "relative_path", "sha256", "bytes")}
            header["op"] = "put"
            remote = self.root / "remote"
            receipt = subprocess.run([sys.executable, str(REPO / "scripts/archive_transfer.py"), "receive",
                                      "--root", str(remote), "--reserve-bytes", "0", "--reserve-fraction", "0"],
                                     input=json.dumps(header).encode() + b"\n" + archive.read_bytes(),
                                     capture_output=True, check=True)
            self.assertEqual(json.loads(receipt.stdout)["receipt"]["captured_streams"], 119)

    def test_short_numeric_prefix_is_stored_at_the_original_length(self):
        self.policy["intensity_prefix_turns"] = 1000
        self.inject(int(time.time() * 1000) - 30000, samples=731)
        self.start()
        self.wait(lambda: len(self.rows("archives")) == 1)
        result = json.loads(subprocess.check_output([str(BINARY), "export", "--archive", str(self.archive()),
                                                     "--out-dir", str(self.root / "export")]))
        bundle = Path(result["bundle_dir"])
        manifest = json.loads((bundle / "manifest.json").read_text())
        self.assertEqual(manifest["capture_diagnostics"]["status"], "Complete")
        self.assertTrue(all(row["status"] == "short" for row in manifest["intensity_prefixes"]))
        for row in manifest["intensity_prefixes"]:
            self.assertEqual((row["sample_start"], row["sample_end_exclusive"], row["sample_count"]), (0, 731, 731))
            self.assertEqual(row["checksum_sha256"], row["source_checksum_sha256"])
            self.assertEqual((bundle / row["payload_file"]).read_bytes(), array.array("f", [1000.0] * 731).tobytes())

    def test_confirmed_beam_partial_capture(self):
        self.inject(int(time.time() * 1000) - 30000, omitted=("HP101",), mismatched=("VP102",))
        self.start()
        self.wait(lambda: len(self.rows("archives")) == 1)
        value = json.loads(subprocess.check_output([str(BINARY), "verify", "--archive", str(self.archive())]))
        self.assertEqual(value["capture_status"], "Partial")
        self.assertEqual(value["captured_streams"], 118)
        proof_ids = value["manifest"]["early_intensity_evidence"]["sources"].keys()
        self.assertEqual(set(proof_ids), {row["source_id"] for row in value["manifest"]["streams"]})
        self.assertTrue({"HP101", "VP102"}.isdisjoint(proof_ids))

    def test_no_beam_with_spikes_retains_no_waveforms(self):
        self.inject(int(time.time() * 1000) - 30000, beam=False, spikes=True)
        self.start()
        self.wait(lambda: bool(self.rows("decisions")))
        self.assertEqual(self.rows("archives"), [])
        self.assertEqual(list(self.spool.rglob("*.tar.zst")), [])
        self.assertEqual(list(self.spool.rglob("*.bin")), [])

    def test_global_synthetic_retains_no_waveforms(self):
        self.inject(int(time.time() * 1000) - 30000, global_mode=1)
        self.start()
        self.wait(lambda: bool(self.rows("decisions")))
        self.assertEqual(self.rows("archives"), [])

    def test_missing_board_mode_excludes_that_board(self):
        self.inject(int(time.time() * 1000) - 30000, missing_board_mode=0)
        self.start()
        self.wait(lambda: len(self.rows("archives")) == 1)
        result = json.loads(subprocess.check_output([str(BINARY), "verify", "--archive", str(self.archive())]))
        self.assertEqual(result["captured_streams"], 116)
        self.assertEqual(result["capture_status"], "Partial")

    def test_shadow_qualifies_without_retaining_positions(self):
        self.policy["retention_enabled"] = False
        self.inject(int(time.time() * 1000) - 30000)
        self.start()
        self.wait(lambda: bool(self.rows("decisions")))
        self.assertEqual(self.rows("archives"), [])
        self.assertEqual(list(self.spool.rglob("*.tar.zst")), [])

    def test_restart_resumes_without_duplicate_and_catches_up(self):
        target = int(time.time() * 1000) - 60000
        self.inject(target)
        self.start()
        self.wait(lambda: len(self.rows("archives")) == 1)
        self.stop(crash=True)
        self.inject(target + 5000)
        self.start()
        self.wait(lambda: len(self.rows("archives")) == 2)
        time.sleep(1)
        self.assertEqual(len(self.rows("archives")), 2)
        self.assertEqual(len({r["event_id"] for r in self.rows("archives")}), 2)

    def test_storage_pressure_preserves_cursors(self):
        self.policy["local_reserve_bytes"] = 2**62
        self.inject(int(time.time() * 1000) - 30000)
        self.start()
        self.wait(lambda: (self.state / "status.json").exists())
        self.wait(lambda: "storage" in json.loads((self.state / "status.json").read_text()).get("state", ""))
        self.assertEqual(self.rows("archives"), [])
        self.assertEqual(self.rows("cursors"), [])
        self.stop()
        self.policy["local_reserve_bytes"] = 0
        self.start()
        self.wait(lambda: len(self.rows("archives")) == 1)

    def test_sustained_full_size_five_second_ingestion(self):
        if not BENCHMARK:
            self.skipTest("enable --benchmark for sustained five-second ingestion")
        self.start()
        accepted = []
        rss = []
        for ordinal in range(12):
            started = time.monotonic()
            target = int(time.time() * 1000)
            self.inject(target, samples=50000)
            self.wait(lambda: len(self.rows("archives")) >= ordinal + 1, timeout=15)
            latency = time.monotonic() - started
            accepted.append(latency)
            rss.append(int(subprocess.check_output(["ps", "-p", str(self.process.pid), "-o", "rss="], text=True).strip()) * 1024)
            print("event %d/12 committed in %.3fs" % (ordinal + 1, latency), flush=True)
            if ordinal != 11:
                time.sleep(max(0, 5 - (time.monotonic() - started)))
        self.assertEqual(len(self.rows("archives")), 12)
        self.assertLess(max(accepted), 5, "collector must sustain the five-second cadence")
        print(json.dumps(dict(events=12, samples_per_stream=50000, max_commit_seconds=max(accepted),
                              mean_commit_seconds=sum(accepted)/len(accepted), max_observed_rss_bytes=max(rss))), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=BINARY)
    parser.add_argument("--benchmark", action="store_true")
    args, remaining = parser.parse_known_args()
    BINARY = args.binary.resolve()
    BENCHMARK = args.benchmark
    unittest.main(argv=[sys.argv[0], "-v", *remaining])
