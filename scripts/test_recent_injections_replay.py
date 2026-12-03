#!/usr/bin/env python3
"""Exercise Recent injections with the November 30 lossless stored prefixes.

The private corpus is supplied out of tree. Files are read straight from the
hash-pinned handoffs that the archive verifier produced from original receipts,
manifests and position payloads. The qualification state is isolated.
"""
import argparse
import csv
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

import numpy as np


FROZEN_ALGORITHM = "injection-tune-delta-v1"


def digest(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def by_time(path, key):
    with path.open() as handle:
        rows = [json.loads(line) for line in handle]
    result = {int(row[key]): row for row in rows}
    assert len(result) == len(rows)
    return result


def qualify(corpus, inventory, calibration, scratch, output):
    pins = json.loads((corpus / "artifact-manifest.json").read_text())["output_digests"]
    stems = (
        "heldout-input/selection.json",
        "heldout/native.jsonl",
        "heldout/source-manifest.jsonl",
        "heldout/per-shot.csv",
    )
    packs = ["heldout-input/" + part + "-prefixes.tar" for part in ("spark", "iskra")]
    for name in [*stems, *packs]:
        assert digest(corpus / name) == pins[name], f"Evidence hash mismatch for {name}"
    expected = [
        int(name.split("_")[1].split(".")[0])
        for name in json.loads((corpus / stems[0]).read_text())["files"]
    ]
    native = by_time(corpus / stems[1], "source_time_ms")
    manifests = by_time(corpus / stems[2], "target_ms")
    assert (
        sorted(set(expected)) == expected
        and len(expected) == 128
        and set(expected) == native.keys() == manifests.keys()
    )
    assert all(shot["algorithm"] == FROZEN_ALGORITHM for shot in native.values())
    sources = json.loads(inventory.read_text())["sources"]
    layout = {plane: [s["id"] for s in sources if s["plane"] == plane] for plane in ("H", "V")}
    config = json.loads(calibration.read_text())
    controls = {
        bpm["name"]: (board, bpm["position_scaling"])
        for board, node in config["nodes"].items()
        for bpm in node["bpms"]
    }
    (scratch / "layout.json").write_text(json.dumps(layout))
    (scratch / "calibration.sha256").write_text(digest(calibration))
    truth = {}
    with (scratch / "shots.jsonl").open("w") as shots, (scratch / "positions.f32le").open(
        "wb"
    ) as waves:
        for name in packs:
            with tarfile.open(corpus / name) as archive:
                for member in archive:
                    if not member.isfile() or not member.name.endswith(".npz"):
                        continue
                    ms = int(Path(member.name).stem)
                    with np.load(
                        io.BytesIO(archive.extractfile(member).read()), allow_pickle=False
                    ) as prefix:
                        proof = json.loads(str(prefix["metadata"]))
                        assert ms not in truth and proof == {
                            k: v for k, v in manifests[ms].items() if k != "partition"
                        }
                        assert (
                            proof["beam"]["passed"]
                            and not proof["synthetic"]
                            and proof["mode_evidence"]["all_observed_digitizers_qualified"]
                        )
                        assert (
                            proof["beam"]["window_start"] == 0
                            and proof["beam"]["window_end"] >= 465
                        )
                        stream_by_id = {s["source_id"]: s for s in proof["streams"]}
                        assert len(stream_by_id) == proof["captured_streams"]
                        assert set(prefix.files) == stream_by_id.keys() | {"metadata"}
                        provenance = []
                        truth[ms] = {}
                        for source in sources:
                            bpm = source["id"]
                            if bpm not in stream_by_id:
                                continue
                            stream = stream_by_id[bpm]
                            assert (
                                stream["digitizer"],
                                stream["plane"],
                                stream["stream_key"],
                                stream["source_endpoint"],
                            ) == (
                                source["digitizer"],
                                source["plane"],
                                source["position_key"],
                                f'redis://{source["host"]}:{source["port"]}/{source["db"]}',
                            )
                            provenance.append(
                                dict(
                                    id=bpm,
                                    source_key=stream["stream_key"],
                                    source_stream_id=stream["stream_id"],
                                    sample_count=stream["sample_count"],
                                )
                            )
                        for plane, names in layout.items():
                            positions = np.full((len(names), 464), np.nan, dtype="<f4")
                            for slot, bpm in enumerate(names):
                                if bpm in stream_by_id:
                                    raw = prefix[bpm]
                                    board, coeff = controls[bpm]
                                    assert (
                                        board == stream_by_id[bpm]["digitizer"]
                                        and coeff["method"] == "linear"
                                    )
                                    offset, scale, denominator = coeff["coeffs"]
                                    assert denominator != 0 and raw.shape == (465,)
                                    with np.errstate(invalid="ignore"):
                                        positions[slot] = raw[1:465] * np.float32(
                                            scale / denominator
                                        ) + np.float32(offset)
                                    positions[slot, ~np.isfinite(positions[slot])] = np.nan
                            positions.tofile(waves)
                            if plane == "H":
                                # The old database holds finite HP201 positions under a
                                # ring-wide beam gate. The reader must leave that slot blank.
                                slot = names.index("HP201")
                                assert np.isfinite(positions[slot]).any()
                                positions[slot] = np.nan

                            def means(s):
                                count = np.isfinite(s).sum(axis=1)
                                return np.divide(
                                    np.nansum(s, axis=1, dtype=np.float64),
                                    count,
                                    where=count > 0,
                                    out=np.full(len(s), np.nan),
                                )

                            truth[ms][plane] = {
                                "early": means(positions[:, :128]),
                                "late": means(positions[:, 336:]),
                                "turn-2": positions[:, 0],
                                "turn-465": positions[:, -1],
                            }
                        assert native[ms]["acquisition_id"] == "spill_" + str(ms)
                        shots.write(
                            json.dumps(
                                dict(
                                    id=native[ms]["acquisition_id"],
                                    source_time_ms=ms,
                                    sources=provenance,
                                    injection=native[ms],
                                )
                            )
                            + "\n"
                        )
    assert truth.keys() == native.keys()
    repo = Path(__file__).resolve().parents[1]
    subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "--test",
            "recent_injection_replay",
            "replay_qualified_prefixes",
            "--",
            "--ignored",
        ],
        check=True,
        cwd=repo,
        env=dict(os.environ, RECENT_PREFIX_FIXTURE=str(scratch), RECENT_REPLAY_OUTPUT=str(output)),
    )
    with (corpus / "heldout/per-shot.csv").open() as handle:
        reference = {(int(r["target_ms"]), r["plane"]): r for r in csv.DictReader(handle)}
    counts = {}
    for name in ("early", "late", "turn-2", "turn-465"):
        page = json.loads((output / (name + ".json")).read_text())
        assert page["bpms"] == layout and [s["source_time_ms"] for s in page["shots"]] == expected
        for shot in page["shots"]:
            ms = shot["source_time_ms"]
            assert (
                shot["id"] == native[ms]["acquisition_id"]
                and shot["orbit_evidence"] == "archive_gate"
                and shot["fixed_tune_algorithm"] == FROZEN_ALGORITHM
                and shot["fixed_tune_evidence"] == "archive_gate"
            )
            assert shot["calibration_sha256"] == digest(calibration)
            for plane in layout:
                actual = shot[plane]
                assert not actual[
                    "trajectory"
                ], "465-turn fixture cannot establish a long trajectory"
                for field in ("early", "late"):
                    window = native[ms]["planes"][plane][field]
                    assert actual[field] == (None if window["reasons"] else window["q"])
                ref = reference[ms, plane]
                delta = float(ref["reference_delta_q"]) if ref["valid"] == "True" else None
                if delta is None:
                    assert actual["delta"] is None
                else:
                    np.testing.assert_allclose(actual["delta"], delta, atol=1e-12, rtol=0)
                np.testing.assert_allclose(
                    np.asarray(actual["orbit"], dtype=float),
                    truth[ms][plane][name],
                    atol=1e-5,
                    rtol=1e-6,
                    equal_nan=True,
                )
                if plane == "V":
                    assert actual["orbit"][layout[plane].index("VP204")] is None
        counts = {p: sum(s[p]["delta"] is not None for s in page["shots"]) for p in layout}
        assert counts == {"H": 61, "V": 65}
    report = {
        "beam_injections": len(expected),
        "fixed_tune_algorithm": FROZEN_ALGORITHM,
        "accepted_delta_q": counts,
        "missing_bpm": "VP204",
        "requires_channel_beam_evidence": "HP201",
        "orbit_slices": ["early", "late", 2, 465],
        "positions_compared": len(expected) * 120 * 4,
        "first_source_ms": expected[0],
        "last_source_ms": expected[-1],
        "calibration_sha256": digest(calibration),
        "prefix_corpus_sha256": {k: pins[k] for k in packs},
    }
    (output / "cohort-check.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))


def replay_full(files, processor, inventory, calibration, output):
    """Replay the physical archives, then exercise delayed publication in an isolated state."""
    output.mkdir(parents=True, exist_ok=False)
    receipt_paths = [f.with_name(f.name + ".receipt.json") for f in files]
    receipts = [json.loads(p.read_text()) for p in receipt_paths]
    assert len(files) == len({r["event_id"] for r in receipts}) == 2
    for path, receipt in zip(files, receipts):
        assert receipt["verified"] and digest(path) == receipt["sha256"]
    seed = [
        processor,
        "recent-seed",
        "--state-dir",
        output / "state",
        "--sources",
        inventory,
        "--orbit-calibration",
        calibration,
    ]
    for archive in files:
        seed.extend(["--archive-file", archive])
    subprocess.run(seed, check=True)
    spec = json.loads(subprocess.check_output([processor, "defaults"]))
    for archive, receipt in zip(files, receipts):
        job = {
            "archive": dict(receipt, transfer_state="verified"),
            "manifest_sha256": receipt["manifest_sha256"],
            "settings": {"revision": 0, "spec": spec},
            "generation": 1,
            "recorded_sources": None,
        }
        destination = output / receipt["event_id"]
        destination.mkdir()
        with tempfile.TemporaryDirectory() as local:
            scratch = Path(local)
            shutil.copyfile(archive, scratch / "capture.tar.zst")
            (scratch / "job.json").write_text(json.dumps(job))
            subprocess.run([processor, "replay-worker", "--job", scratch / "job.json"], check=True)
            shutil.copyfile(scratch / "result.json", destination / "result.json")
    subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "--test",
            "recent_injection_replay",
            "full_length_delayed_completion",
            "--",
            "--ignored",
        ],
        check=True,
        cwd=Path(__file__).resolve().parents[1],
        env=dict(os.environ, RECENT_FULL_LENGTH=str(output)),
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("corpus", "inventory", "calibration", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument(
        "--full-archive",
        type=Path,
        action="append",
        default=[],
        help="Optional two full-length archive paths with adjacent verified receipts",
    )
    parser.add_argument(
        "--processor", type=Path, help="Release tbt-processor binary for full archive qualification"
    )
    args = parser.parse_args()
    if args.full_archive and (len(args.full_archive) != 2 or not args.processor):
        parser.error("full-length qualification needs two --full-archive values and --processor")
    args.output.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory() as directory:
        qualify(
            args.corpus, args.inventory, args.calibration, Path(directory), args.output.resolve()
        )

    if args.full_archive:
        replay_full(
            args.full_archive,
            args.processor.resolve(),
            args.inventory,
            args.calibration,
            args.output.resolve() / "full-length",
        )
