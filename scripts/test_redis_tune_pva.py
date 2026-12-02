#!/usr/bin/env python3
"""Compare the Redis-backed history RPC with the verified five-shot fixture."""

from __future__ import annotations

import argparse
from contextlib import contextmanager, ExitStack
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tempfile
import time

from test_redis_tune_release import REDIS_ENV, RANGES, Redis, compare, execute, query


RPC_FIELDS = re.compile(r'\bstring\s+(meta_json|result_json)\s*=\s*("(?:\\.|[^"\\])*")')


def pva_request(pvxcall, port, case, known=None):
    start, end, limit = case
    payload = dict(version=1, kind="recent_injections", limit=limit, orbit={"start": start, "end": end})
    if known is not None:
        payload["known_revision"] = known
    env = dict(
        os.environ,
        EPICS_PVA_NAME_SERVERS=f"127.0.0.1:{port}",
        EPICS_PVA_ADDR_LIST="",
        EPICS_PVA_AUTO_ADDR_LIST="NO",
        EPICS_PVA_BROADCAST_PORT=str(port),
    )
    response = execute(
        [pvxcall, "-w", "4", "DR:TUNE_CAPTURE_LIST_RPC", "request_json=" + json.dumps(payload)],
        env=env,
        timeout=6,
    )
    fields = {key: json.loads(quoted) for key, quoted in RPC_FIELDS.findall(response)}
    if fields.keys() != {"meta_json", "result_json"}:
        raise RuntimeError(f"unexpected fields in PVA envelope: {sorted(fields)}")
    return json.loads(fields["meta_json"]), json.loads(fields["result_json"] or "null")


def stop(process):
    if process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=5)


@contextmanager
def services(args, work, env, state_dir):
    """Launch a private history service and a supplied local PVA RPC forwarder."""
    for port in (args.history_port, args.pva_port):
        with socket.socket() as probe:
            try:
                probe.bind(("127.0.0.1", port))
            except OSError as exc:
                raise RuntimeError(f"loopback verification port {port} is unavailable") from exc
    with ExitStack() as stack:
        children = []
        for name, argv in (
            ("history", [
                args.processor, "history-serve", "--listen", f"127.0.0.1:{args.history_port}",
                "--state-dir", state_dir, "--replay-work-dir", work,
            ]),
            ("forward", [args.pva_forward]),
        ):
            log = stack.enter_context((work / f"{name}.log").open("w"))
            process = subprocess.Popen(argv, cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT)
            stack.callback(stop, process)
            children.append((name, process))
        deadline = time.monotonic() + 15
        while True:
            try:
                meta, _ = pva_request(args.pvxcall, args.pva_port, RANGES[0])
                if meta["status"] == "ok":
                    break
            except RuntimeError:
                pass
            if time.monotonic() >= deadline or any(p.poll() is not None for _, p in children):
                logs = "\n".join(
                    (work / f"{name}.log").read_text(errors="replace")[-1000:] for name, _ in children
                )
                raise RuntimeError(f"loopback PVA history service was not ready:\n{logs}")
            time.sleep(0.1)
        yield


def check(args):
    env = os.environ.copy()
    env.pop(REDIS_ENV, None)
    env.pop(f"{REDIS_ENV}_FILE", None)
    baseline = {}
    for case in RANGES:
        page = query(args.legacy_processor, args.fixture, case, env)
        baseline[case] = {key: item for key, item in page.items() if key != "query"}
    with tempfile.TemporaryDirectory(prefix="redis-tune-pva-") as directory:
        work = Path(directory)
        state_dir = work / "absent-local-state"
        redis = Redis(work, args.redis_server, args.redis_cli)
        try:
            redis.start()
            env[REDIS_ENV] = redis.url
            execute([args.processor, "redis-import", "--state-dir", args.fixture], env=env)
            with services(args, work, env, state_dir):
                for case in RANGES:
                    meta, page = pva_request(args.pvxcall, args.pva_port, case)
                    if meta["status"] != "ok" or page["revision"] != meta["revision"]:
                        raise AssertionError(f"{case}: inconsistent history envelope")
                    compare(baseline[case], page, f"IOC {case}")
                    meta, empty = pva_request(args.pvxcall, args.pva_port, case, known=page["revision"])
                    if meta["status"] != "unchanged" or empty is not None:
                        raise AssertionError(f"{case}: server did not honor the page revision")
                redis.stop()
                meta, empty = pva_request(args.pvxcall, args.pva_port, RANGES[1])
                if meta["status"] != "unavailable" or empty is not None:
                    raise AssertionError("history service did not report the Redis outage")
                redis.start()
                meta, page = pva_request(args.pvxcall, args.pva_port, RANGES[1])
                if meta["status"] != "ok":
                    raise AssertionError("history service did not reconnect after Redis restart")
                compare(baseline[RANGES[1]], page, "IOC after Redis restart")
                if args.viewer is not None:
                    frame = execute(
                        [args.viewer, "--ioc", f"127.0.0.1:{args.pva_port}",
                         "--screen", "live", "--range", "2-1000", "--snapshot", "120x40"],
                        env=dict(
                            env,
                            XDG_CONFIG_HOME=str(work / "unused-user-preferences"),
                            TUNE_TUI_PVXCALL=str(args.pvxcall),
                        ),
                    )
                    if "V 17/37 · 0 coverage gaps · 20 quality rejects" not in frame:
                        raise AssertionError("viewer did not show the saved paired-intensity quality rejections")
            if state_dir.exists():
                raise AssertionError("history service created local replay state")
        finally:
            redis.stop()
    return {
        "ioc_range_projections": len(RANGES),
        "known_revision_checks": len(RANGES),
        "history_outage_reported": True,
        "history_service_reconnect_verified": True,
        "local_replay_state_created": False,
        "standalone_viewer_snapshot_verified": args.viewer is not None,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag, help_text in (
        ("processor", "Redis-capable tbt-processor with tune-history-rpc"),
        ("legacy-processor", "pre-migration tbt-processor"),
        ("fixture", "five-shot saved state fixture"),
        ("pvxcall", "PVXS pvxcall executable"),
        ("pva-forward", "loopback PVA-to-history forwarder executable"),
    ):
        parser.add_argument(f"--{flag}", type=Path, required=True, help=help_text)
    parser.add_argument("--history-port", type=int, default=55073, help="forwarder's loopback gRPC port")
    parser.add_argument("--pva-port", type=int, default=56075, help="forwarder's loopback PVA port")
    parser.add_argument("--viewer", type=Path, help="also check a standalone tune-tui snapshot")
    parser.add_argument("--redis-server", default=shutil.which("redis-server") or "redis-server")
    parser.add_argument("--redis-cli", default=shutil.which("redis-cli") or "redis-cli")
    parser.add_argument("--report", type=Path, help="write the verification JSON to this file")
    args = parser.parse_args()
    for name in ("processor", "legacy_processor", "fixture", "pvxcall", "pva_forward"):
        setattr(args, name, getattr(args, name).resolve(strict=True))
    if args.viewer is not None:
        args.viewer = args.viewer.resolve(strict=True)
    result = json.dumps(check(args), indent=2)
    if args.report is not None:
        args.report.write_text(result + "\n")
    print(result)


if __name__ == "__main__":
    main()
