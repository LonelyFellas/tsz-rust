"""Replay a local handwriting fixture through a loopback worker."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import math
from pathlib import Path
import socket
import time


def call(port, payload):
    with socket.create_connection(("127.0.0.1", port), timeout=3) as connection:
        connection.sendall(json.dumps(payload, separators=(",", ":")).encode() + b"\n")
        with connection.makefile("rb") as response:
            line = response.readline(4097)
    if len(line) > 4096 or not line.endswith(b"\n"):
        raise RuntimeError("worker returned an invalid response frame")
    result = json.loads(line)
    if not isinstance(result, dict) or result.get("ok") is not True:
        raise RuntimeError("worker rejected the request")
    return result


def recognize(port, sample):
    started = time.monotonic()
    # Keep the written form and standard answer on the verification host.
    try:
        result = call(port, {"strokes": sample["strokes"]})
    except (OSError, RuntimeError, ValueError):
        return None
    text = result.get("text")
    if not isinstance(text, str):
        return None
    text = text.strip().lower()
    is_typo = bool(sample.get("type"))
    written_exactly = text == sample["ink"]
    false_accept = is_typo and text == sample["expected"]
    return written_exactly, is_typo, false_accept, (time.monotonic() - started) * 1000


def read_samples(samples_path, reference_path):
    samples = json.loads(samples_path.read_text(encoding="utf-8"))
    if not samples:
        raise ValueError("no handwriting samples")
    if reference_path:
        reference = json.loads(reference_path.read_text(encoding="utf-8"))
        for sample, expected in zip(samples, reference, strict=True):
            keys = ("style", "ink", "expected", "joins", "type")
            if any(sample.get(key) != expected.get(key) for key in keys):
                raise ValueError("the handwriting and reference samples differ")
    return samples


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8765)
    parser.add_argument("--concurrency", type=int, default=1, choices=range(1, 9))
    parser.add_argument("--samples", type=Path, required=True)
    parser.add_argument("--reference", type=Path)
    args = parser.parse_args()

    samples = read_samples(args.samples, args.reference)
    call(args.port, {"ping": True})
    with ThreadPoolExecutor(max_workers=args.concurrency) as pool:
        responses = pool.map(lambda sample: recognize(args.port, sample), samples)
        results = [result for result in responses if result is not None]
    failed = len(samples) - len(results)
    times = sorted(result[3] for result in results)
    p95_ms = round(times[math.ceil(len(times) * 0.95) - 1], 1) if times else None
    print(json.dumps({
        "total": len(samples),
        "failed": failed,
        "exact": sum(result[0] for result in results),
        "typos": sum(bool(sample.get("type")) for sample in samples),
        "typos_preserved": sum(result[0] and result[1] for result in results),
        "typos_became_correct": sum(result[2] for result in results),
        "p95_ms": p95_ms,
    }))
    if failed:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
