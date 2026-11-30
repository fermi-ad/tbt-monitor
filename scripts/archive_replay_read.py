#!/usr/bin/env python3
"""Read one verified Delivery Ring archive through a dedicated SSH forced command."""

from __future__ import annotations

import argparse
import contextlib
import datetime as dt
import json
import os
from pathlib import Path
import stat
import sys

sys.dont_write_bytecode = True

from archive_transfer import (
    CHUNK,
    HEADER_LIMIT,
    SHA256,
    TransferError,
    check_receipt,
    integer,
    receiver_deadline,
    validate_header,
)

REQUEST_FIELDS = {"version", "event_id", "target_ms", "sha256", "bytes"}


def request_header(source) -> dict:
    line = source.readline(HEADER_LIMIT + 1)
    if not line.endswith(b"\n") or len(line) > HEADER_LIMIT or source.read(1):
        raise TransferError("protocol_error", "expected one bounded replay request")
    request = json.loads(line)
    if (
        not isinstance(request, dict)
        or set(request) != REQUEST_FIELDS
        or type(request["version"]) is not int
        or request["version"] != 1
    ):
        raise TransferError("protocol_error", "invalid replay request fields")
    target = integer(request["target_ms"], "target_ms", 1)
    date = dt.datetime.fromtimestamp(target // 1000, dt.timezone.utc)
    relative = f"{date.year:04d}/{date.month:02d}/{date.day:02d}/spill_{target}.tar.zst"
    return validate_header({**request, "op": "status", "relative_path": relative})


@contextlib.contextmanager
def regular_member(parent_fd: int, name: str):
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    with os.fdopen(os.open(name, flags, dir_fd=parent_fd), "rb") as handle:
        metadata = os.fstat(handle.fileno())
        if not stat.S_ISREG(metadata.st_mode):
            raise TransferError("unsafe_path", "archive member is not a regular file")
        yield handle, metadata.st_size


def serve(root: Path, source, output, *, timeout: float = 120):
    """Read a verified receipt and its immutable archive with no server writes."""
    with receiver_deadline(timeout), contextlib.ExitStack() as stack:
        header = request_header(source)
        relative = Path(header["relative_path"])
        root = root.resolve(strict=True)
        flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
        directory = os.open(root, flags)
        stack.callback(os.close, directory)
        for component in relative.parts[:-1]:
            directory = os.open(component, flags, dir_fd=directory)
            stack.callback(os.close, directory)
        with regular_member(directory, relative.name + ".receipt.json") as (handle, size):
            if size > HEADER_LIMIT:
                raise TransferError("invalid_receipt", "archive receipt exceeds byte limit")
            data = handle.read(HEADER_LIMIT + 1)
            if len(data) != size:
                raise TransferError("invalid_receipt", "archive receipt changed while reading")
        receipt = json.loads(data)
        check_receipt(receipt, header)
        manifest_digest = receipt.get("manifest_sha256")
        if (
            receipt.get("remote_path") != str(root / relative)
            or receipt.get("target_ms") != header["target_ms"]
            or receipt.get("capture_status") not in ("Complete", "Partial")
            or not isinstance(manifest_digest, str)
            or not SHA256.fullmatch(manifest_digest)
        ):
            raise TransferError("invalid_receipt", "archive receipt provenance is incomplete")
        with regular_member(directory, relative.name) as (archive, size):
            if size != header["bytes"]:
                raise TransferError("invalid_archive", "archive length differs from its receipt")
            reply = (json.dumps({"ok": True, "receipt": receipt}, allow_nan=False) + "\n").encode()
            if len(reply) > HEADER_LIMIT:
                raise TransferError("invalid_receipt", "archive receipt exceeds reply limit")
            output.write(reply)
            while size:
                block = archive.read(min(size, CHUNK))
                if not block:
                    raise TransferError("invalid_archive", "archive was truncated while reading")
                output.write(block)
                size -= len(block)
            if archive.read(1):
                raise TransferError("invalid_archive", "archive grew while reading")
            output.flush()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    args = parser.parse_args()
    try:
        serve(args.root, sys.stdin.buffer, sys.stdout.buffer)
        return 0
    except TransferError as error:
        print(f"{error.code}: {error}", file=sys.stderr)
    except (OSError, ValueError, OverflowError):
        print("The requested verified archive could not be read", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
