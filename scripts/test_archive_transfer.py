#!/usr/bin/env python3
"""Isolated archive receiver/offloader integrity and recovery checks."""
from __future__ import annotations

import argparse
import copy
import datetime as dt
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
from unittest import mock


HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("archive_transfer", HERE / "archive_transfer.py")
transfer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(transfer)
ZSTD = shutil.which("zstd")
TARGET = 1794610000000


def fixture_manifest(partial=False):
    inventory, streams, payloads = [], [], {}
    payload = struct.pack("<512f", *([1.0, 2.0, 3.0, 4.0] * 128))
    number = 0
    for house in range(1, 7):
        for node in range(5):
            board = house * 10 + node
            for channel, plane in enumerate(("H", "H", "V", "V")):
                key = f"{{BPM}}:{plane}P{1000 + board * 4 + channel}:POSITION_RAW_R"
                entry = dict(device_label=f"digit{board}", bpm_ip=f"10.200.22.{board}", stream_key=key, plane=plane,
                             source_id=key.split(":")[-2], digitizer=f"digit{board}", house=f"house{house}")
                inventory.append(entry)
                relative = f"payloads/stream_{number:03}.bin"
                streams.append({**entry, "stream_id": f"{TARGET}-1", "stream_ms": TARGET,
                                "payload_file": relative, "payload_bytes": len(payload), "sample_count": 512,
                                "checksum_sha256": hashlib.sha256(payload).hexdigest()})
                payloads[relative] = payload
                number += 1
    if partial:
        payloads.pop(streams.pop()["payload_file"])
    channels = [streams[index]["source_id"] for index in (0, 2, 20, 22, 40, 42)]
    evidence = {"passed": True, "gate_version": "raw-intensity-fixed-pairs-v1", "window_start": 0,
                "window_end": 512, "joint_supported_turns": 512, "channels": channels,
                "digitizers": ["digit10", "digit20", "digit30"], "houses": ["house1", "house2", "house3"],
                "thresholds": {identity: 200.0 for identity in channels}}
    manifest = {"schema_version": 1, "artifact_type": "tbt-monitor.captured-spill", "target_ms": TARGET,
                "same_spill_tolerance_ms": 25, "requested_streams": 120, "captured_streams": len(streams),
                "stream_inventory": inventory, "streams": streams, "synthetic": False,
                "beam_evidence": evidence,
                "capture_diagnostics": {"status": "Partial" if partial else "Complete"}}
    return manifest, payloads


def compressed_fixture(manifest=None, payloads=None, *, change=None, members=None):
    if manifest is None:
        manifest, payloads = fixture_manifest()
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        data = json.dumps(manifest, sort_keys=True).encode()
        info = tarfile.TarInfo("manifest.json")
        info.size = len(data)
        archive.addfile(info, io.BytesIO(data))
        for name, data in payloads.items():
            if change:
                name, data = change(name, data)
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
        for info, data in members or []:
            archive.addfile(info, io.BytesIO(data) if data is not None else None)
    return subprocess.run([ZSTD, "-q", "-c"], input=output.getvalue(), stdout=subprocess.PIPE, check=True).stdout


