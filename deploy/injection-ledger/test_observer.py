"""Exercise clock epochs and outages against an isolated disposable Unix-socket Redis."""
import argparse
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
import tempfile
import time

CLOCK = "{TCLK-MULTICAST}:90"
COUNTER = CLOCK + "_C"


def wait_for(predicate, message, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True)
    binary = os.path.abspath(parser.parse_args().binary)
    with tempfile.TemporaryDirectory(prefix="ledger-", dir="/tmp") as tmp:
        root = Path(tmp)
        sock = str(root / "socket")
        database = root / "state.sqlite"
        catalog = root / "catalog.sqlite"
        with sqlite3.connect(catalog) as c:
            c.executescript("CREATE TABLE decisions(decision_seq INTEGER PRIMARY KEY, target_ms INTEGER,kind TEXT,created_at_ms INTEGER,details_json TEXT); CREATE TABLE archives(target_ms INTEGER,event_id TEXT,sha256 TEXT,relative_path TEXT);")
        url = "redis+unix://" + sock
        processes = []

        def spawn(args):
            child = subprocess.Popen(args, cwd=tmp, stdout=subprocess.DEVNULL)
            processes.append(child)
            return child

        def server():
            child = spawn(["redis-server", "--port", "0", "--unixsocket", sock, "--save", "", "--appendonly", "no"])
            wait_for(lambda: os.path.exists(sock) or child.poll() is not None, "Redis socket startup")
            assert child.poll() is None, "isolated Redis could not bind its Unix socket"
            return child

        def redis(*cmd, payload=None):
            args = ["redis-cli", "-s", sock]
            if payload is not None:
                args.append("-x")
            return subprocess.check_output([*args, *cmd], input=payload)

        def add(stamp, counter, malformed=False):
            rid = f"{stamp}-7"
            if counter is not None:
                redis("XADD", COUNTER, rid, "_", payload=struct.pack("<q", counter))
            redis("XADD", CLOCK, rid, "_", payload=b"broken" if malformed else struct.pack("<II", stamp//1000, (stamp%1000)*1_000_000+7))

        def observer():
            return spawn([binary, "--db", str(database), "serve", "--since-ms", str(start),
                          "--clock-url", url, "--result-url", url, "--catalog", str(catalog)])

        def observed(sql, params=()):
            if not database.exists():
                return None
            try:
                with sqlite3.connect(database, timeout=0.5) as c:
                    return c.execute(sql, params).fetchone()[0]
            except sqlite3.OperationalError:
                return None

        def pulses(n):
            wait_for(lambda: observed("SELECT count(*) FROM pulses") == n, f"expected {n} durable clocks")

        start = int(time.time()*1000)-60_000
        try:
            redis_proc = server()
            watcher = observer()
            wait_for(lambda: observed("SELECT error IS NOT NULL FROM health WHERE source='clock'") == 1,
                     "empty clock stream was treated as healthy")
            redis("HSET", "{TCLK-MULTICAST}:watchdog", "fixture", "1")
            add(start+1000, 8)
            add(start+2000, 9)
            pulses(2)
            watcher.terminate()
            watcher.wait(timeout=5)
            add(start+3000, 12)
            add(start+4000, 1)
            watcher = observer()
            pulses(4)
            assert observed("SELECT count(*) FROM pulses WHERE wire_format='le_u32_sec_nsec' AND length(payload)=8") == 4
            assert observed("SELECT count(DISTINCT epoch) FROM pulses") == 2
            assert observed("SELECT count(*) FROM gaps WHERE reason='counter_jump'") == 1
            assert observed("SELECT count(*) FROM gaps WHERE reason='history_before_first_retained_entry_unknown'") >= 1
            add(start+5000, 2, malformed=True)
            add(start+6000, None)
            pulses(5)
            assert observed("SELECT count(*) FROM rejected_inputs") == 1
            assert observed("SELECT count(*) FROM pulses WHERE counter IS NULL") == 1
            watcher.terminate()
            watcher.wait(timeout=5)
            add(start+7000, 3)
            add(start+8000, 4)
            redis("XTRIM", CLOCK, "MAXLEN", "1")
            watcher = observer()
            pulses(6)
            assert observed("SELECT count(*) FROM gaps WHERE reason='retained_cursor_trimmed'") == 1
            redis_proc.terminate()
            redis_proc.wait(timeout=5)
            wait_for(lambda: observed("SELECT error IS NOT NULL FROM health WHERE source='clock'") == 1,
                     "missing Redis connection did not mark coverage unknown")
            redis_proc = server()
            redis("HSET", "{TCLK-MULTICAST}:watchdog", "fixture", "1")
            add(start+1000, 1)  # ID reused by a new Redis generation.
            pulses(7)
            assert observed("SELECT count(DISTINCT epoch) FROM pulses WHERE entry_id=?", (f"{start+1000}-7",)) == 2
            assert observed("SELECT count(*) FROM gaps WHERE end_ms IS NULL AND source='clock'") == 0
            print("Passed initial coverage, packed timestamps and exact IDs, restart, duplicate prevention, counter gap/reset, bad payload, missing counter, trim, Redis outage and ID reuse.")
        finally:
            for proc in reversed(processes):
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=5)


if __name__ == "__main__":
    main()
