#!/usr/bin/env python3
"""Isolated end-to-end runtime checks; never contacts hardware Redis endpoints."""

import argparse, hashlib, json, math, os, pathlib, shutil, socket, struct, subprocess, tempfile, time

def main():

    parser = argparse.ArgumentParser(description="Exercise the tune processor using isolated loopback Redis servers")
    parser.add_argument("--binary", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[1] / "target/debug/tbt-processor")
    parser.add_argument("--redis-server", default=shutil.which("redis-server"))
    parser.add_argument("--evidence-dir", type=pathlib.Path)
    args = parser.parse_args()
    if not args.redis_server: parser.error("redis-server is required")
    if args.evidence_dir: args.evidence_dir.mkdir(parents=True, exist_ok=True)
    root = pathlib.Path(tempfile.mkdtemp(prefix="tune-runtime-integration-", dir=args.evidence_dir))
    binary = args.binary.resolve()
    processes = []

    class Redis:
        def __init__(self, port, db=0):
            self.port, self.db = port, db
        def cmd(self, *args):
            args = [x if isinstance(x, bytes) else str(x).encode() for x in args]
            raw = b"*" + str(len(args)).encode() + b"\r\n" + b"".join(b"$" + str(len(x)).encode() + b"\r\n" + x + b"\r\n" for x in args)
            with socket.create_connection(("127.0.0.1", self.port), timeout=2) as sock:
                stream = sock.makefile("rb")
                if self.db:
                    sock.sendall(f"SELECT {self.db}\r\n".encode())
                    assert stream.readline() == b"+OK\r\n"
                sock.sendall(raw)
                def read():
                    line = stream.readline(); tag, value = line[:1], line[1:-2]
                    if tag == b"+": return value
                    if tag == b"-": raise RuntimeError(value.decode())
                    if tag == b":": return int(value)
                    if tag == b"$":
                        n = int(value)
                        if n < 0: return None
                        data = stream.read(n); stream.read(2); return data
                    if tag == b"*":
                        n = int(value)
                        return None if n < 0 else [read() for _ in range(n)]
                    raise RuntimeError(line)
                return read()
        def snapshot(self):
            return {key.decode(): hashlib.sha256(repr(self.cmd("XRANGE", key, "-", "+")).encode()).hexdigest() for key in self.cmd("KEYS", "*")}
        def latest(self, key):
            rows = self.cmd("XREVRANGE", key, "+", "-", "COUNT", 1)
            return None if not rows else (rows[0][0].decode(), dict(zip(rows[0][1][::2], rows[0][1][1::2]))[b"_"])

    def wait(fn, label, seconds=15):
        deadline = time.monotonic() + seconds; last = None
        while time.monotonic() < deadline:
            try:
                last = fn()
                if last: return last
            except (OSError, RuntimeError, KeyError, TypeError, json.JSONDecodeError): pass
            time.sleep(.05)
        raise AssertionError(f"timeout {label}: {last}")

    def start_processor():
        process = subprocess.Popen([str(binary), "serve", "--sources", str(root / "sources.json"), "--state-dir", str(root / "state")], stdout=open(root / "stdout.log", "ab"), stderr=open(root / "stderr.log", "ab"), env={**os.environ, "RAYON_NUM_THREADS": "2"})
        processes.append(process)
        return process

    try:
        for port in [6391, 16391]:
            # Refuse to contact or mutate any pre-existing server.
            with socket.socket() as probe:
                if probe.connect_ex(("127.0.0.1", port)) == 0: raise RuntimeError(f"test port {port} is already occupied")
            process = subprocess.Popen([args.redis_server, "--bind", "127.0.0.1", "--port", str(port), "--save", "", "--appendonly", "no", "--dir", str(root)], stdout=open(root / f"redis-{port}.log", "wb"), stderr=subprocess.STDOUT)
            processes.append(process)
            wait(lambda: Redis(port).cmd("PING") == b"PONG", f"Redis {port}")
        raw, raw_v, output = Redis(16391), Redis(16391, 1), Redis(6391)
        def node(source):
            return raw if source["plane"] == "H" else raw_v
        def snap():
            return raw.snapshot(), raw_v.snapshot()

        sources = []
        for i, plane in enumerate(["H", "H", "V", "V"]):
            identity = f"{plane}P{101 + i}"
            sources.append(dict(id=identity, plane=plane, digitizer=f"d{i}", ring_order=i * 250, host="127.0.0.1", port=16391, db=int(plane == "V"), position_key=f"{identity}:P", intensity_key=f"{identity}:I", beam_threshold=100))
        (root / "sources.json").write_text(json.dumps(dict(version=1, sources=sources, max_settle_ms=350, test_mode=dict(host="127.0.0.1", port=16391, db=0, key="TEST_MODE_R"))))
        def fast_result(kind=None, source_ms=None):
            row = output.latest("{DR:TUNE}:INJ:RESULT_R")
            if not row:
                return None
            body = json.loads(row[1])
            if kind is not None and body["result_kind"] != kind:
                return None
            if source_ms is not None and body["source_time_ms"] != source_ms:
                return None
            return body

        def native(leaf, wire_format):
            return struct.unpack(wire_format, output.latest("{DR:TUNE}:INJ:" + leaf)[1])[0]

        process = start_processor()
        initial = wait(lambda: fast_result("unavailable", 0), "initial injection status")
        assert initial["injection"] is None and initial["sources"] == []
        for plane in ("H", "V"):
            assert math.isnan(native(plane + ":DQ_R", "<d"))
            assert native(plane + ":VALID_R", "<I") == 0
            assert native(plane + ":SUPPORT_R", "<I") == 0
        assert native("SOURCE_MS_R", "<Q") == 0
        assert native("PUBLISHED_MS_R", "<Q") == initial["published_at_ms"]

        raw.cmd("XADD", "TEST_MODE_R", "*", "_", struct.pack("<I", 1))
        stamp = int(time.time() * 1000)
        for i, source in enumerate(sources):
            q = .65 if source["plane"] == "H" else .715
            samples = [math.cos(2 * math.pi * q * turn + i * .2) + .01 * math.cos(.119 * turn) for turn in range(1024)]
            node(source).cmd("XADD", source["position_key"], f"{stamp}-1", "_", struct.pack("<1024f", *samples))
            node(source).cmd("XADD", source["intensity_key"], f"{stamp}-1", "_", struct.pack("<1024f", *([500.] * 1024)))
        # The mode changes after this source was acquired: source provenance must
        # retain synthetic=true even though the current switch now reads false.
        while int(time.time() * 1000) <= stamp + 2: time.sleep(.001)
        raw.cmd("XADD", "TEST_MODE_R", "*", "_", struct.pack("<I", 0))
        raw_snapshot = snap()
        fast = wait(lambda: fast_result("live", stamp), "synthetic injection result")
        assert fast["algorithm"] == fast["injection"]["algorithm"] == "injection-tune-delta-v2"
        assert all(not mode["qualified"] for mode in fast["injection"]["mode_evidence"]["digitizers"].values())
        assert fast["synthetic"] and fast["processed_at_ms"] >= fast["captured_at_ms"]
        assert fast["published_at_ms"] >= fast["processed_at_ms"]
        assert fast["stale_after_ms"] == 30000
        assert {entry["source_stream_id"] for entry in fast["sources"]} == {f"{stamp}-1"}
        assert {entry["source_endpoint"] for entry in fast["sources"]} == {"redis://127.0.0.1:16391/0", "redis://127.0.0.1:16391/1"}
        assert {entry["intensity_key"] for entry in fast["sources"]} == {s["intensity_key"] for s in sources}
        wait(lambda: output.latest("{DR:TUNE}:HEARTBEAT_R"), "heartbeat")
        startup_receipt = json.loads(output.latest("{DR:TUNE}:SPEC_STATUS_R")[1])
        assert startup_receipt["request_id"] == "startup" and startup_receipt["accepted"] and startup_receipt["revision"] == 0
        for suffix in ["SPEC_R", "SPEC_STATUS_R", "SCHEMA_R", "DEFAULT_SPEC_R", "RESULT_R", "HEARTBEAT_R", "SOURCE_AGE_MS_R", "STATE_R", "H:Q_R", "V:Q_R", "H:STATUS_R", "V:STATUS_R"]:
            assert output.latest("{DR:TUNE}:" + suffix), suffix
        processes[0].terminate(); processes[0].wait(timeout=5)
        restarted_output = subprocess.Popen([args.redis_server, "--bind", "127.0.0.1", "--port", "6391", "--save", "", "--appendonly", "no", "--dir", str(root)], stdout=open(root / "redis-restart.log", "wb"), stderr=subprocess.STDOUT)
        processes.append(restarted_output)
        wait(lambda: output.cmd("PING") == b"PONG", "restarted derived Redis")
        wait(lambda: output.latest("{DR:TUNE}:HEARTBEAT_R"), "reconnected heartbeat")
        for suffix in ["SPEC_R", "SPEC_STATUS_R", "SCHEMA_R", "DEFAULT_SPEC_R", "RESULT_R", "HEARTBEAT_R", "SOURCE_AGE_MS_R", "STATE_R", "H:Q_R", "V:Q_R", "H:STATUS_R", "V:STATUS_R"]:
            assert output.latest("{DR:TUNE}:" + suffix), suffix
        recovered_fast = wait(lambda: fast_result("live", stamp), "injection recovery after derived Redis restart")
        assert recovered_fast == fast
        spec = json.loads(subprocess.check_output([str(binary), "defaults"]))
        for plane in ["H", "V"]: spec["planes"][plane]["n"] = 2
        for name in ["selection", "trajectory"]:
            spec[name]["window_turns"] = 128; spec[name]["step_turns"] = 32
        spec["tracking"]["injection_window_turns"] = 128
        spec["search"]["fit_windows"] = 4; spec["search"]["beam_width"] = 8
        spec["quality"]["suppress_synthetic"] = False; spec["quality"]["stale_after_ms"] = 30000
        def request(identity, revision, value):
            output.cmd("XADD", "{DR:TUNE}:SPEC_S", "*", "_", json.dumps(dict(request_id=identity, expected_revision=revision, spec=value)))
        def result_revision(revision):
            row = output.latest("{DR:TUNE}:RESULT_R")
            if not row: return False
            value = json.loads(row[1])
            return value if value["configuration_revision"] == revision and value["acquisition_id"] else False
        request("accept-1", 0, spec)
        result = wait(lambda: result_revision(1), "result revision1")
        assert result["source_time_ms"] == stamp and result["synthetic"] is True
        assert result["injection"] == fast["injection"]
        assert result["acquisition_id"] == fast["acquisition_id"]
        assert native("H:VALID_R", "<I") == 0 and math.isnan(native("H:DQ_R", "<d"))
        assert native("V:VALID_R", "<I") == 0 and math.isnan(native("V:DQ_R", "<d"))
        assert all(result["planes"][plane]["state"] == "valid" for plane in ["H", "V"]), result["planes"]
        assert struct.unpack("<d", output.latest("{DR:TUNE}:H:Q_R")[1])[0] > .6
        assert json.loads(output.latest("{DR:TUNE}:DEFAULT_SPEC_R")[1])["schema_version"] == 1
        assert "properties" in json.loads(output.latest("{DR:TUNE}:SCHEMA_R")[1])
        previous_receipt_id = output.latest("{DR:TUNE}:SPEC_STATUS_R")[0]
        request("accept-1", 0, spec)
        repeated = wait(lambda: (lambda row: json.loads(row[1]) if row and row[0] != previous_receipt_id and json.loads(row[1])["request_id"] == "accept-1" else False)(output.latest("{DR:TUNE}:SPEC_STATUS_R")), "idempotent receipt")
        assert repeated["accepted"] and repeated["revision"] == 1
        publication_id = output.latest("{DR:TUNE}:RESULT_R")[0]
        assert int(publication_id.split("-")[0]) > stamp and int(publication_id.split("-")[1]) < 1000000
        request("conflict", 0, spec)
        receipt = wait(lambda: (lambda row: json.loads(row[1]) if row and json.loads(row[1]).get("request_id") == "conflict" else False)(output.latest("{DR:TUNE}:SPEC_STATUS_R")), "conflict receipt")
        assert not receipt["accepted"] and receipt["revision"] == 1
        spec["quality"]["stale_after_ms"] = 100
        request("accept-2", 1, spec)
        second = wait(lambda: result_revision(2), "same input reanalysis")
        assert second["source_time_ms"] == stamp and second["acquisition_id"] == result["acquisition_id"] and second["generation"] > result["generation"]
        wait(lambda: math.isnan(struct.unpack("<d", output.latest("{DR:TUNE}:H:Q_R")[1])[0]), "stale NaN scalar")
        assert struct.unpack("<I", output.latest("{DR:TUNE}:H:STATUS_R")[1])[0] == 5
        assert snap() == raw_snapshot, "processor changed a raw Redis key or payload"
        # Byte-identical data with a new source ID must create a new generation.
        assert fast_result() == fast, "full reanalysis republished the injection result"
        scalar_streams = [f"{{DR:TUNE}}:INJ:{p}:{leaf}_R" for p in ("H", "V") for leaf in ("DQ", "VALID", "SUPPORT")]
        prior_points = [output.latest(key)[0] for key in scalar_streams]
        time.sleep(1.15)
        assert prior_points == [output.latest(key)[0] for key in scalar_streams], "heartbeat created extra plot points"
        # Keep long-result publication blocked until the independent product arrives.
        previous_full_id = output.latest("{DR:TUNE}:RESULT_R")[0]
        output.cmd("SET", "{DR:TUNE}:H:Q_R", "wrong-type")
        next_stamp = int(time.time() * 1000)
        mode_key = "{BPM}:DSP_TEST_MODE_R"
        for offset in (-1600, 0, 1600):
            # Board-local test signal in H; independent V has complete zero coverage.
            for board, value in ((raw, 1), (raw_v, 0)):
                board.cmd("XADD", mode_key, f"{next_stamp + offset}-0", "_", struct.pack("<I", value))
        for source in sources:
            for key in [source["position_key"], source["intensity_key"]]:
                node(source).cmd("XADD", key, f"{next_stamp}-1", "_", node(source).latest(key)[1])
        next_fast = wait(lambda: fast_result("live", next_stamp), "injection while full publisher is blocked")
        proof = next_fast["injection"]["mode_evidence"]
        assert proof["global"]["qualified"], proof
        assert all(proof["digitizers"][k]["reason"] == "test_mode_enabled" for k in ("d0", "d1")), proof
        assert all(proof["digitizers"][k]["qualified"] for k in ("d2", "d3")), proof
        assert next_fast["injection"]["planes"]["H"]["early"]["n_channels"] == 0
        assert math.isnan(native("H:DQ_R", "<d"))
        assert not next_fast["synthetic"] and next_fast["acquisition_id"] != fast["acquisition_id"]
        assert output.latest("{DR:TUNE}:RESULT_R")[0] == previous_full_id
        output.cmd("DEL", "{DR:TUNE}:H:Q_R")
        identical = wait(lambda: (lambda value: value if value and value["source_time_ms"] == next_stamp else False)(result_revision(2)), "identical samples with new source ID")
        assert identical["acquisition_id"] != second["acquisition_id"] and identical["generation"] > second["generation"]
        assert identical["planes"]["H"]["candidate_q"] == second["planes"]["H"]["candidate_q"]
        assert identical["synthetic"] is False
        # Missing paired intensity waits for the bounded deadline, then a later exact
        # match refreshes the same acquisition without advancing its source time.
        late_stamp = int(time.time() * 1000)
        for index, source in enumerate(sources):
            node(source).cmd("XADD", source["position_key"], f"{late_stamp}-1", "_", node(source).latest(source["position_key"])[1])
            if index: node(source).cmd("XADD", source["intensity_key"], f"{late_stamp}-1", "_", node(source).latest(source["intensity_key"])[1])
        time.sleep(.18)
        assert result_revision(2)["source_time_ms"] != late_stamp, "partial acquisition was emitted before settle deadline"
        partial = wait(lambda: (lambda value: value if value and value["source_time_ms"] == late_stamp else False)(result_revision(2)), "missing intensity snapshot")
        assert partial["planes"]["H"]["q"] is None
        raw.cmd("XADD", sources[0]["intensity_key"], f"{late_stamp}-1", "_", raw.latest(sources[0]["intensity_key"])[1])
        refreshed = wait(lambda: (lambda value: value if value and value["acquisition_id"] == partial["acquisition_id"] and value["generation"] > partial["generation"] else False)(result_revision(2)), "late exact intensity refresh")
        assert refreshed["source_time_ms"] == late_stamp and refreshed["result_kind"] == "source_refresh"
        fast_refresh = wait(lambda: fast_result("source_refresh", late_stamp), "same source injection refresh")
        assert fast_refresh["acquisition_id"] == refreshed["acquisition_id"]
        saved_input = json.loads((root / "state/latest-input.json").read_text())
        assert saved_input["injection_modes"]["interval_start_ms"] < late_stamp
        assert saved_input["injection_modes"] == fast_refresh["injection"]["mode_evidence"]
        assert fast_refresh["injection"] == refreshed["injection"]
        assert all(row["intensity_stream_id"] == row["source_stream_id"] for row in fast_refresh["sources"])
        assert refreshed["planes"]["H"]["q"] is not None
        raw_snapshot = snap()
        stamp = late_stamp
        process.terminate(); process.wait(timeout=5)
        process = start_processor()
        restored = wait(lambda: (lambda value: value if value and value["generation"] > refreshed["generation"] and value["result_kind"] == "restored" else False)(result_revision(2)), "restored result")
        wait(lambda: fast_result("unavailable", 0), "restart suppresses retained input on live injection outputs")
        assert native("H:VALID_R", "<I") == 0
        assert restored["injection"] == refreshed["injection"]
        assert restored["source_time_ms"] == stamp and restored["acquisition_id"] == refreshed["acquisition_id"]
        subprocess.run([str(binary), "healthcheck", "--state-dir", str(root / "state")], check=True)
        assert output.cmd("XLEN", "{DR:TUNE}:RESULT_R") <= 4
        assert snap() == raw_snapshot, "restart changed raw Redis data"
        # A node outage must invalidate current scalar readbacks without changing age.
        processes[1].terminate(); processes[1].wait(timeout=5)
        failure = wait(lambda: (lambda row: json.loads(row[1]) if row and json.loads(row[1])["result_kind"] == "failure" else False)(output.latest("{DR:TUNE}:RESULT_R")), "source failure snapshot")
        assert failure["source_time_ms"] == stamp
        assert math.isnan(struct.unpack("<d", output.latest("{DR:TUNE}:H:Q_R")[1])[0])
        # An invalid target must stop the whole status publication before any
        # earlier stream is advanced. Repair only this isolated test's key.
        output.cmd("SET", "{DR:TUNE}:H:Q_R", "wrong-type")
        before = output.latest("{DR:TUNE}:HEARTBEAT_R")[0]
        time.sleep(1.2)
        assert output.latest("{DR:TUNE}:HEARTBEAT_R")[0] == before
        output.cmd("DEL", "{DR:TUNE}:H:Q_R")
        wait(lambda: output.latest("{DR:TUNE}:HEARTBEAT_R")[0] != before, "publication repair after wrong type")
        output.cmd("XADD", "{DR:TUNE}:H:Q_R", f"{int(time.time() * 1000) + 60000}-0", "_", struct.pack("<d", .5))
        before = output.latest("{DR:TUNE}:HEARTBEAT_R")[0]
        time.sleep(1.2)
        assert output.latest("{DR:TUNE}:HEARTBEAT_R")[0] == before
        output.cmd("DEL", "{DR:TUNE}:H:Q_R")
        wait(lambda: output.latest("{DR:TUNE}:HEARTBEAT_R")[0] != before, "publication repair after future ID")
        # Heartbeats update source age while leaving the large result stream quiet.
        before_result = output.latest("{DR:TUNE}:RESULT_R")[0]
        before_heartbeat = output.latest("{DR:TUNE}:HEARTBEAT_R")[0]
        wait(lambda: output.latest("{DR:TUNE}:HEARTBEAT_R")[0] != before_heartbeat, "age-only heartbeat")
        assert output.latest("{DR:TUNE}:RESULT_R")[0] == before_result
        last_generation = json.loads(output.latest("{DR:TUNE}:RESULT_R")[1])["generation"]
        process.terminate(); process.wait(timeout=5)
        process = start_processor()
        resumed = wait(lambda: (lambda row: json.loads(row[1]) if row and json.loads(row[1])["generation"] > last_generation else False)(output.latest("{DR:TUNE}:RESULT_R")), "restart after failed generation")
        assert resumed["source_time_ms"] == stamp
        # Start a fresh raw fixture after the outage; the processor was already
        # restarted while the node was down, so its raw acquisition cache is empty.
        raw_again = subprocess.Popen([args.redis_server, "--bind", "127.0.0.1", "--port", "16391",
                                      "--save", "", "--appendonly", "no", "--dir", str(root)],
                                     stdout=open(root / "raw-resumed.log", "wb"), stderr=subprocess.STDOUT)
        processes.append(raw_again)
        wait(lambda: raw.cmd("PING") == b"PONG", "restarted raw fixture")
        ageing = int(time.time() * 1000) - 26000
        raw.cmd("XADD", "TEST_MODE_R", f"{ageing - 3000}-0", "_", struct.pack("<I", 0))
        for offset in (-1500, 0, 1500):
            for board in (raw, raw_v):
                board.cmd("XADD", mode_key, f"{ageing + offset}-0", "_", struct.pack("<I", 0))

        def publish_four(target):
            for j, source in enumerate(sources):
                q = 0.65 if source["plane"] == "H" else 0.715
                waveform = [math.cos(2 * math.pi * q * turn + j * 0.2) for turn in range(1024)]
                node(source).cmd("XADD", source["position_key"], f"{target}-1", "_", struct.pack("<1024f", *waveform))
                node(source).cmd("XADD", source["intensity_key"], f"{target}-1", "_", struct.pack("<1024f", *([500.] * 1024)))

        publish_four(ageing)
        age_record = wait(lambda: fast_result("live", ageing), "aged capture with both boards qualified")
        age_proof = age_record["injection"]["mode_evidence"]
        assert age_proof["global"]["qualified"] and all(m["qualified"] for m in age_proof["digitizers"].values())
        expiry = wait(lambda: (lambda row: row if int(row[0].split("-")[0]) > ageing + 30000 else None)
                      (output.latest("{DR:TUNE}:INJ:H:VALID_R")), "native age transition")
        assert struct.unpack("<I", expiry[1])[0] == 0 and math.isnan(native("H:DQ_R", "<d"))
        assert fast_result() == age_record and native("PUBLISHED_MS_R", "<Q") == age_record["published_at_ms"]

        # Several individually settled acquisitions arrive while a mode read is
        # awaiting its trailing bracket. The audit source carries each known skip.
        burst = set()
        for _ in range(5):
            target = int(time.time() * 1000)
            publish_four(target)
            burst.add(target)
            time.sleep(0.36)
        skipped = wait(lambda: (lambda row: json.loads(row[1]) if row else None)
                       (output.latest("{DR:TUNE}:INJ:SKIPPED_R")), "actual skipped event on audit stream")
        assert skipped["source_time_ms"] in burst and skipped["result_kind"] == "superseded"
        assert skipped["injection"] is None and len(skipped["sources"]) == len(sources)
        assert all(row["source_stream_id"] == f'{skipped["source_time_ms"]}-1' for row in skipped["sources"])
        assert fast_result()["result_kind"] != "superseded"
        report = dict(ok=True, state=str(root), source_time_ms=stamp, generations=[result["generation"], second["generation"], identical["generation"], partial["generation"], refreshed["generation"], restored["generation"], failure["generation"]], publication_id=publication_id, h_q=result["planes"]["H"]["q"], v_q=result["planes"]["V"]["q"], checks=["exact raw IDs and lengths", "synthetic tagging with explicit override", "CAS rejection", "same-input reanalysis", "stale scalar NaN", "restart original source age", "heartbeat healthcheck", "publication clock", "bounded result retention", "source failure snapshot", "schema/default PV keys", "idempotent apply", "acquisition-time synthetic mode", "identical sample new source ID", "bounded partial settle", "late exact intensity refresh", "raw Redis invariance"])
        report["checks"] += ["wrong-type preflight prevents partial status publication", "future-ID preflight prevents partial status publication", "heartbeats do not republish unchanged result"]
        report["checks"] += ["failed generations survive restart"]
        report["checks"] += ["all 12 PV streams initialized before any put"]
        report["checks"] += ["derived Redis restart restores all 12 PV streams before any put"]
        report["checks"] += ["all nine injection streams initialized", "synthetic injection suppressed",
                             "injection/source IDs and published time survive Redis reconnect",
                             "fast acquisition publishes with full publisher blocked",
                             "slow settings and restart do not publish retained beam as live",
                             "injection saved result matches the fast source refresh"]
        assert "conflicting result for the same acquisition generation" not in (root / "stderr.log").read_text()
        report["checks"] += ["missing board mode is unqualified", "board-only test mode excludes H while V is independently qualified",
                             "retained board mode and original samples survive restart", "heartbeat creates no extra injection scalar points"]
        report["checks"] += ["retained history identity and original bytes survive restart",
                             "native age transition preserves actual measurement timestamp",
                             "overloaded scheduler emits exact superseded source IDs on independent Redis audit stream"]
        (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps(report))
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=5)
                except subprocess.TimeoutExpired: process.kill(); process.wait()
        if (root / "stderr.log").exists(): print((root / "stderr.log").read_text()[-3000:])

if __name__ == "__main__":
    main()
