#!/usr/bin/env python3
"""Checks for the dedicated archive read command."""

import io
import json
from pathlib import Path
import tempfile
import unittest

import archive_replay_read as reader
import archive_transfer as transfer
from test_archive_transfer import TARGET, ZSTD, compressed_fixture, header_for, protocol


@unittest.skipUnless(ZSTD, "zstd is required for real compressed archives")
class ArchiveReplayReadTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.archive = compressed_fixture()
        cls.header = header_for(cls.archive)

    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix="replay-reader-test-")
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name).resolve()
        self.receipt = transfer.receive(
            self.root,
            protocol(self.header, self.archive),
            reserve_bytes=0,
            reserve_fraction=0,
            zstd=ZSTD,
        )["receipt"]
        self.path = self.root / self.header["relative_path"]
        self.request = {
            "version": 1,
            "event_id": self.header["event_id"],
            "target_ms": TARGET,
            "sha256": self.header["sha256"],
            "bytes": len(self.archive),
        }

    def serve(self, **updates):
        output = io.BytesIO()
        reader.serve(self.root, protocol({**self.request, **updates}), output)
        return output.getvalue().split(b"\n", 1)

    def test_streams_one_verified_archive_and_preserves_source_files(self):
        receipt_path = transfer.receipt_path(self.path)
        original = receipt_path.read_bytes()
        before = set(self.root.rglob("*"))
        header, data = self.serve()
        self.assertEqual(json.loads(header), {"ok": True, "receipt": self.receipt})
        self.assertEqual(data, self.archive)
        self.assertEqual(receipt_path.read_bytes(), original)
        self.assertEqual(set(self.root.rglob("*")), before)

    def test_rejects_paths_wrong_identity_and_unverified_content(self):
        with self.assertRaises(transfer.TransferError):
            self.serve(relative_path="../unused")
        with self.assertRaises(transfer.TransferError):
            self.serve(event_id="spill_1")
        with self.assertRaises(transfer.TransferError):
            self.serve(sha256="0" * 64)
        receipt_path = transfer.receipt_path(self.path)
        receipt_path.unlink()
        with self.assertRaises(FileNotFoundError):
            self.serve()
        self.assertFalse(receipt_path.exists())

    def test_rejects_links_and_extra_request_bytes(self):
        output = io.BytesIO()
        with self.assertRaises(transfer.TransferError):
            reader.serve(self.root, protocol(self.request, b"unexpected"), output)
        self.assertEqual(output.getvalue(), b"")
        destination = self.root / "unrelated"
        self.path.rename(destination)
        self.path.symlink_to(destination)
        with self.assertRaises(OSError):
            self.serve()
        self.assertEqual(destination.read_bytes(), self.archive)


if __name__ == "__main__":
    unittest.main()