def header_for(data, op="put"):
    date = dt.datetime.fromtimestamp(TARGET / 1000, dt.timezone.utc)
    return {"op": op, "event_id": f"spill_{TARGET}",
            "relative_path": date.strftime("%Y/%m/%d/") + f"spill_{TARGET}.tar.zst",
            "sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)}


def protocol(header, data=b""):
    return io.BytesIO((json.dumps(header) + "\n").encode() + data)


class ArchiveTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not ZSTD:
            raise unittest.SkipTest("zstd is required for real compressed archive checks")
        cls.good = compressed_fixture()

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="archive-transfer-test-")
        self.root = Path(self.temporary.name)
        self.receiver = self.root / "remote"

    def tearDown(self):
        self.temporary.cleanup()

    def receive(self, header, payload=b"", **kwargs):
        return transfer.receive(self.receiver, protocol(header, payload), reserve_bytes=0, reserve_fraction=0,
                                zstd=ZSTD, **kwargs)

    def assert_rejected(self, data, code="invalid_archive"):
        with self.assertRaises(transfer.TransferError) as error:
            self.receive(header_for(data), data)
        self.assertEqual(error.exception.code, code)
        self.assertFalse(list(self.receiver.glob("**/*.tar.zst")))
        self.assertFalse(list(self.receiver.glob("**/*.incoming")))

    def test_complete_round_trip_and_idempotent_receipt(self):
        header = header_for(self.good)
        first = self.receive(header, self.good)
        self.assertTrue(first["receipt"]["verified"])
        self.assertEqual(first["receipt"]["captured_streams"], 120)
        self.assertEqual(first["receipt"]["capture_status"], "Complete")
        path = self.receiver / header["relative_path"]
        self.assertEqual(path.read_bytes(), self.good)
        self.assertEqual(self.receive({**header, "op": "status"})["receipt"], first["receipt"])
        self.assertEqual(self.receive(header, self.good)["receipt"], first["receipt"])

    def test_partial_round_trip(self):
        manifest, payloads = fixture_manifest(partial=True)
        data = compressed_fixture(manifest, payloads)
        result = self.receive(header_for(data), data)
        self.assertEqual(result["receipt"]["captured_streams"], 119)
        self.assertEqual(result["receipt"]["capture_status"], "Partial")

    def test_rejects_false_beam_or_synthetic(self):
        for field in ("beam", "synthetic"):
            with self.subTest(field=field):
                manifest, payloads = fixture_manifest()
                if field == "beam":
                    manifest["beam_evidence"]["passed"] = False
                else:
                    manifest["synthetic"] = True
                self.assert_rejected(compressed_fixture(manifest, payloads))

    def test_rejects_incomplete_or_inconsistent_beam_evidence(self):
        changes = [
            {"gate_version": ""}, {"window_end": 513}, {"joint_supported_turns": 486},
            {"window_start": 50000, "window_end": 50512},
            {"channels": ["missing"] * 6}, {"digitizers": ["digit10"] * 3},
            {"houses": ["house1"] * 3}, {"thresholds": {}},
        ]
        for change in changes:
            with self.subTest(change=change):
                manifest, payloads = fixture_manifest()
                manifest["beam_evidence"].update(change)
                self.assert_rejected(compressed_fixture(manifest, payloads))

    def test_rejects_beam_window_beyond_recorded_positions(self):
        manifest, payloads = fixture_manifest()
        manifest["beam_evidence"].update(window_start=1, window_end=513)
        self.assert_rejected(compressed_fixture(manifest, payloads))

    def test_receiver_lock_is_nonblocking(self):
        self.receiver.mkdir()
        with (self.receiver / ".receiver.lock").open("a+b") as lock:
            transfer.fcntl.flock(lock, transfer.fcntl.LOCK_EX | transfer.fcntl.LOCK_NB)
            started = time.monotonic()
            with self.assertRaises(transfer.TransferError) as error:
                self.receive(header_for(self.good), self.good)
            self.assertEqual(error.exception.code, "receiver_busy")
            self.assertLess(time.monotonic() - started, 1)

    def test_receiver_deadline_covers_header_body_and_missing_eof(self):
        header = header_for(self.good)
        prefix = (json.dumps(header) + "\n").encode()
        for stage, data in (("header", b""), ("body", prefix + self.good[:20]),
                            ("eof", prefix + self.good)):
            with self.subTest(stage=stage):
                read_fd, write_fd = os.pipe()
                os.set_blocking(write_fd, False)
                try:
                    if data:
                        written = os.write(write_fd, data)
                        self.assertEqual(written, len(data), "test input must fit in its pipe")
                    with os.fdopen(read_fd, "rb") as source:
                        read_fd = None
                        started = time.monotonic()
                        with self.assertRaises(transfer.TransferError) as error:
                            transfer.receive(self.receiver, source, reserve_bytes=0, reserve_fraction=0,
                                             zstd=ZSTD, request_timeout=.08)
                        self.assertEqual(error.exception.code, "receiver_timeout")
                        self.assertLess(time.monotonic() - started, 1)
                finally:
                    os.close(write_fd)
                    if read_fd is not None:
                        os.close(read_fd)
        self.assertFalse(list(self.receiver.glob("**/*.tar.zst")))

    def test_receiver_deadline_covers_verification_and_restores_signal_state(self):
        previous_handler = signal.getsignal(signal.SIGALRM)
        previous_timer = signal.setitimer(signal.ITIMER_REAL, 0)

        def outer_alarm(_signal, _frame):
            raise AssertionError("the outer timer should not expire during this test")

        try:
            signal.signal(signal.SIGALRM, outer_alarm)
            signal.setitimer(signal.ITIMER_REAL, 10)
            with mock.patch.object(transfer, "verify_archive", side_effect=lambda *_args, **_kwargs: time.sleep(10)):
                with self.assertRaises(transfer.TransferError) as error:
                    self.receive(header_for(self.good), self.good, request_timeout=.08)
            self.assertEqual(error.exception.code, "receiver_timeout")
            self.assertIs(signal.getsignal(signal.SIGALRM), outer_alarm)
            remaining, interval = signal.getitimer(signal.ITIMER_REAL)
            self.assertGreater(remaining, 9)
            self.assertLess(remaining, 10)
            self.assertEqual(interval, 0)
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous_handler)
            if previous_timer[0]:
                signal.setitimer(signal.ITIMER_REAL, *previous_timer)
        self.assertFalse(list(self.receiver.glob("**/*.tar.zst")))

    def test_rejects_payload_corruption(self):
        changed = compressed_fixture(change=lambda name, data: (name, b"x" + data[1:]))
        self.assert_rejected(changed)

    def test_rejects_missing_payload(self):
        manifest, payloads = fixture_manifest()
        payloads.pop(next(iter(payloads)))
        self.assert_rejected(compressed_fixture(manifest, payloads))

    def test_rejects_invalid_sample_count(self):
        manifest, payloads = fixture_manifest()
        manifest["streams"][0]["sample_count"] += 1
        self.assert_rejected(compressed_fixture(manifest, payloads))

    def test_rejects_out_of_event_or_malformed_ids(self):
        for value in (f"{TARGET + 26}-1", "invalid"):
            manifest, payloads = fixture_manifest()
            manifest["streams"][0]["stream_id"] = value
            self.assert_rejected(compressed_fixture(manifest, payloads))

    def test_rejects_complete_label_on_partial(self):
        manifest, payloads = fixture_manifest(partial=True)
        manifest["capture_diagnostics"]["status"] = "Complete"
        self.assert_rejected(compressed_fixture(manifest, payloads))

    def test_rejects_intensity_payload(self):
        manifest, payloads = fixture_manifest()
        manifest["streams"][0]["stream_key"] = "{BPM}:HP101:INTENSITY_RAW_R"
        self.assert_rejected(compressed_fixture(manifest, payloads))

    def test_rejects_duplicate_or_extra_members(self):
        for name in ("payloads/stream_000.bin", "unlisted.bin"):
            info = tarfile.TarInfo(name)
            info.size = 4
            self.assert_rejected(compressed_fixture(members=[(info, b"1234")]))

    def test_rejects_links_and_traversal(self):
        for name in ("payloads/link.bin", "../escape"):
            info = tarfile.TarInfo(name)
            info.type = tarfile.SYMTYPE
            info.linkname = "/tmp/escape"
            self.assert_rejected(compressed_fixture(members=[(info, None)]),
                                 "protocol_error" if name.startswith("..") else "invalid_archive")

    def test_rejects_header_traversal_and_date_mismatch(self):
        for relative in ("../escape", "2025/01/01/spill_1794610000000.tar.zst", "/tmp/x"):
            header = {**header_for(self.good), "relative_path": relative}
            with self.assertRaises(transfer.TransferError):
                self.receive(header, self.good)

    def test_rejects_oversized_header_and_archive(self):
        with self.assertRaises(transfer.TransferError):
            transfer.read_header(io.BytesIO(b"x" * (transfer.HEADER_LIMIT + 1)))
        with mock.patch.object(transfer, "UNCOMPRESSED_LIMIT", 4096):
            self.assert_rejected(self.good)

    def test_rejects_short_upload_and_wrong_compressed_digest(self):
        for data, header in ((self.good[:-3], header_for(self.good)),
                             (self.good, {**header_for(self.good), "sha256": "0" * 64})):
            with self.assertRaises(transfer.TransferError):
                self.receive(header, data)
        self.assertFalse(list(self.receiver.glob("**/*.tar.zst")))

    def test_rejects_truncated_zstd_with_recomputed_outer_hash(self):
        self.assert_rejected(self.good[:-8])

    def test_preserves_existing_archive_on_conflict(self):
        original = self.receive(header_for(self.good), self.good)
        altered = compressed_fixture(change=lambda name, data: (name, b"x" + data[1:]))
        with self.assertRaises(transfer.TransferError) as error:
            self.receive(header_for(altered), altered)
        self.assertEqual(error.exception.code, "conflict")
        self.assertEqual(Path(original["receipt"]["remote_path"]).read_bytes(), self.good)

    def test_refuses_symlinked_destination_parent(self):
        self.receiver.mkdir()
        outside = self.root / "outside"
        outside.mkdir()
        (self.receiver / "2026").symlink_to(outside, target_is_directory=True)
        with self.assertRaises(transfer.TransferError):
            self.receive(header_for(self.good), self.good)
        self.assertEqual(list(outside.iterdir()), [])

    def test_reserve_prevents_new_upload_but_allows_existing_receipt(self):
        header = header_for(self.good)
        self.receiver.mkdir()
        with self.assertRaises(transfer.TransferError) as error:
            transfer.receive(self.receiver, protocol(header, self.good), reserve_bytes=2**62, reserve_fraction=0,
                             zstd=ZSTD)
        self.assertEqual(error.exception.code, "disk_full")
        first = self.receive(header, self.good)
        result = transfer.receive(self.receiver, protocol({**header, "op": "status"}), reserve_bytes=2**62,
                                  reserve_fraction=0, zstd=ZSTD)
        self.assertEqual(result["receipt"], first["receipt"])

    def test_recovers_archive_commit_before_receipt(self):
        header = header_for(self.good)
        with mock.patch.object(transfer, "atomic_json", side_effect=OSError("simulated receipt crash")):
            with self.assertRaises(OSError):
                self.receive(header, self.good)
        path = self.receiver / header["relative_path"]
        self.assertTrue(path.is_file())
        self.assertFalse(transfer.receipt_path(path).exists())
        result = self.receive({**header, "op": "status"})
        self.assertTrue(result["receipt"]["verified"])

    def test_replaces_only_own_stale_incoming_upload(self):
        header = header_for(self.good)
        path = self.receiver / header["relative_path"]
        path.parent.mkdir(parents=True)
        stale = path.with_name(f".{path.name}.incoming")
        stale.write_bytes(b"interrupted old upload")
        self.receive(header, self.good)
        self.assertFalse(stale.exists())
        self.assertEqual(path.read_bytes(), self.good)

    def test_reclaims_stale_incoming_before_reserve_check(self):
        header = header_for(self.good)
        path = self.receiver / header["relative_path"]
        path.parent.mkdir(parents=True)
        stale = path.with_name(f".{path.name}.incoming")
        stale.write_bytes(b"stale upload occupies the reserve")

        def observed_capacity(*_):
            return {"available_for_archives_bytes": 0 if stale.exists() else len(self.good) * 2}

        with mock.patch.object(transfer, "capacity", side_effect=observed_capacity):
            result = self.receive(header, self.good)
        self.assertTrue(result["receipt"]["verified"])
        self.assertFalse(stale.exists())

    def prepare_catalog(self):
        state, spool = self.root / "state", self.root / "spool"
        state.mkdir()
        spool.mkdir()
        header = header_for(self.good)
        path = spool / header["relative_path"]
        path.parent.mkdir(parents=True)
        path.write_bytes(self.good)
        connection = sqlite3.connect(state / "catalog.sqlite")
        connection.row_factory = sqlite3.Row
        connection.execute("PRAGMA journal_mode=WAL")
        connection.execute("CREATE TABLE archives (event_id TEXT PRIMARY KEY,target_ms INTEGER,relative_path TEXT,"
                           "sha256 TEXT,bytes INTEGER,capture_status TEXT,transfer_state TEXT DEFAULT 'pending',"
                           "remote_path TEXT,receipt_json TEXT,created_at_ms INTEGER,transferred_at_ms INTEGER,"
                           "local_deleted INTEGER DEFAULT 0)")
        connection.execute("INSERT INTO archives(event_id,target_ms,relative_path,sha256,bytes,capture_status,created_at_ms) "
                           "VALUES(?,?,?,?,?,'Complete',?)", (header["event_id"], TARGET, header["relative_path"],
                                                           header["sha256"], header["bytes"], TARGET))
        connection.commit()
        self.addCleanup(connection.close)
        args = argparse.Namespace(state_dir=state, spool_dir=spool, host="test@example.invalid",
                                  identity_file=self.root / "key", known_hosts=self.root / "known_hosts", request_timeout=5)
        return args, connection, path

    def transport(self, args, header, payload=None):
        return self.receive(header, payload.read_bytes() if payload else b"")

    def test_shipper_records_receipt_before_removing_staging(self):
        args, connection, path = self.prepare_catalog()
        result = transfer.ship_one(args, connection, self.transport)
        self.assertTrue(result["transferred"])
        row = connection.execute("SELECT * FROM archives").fetchone()
        self.assertEqual(row["transfer_state"], "verified")
        self.assertEqual(row["local_deleted"], 1)
        self.assertTrue(json.loads(row["receipt_json"])["verified"])
        self.assertFalse(path.exists())

    def test_recovers_lost_reply_after_remote_commit(self):
        args, connection, path = self.prepare_catalog()

        def interrupted(args, header, payload=None):
            response = self.transport(args, header, payload)
            if header["op"] == "put":
                raise OSError("lost SSH reply after remote commit")
            return response

        with self.assertRaises(OSError):
            transfer.ship_one(args, connection, interrupted)
        self.assertTrue(path.exists())
        self.assertEqual(connection.execute("SELECT transfer_state FROM archives").fetchone()[0], "pending")
        transfer.ship_one(args, connection, self.transport)
        self.assertFalse(path.exists())

    def test_recovers_receipt_commit_before_local_unlink(self):
        args, connection, path = self.prepare_catalog()
        self.transport(args, header_for(self.good), path)
        original_unlink = Path.unlink

        def fail_staging_unlink(target, *a, **kw):
            if target.resolve() == path.resolve():
                raise OSError("simulated local cleanup crash")
            return original_unlink(target, *a, **kw)

        with mock.patch.object(Path, "unlink", fail_staging_unlink):
            with self.assertRaises(OSError):
                transfer.ship_one(args, connection, self.transport)
        row = connection.execute("SELECT transfer_state,local_deleted FROM archives").fetchone()
        self.assertEqual(tuple(row), ("verified", 0))
        self.assertTrue(path.exists())
        transfer.ship_one(args, connection, self.transport)
        self.assertFalse(path.exists())

    def test_forged_receipt_does_not_delete_local_archive(self):
        args, connection, path = self.prepare_catalog()

        def forged(args, header, payload=None):
            response = self.transport(args, header, payload)
            if response.get("receipt"):
                response["receipt"]["sha256"] = "0" * 64
            return response

        with self.assertRaises(transfer.TransferError):
            transfer.ship_one(args, connection, forged)
        self.assertTrue(path.exists())
        self.assertEqual(connection.execute("SELECT transfer_state FROM archives").fetchone()[0], "pending")

    def test_local_corruption_is_preserved_and_not_uploaded(self):
        args, connection, path = self.prepare_catalog()
        path.write_bytes(b"corrupt local archive")
        with self.assertRaises(transfer.TransferError) as error:
            transfer.ship_one(args, connection, self.transport)
        self.assertEqual(error.exception.code, "local_corruption")
        self.assertTrue(path.exists())
        self.assertFalse(list(self.receiver.glob("**/*.tar.zst")))

    def test_ssh_transport_real_streaming_protocol(self):
        args, connection, path = self.prepare_catalog()
        command = [sys.executable, str(HERE / "archive_transfer.py"), "receive", "--root", str(self.receiver),
                   "--reserve-bytes", "0", "--reserve-fraction", "0", "--zstd", ZSTD]
        with mock.patch.object(transfer, "ssh_arguments", return_value=command):
            transfer.ship_one(args, connection)
        self.assertFalse(path.exists())

    def test_ssh_transport_deadline(self):
        args, _, _ = self.prepare_catalog()
        args.request_timeout = .15
        with mock.patch.object(transfer, "ssh_arguments", return_value=[sys.executable, "-c", "import time;time.sleep(10)"]):
            with self.assertRaises(transfer.TransferError) as error:
                transfer.ssh_request(args, {"op": "health"})
        self.assertEqual(error.exception.code, "transfer_timeout")

    def test_ssh_transport_reports_remote_pressure_without_hanging(self):
        args, _, path = self.prepare_catalog()
        command = [sys.executable, str(HERE / "archive_transfer.py"), "receive", "--root", str(self.receiver),
                   "--reserve-bytes", str(2**62), "--reserve-fraction", "0", "--zstd", ZSTD]
        with mock.patch.object(transfer, "ssh_arguments", return_value=command):
            with self.assertRaises(transfer.TransferError) as error:
                transfer.ssh_request(args, header_for(self.good), path)
        self.assertEqual(error.exception.code, "disk_full")
        self.assertTrue(path.exists())

    def test_ssh_is_key_only_with_pinned_host_keys(self):
        args, _, _ = self.prepare_catalog()
        command = transfer.ssh_arguments(args)
        self.assertIn("PreferredAuthentications=publickey", command)
        self.assertIn("IdentityAgent=none", command)
        self.assertIn("StrictHostKeyChecking=yes", command)
        self.assertEqual(command[:4], ["ssh", "-4", "-F", "/dev/null"])
        self.assertLess(command.index("IgnoreUnknown=GSSAPIKeyExchange"), command.index("GSSAPIKeyExchange=no"))
        self.assertEqual(command[-1], "archive-receiver")


if __name__ == "__main__":
    unittest.main(verbosity=2)
