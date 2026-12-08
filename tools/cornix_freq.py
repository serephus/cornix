#!/usr/bin/env python3
"""Dump or back up cornix lifetime key counters over USB CDC.

Examples:
    tools/cornix_freq.py
    tools/cornix_freq.py --json
    tools/cornix_freq.py backup
    tools/cornix_freq.py backup --directory ~/key-stats
    tools/cornix_freq.py dump --port /dev/ttyACM0
"""

from __future__ import annotations

import argparse
import csv
import datetime
import glob
import json
import os
import select
import sys
import termios
import time
import tty

KEY_COUNT = 42


def find_port(explicit: str | None) -> str:
    if explicit:
        return explicit

    for pattern in ("/dev/serial/by-id/usb-*cornix*", "/dev/ttyACM*"):
        matches = sorted(glob.glob(pattern))
        if matches:
            return matches[0]

    raise SystemExit("cornix serial device not found; pass --port")


def request_dump(port: str, timeout: float) -> bytes:
    fd = os.open(port, os.O_RDWR | os.O_NOCTTY)
    try:
        tty.setraw(fd)
        termios.tcflush(fd, termios.TCIFLUSH)
        os.write(fd, b"dump\n")

        deadline = time.monotonic() + timeout
        response = bytearray()
        while b"\n" not in response:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"no response from {port}")

            readable, _, _ = select.select([fd], [], [], remaining)
            if not readable:
                raise TimeoutError(f"no response from {port}")

            chunk = os.read(fd, 512)
            if not chunk:
                break
            response.extend(chunk)

        return bytes(response)
    finally:
        os.close(fd)


def parse_response(raw: bytes) -> tuple[int, list[int]]:
    for line in raw.splitlines():
        parts = line.strip().split()
        if len(parts) >= 4 and parts[:3] == [b"OK", b"CORNIX_FREQ", b"1"]:
            total = int(parts[3])
            counts = [int(value) for value in parts[4:]]
            if len(counts) != KEY_COUNT:
                raise ValueError(
                    f"expected {KEY_COUNT} counts, got {len(counts)}"
                )
            if sum(counts) != total:
                raise ValueError(f"total mismatch: {total} != {sum(counts)}")
            return total, counts

    raise ValueError(f"unexpected response: {raw!r}")


def write_csv(stream, counts: list[int]) -> None:
    writer = csv.writer(stream)
    writer.writerow(["index", "count"])
    for index, count in enumerate(counts):
        writer.writerow([index, count])


def write_json(stream, total: int, counts: list[int]) -> None:
    json.dump({"version": 1, "total": total, "counts": counts}, stream, indent=2)
    stream.write("\n")


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Dump or back up cornix lifetime key counters over USB CDC.",
        epilog=(
            "examples:\n"
            "  tools/cornix_freq.py\n"
            "  tools/cornix_freq.py --json\n"
            "  tools/cornix_freq.py backup\n"
            "  tools/cornix_freq.py backup --directory ~/key-stats\n"
            "  tools/cornix_freq.py dump --port /dev/ttyACM0\n"
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "command",
        nargs="?",
        choices=("dump", "backup"),
        default="dump",
        help="dump to stdout (default), or write a timestamped backup file",
    )
    parser.add_argument("--port", help="serial device; autodetects cornix by default")
    parser.add_argument(
        "--timeout", type=float, default=2.0, help="response timeout in seconds"
    )
    parser.add_argument("--json", action="store_true", help="emit JSON instead of CSV")
    parser.add_argument("--output", help="write to this path instead of stdout")
    parser.add_argument(
        "--directory", default=".", help="directory for 'backup' files"
    )
    args = parser.parse_args()

    port = find_port(args.port)
    total, counts = parse_response(request_dump(port, args.timeout))

    output = args.output
    if args.command == "backup" and not output:
        stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
        suffix = "json" if args.json else "csv"
        output = os.path.join(args.directory, f"cornix-freq-{stamp}.{suffix}")

    if output:
        os.makedirs(os.path.dirname(os.path.abspath(output)), exist_ok=True)
        with open(output, "w", newline="") as stream:
            if args.json:
                write_json(stream, total, counts)
            else:
                write_csv(stream, counts)
        print(output, file=sys.stderr)
    elif args.json:
        write_json(sys.stdout, total, counts)
    else:
        write_csv(sys.stdout, counts)

    print(f"total={total}", file=sys.stderr)


if __name__ == "__main__":
    main()
