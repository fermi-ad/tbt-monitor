#!/usr/bin/env python3
"""Observe injection results through PVA on a commissioning client with p4p."""
import argparse
import collections
import json
import signal
import sys
import threading
import time


def main():
    from p4p.client.thread import Context

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pv", default="DR:BPM:TUNE:INJ:RESULT")
    parser.add_argument("--client", required=True)
    parser.add_argument("--output", required=True)
    args = parser.parse_args()
    stop = threading.Event()
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, lambda *_: stop.set())
    with open(args.output, "a", buffering=1) as output, Context("pva") as client:
        seen = collections.OrderedDict()

        def received(value):
            stamp = time.time_ns() // 1_000_000
            if isinstance(value, Exception):
                print(value, file=sys.stderr)
                return
            try:
                result = json.loads(str(value))
                pulse, published = result["acquisition_id"], result["published_at_ms"]
                if not pulse or result.get("synthetic") or (pulse, published) in seen:
                    return
                receipt = dict(kind="pva_received", client=args.client,
                               acquisition_id=pulse, published_at_ms=published,
                               observed_at_ms=stamp)
                print(json.dumps(receipt), file=output, flush=True)
                seen[(pulse, published)] = None
                if len(seen) > 512:
                    seen.popitem(last=False)
            except (KeyError, TypeError, ValueError) as exc:
                print(f"Invalid injection result: {exc}", file=sys.stderr)

        subscription = client.monitor(args.pv, received, notify_disconnect=True)
        try:
            stop.wait()
        finally:
            subscription.close()


if __name__ == "__main__":
    main()
