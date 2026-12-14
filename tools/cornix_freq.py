#!/usr/bin/env python3
"""Dump, back up, clear, or recolor cornix over its USB CDC interface.

Examples:
    tools/cornix_freq.py
    tools/cornix_freq.py --json
    tools/cornix_freq.py backup
    tools/cornix_freq.py backup --directory ~/key-stats
    tools/cornix_freq.py color
    tools/cornix_freq.py color green
    tools/cornix_freq.py color next
    tools/cornix_freq.py clear
    tools/cornix_freq.py dump --port /dev/ttyACM0
"""

from __future__ import annotations

import argparse
import csv
import datetime
import glob
import io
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


def request(port: str, command: str, timeout: float) -> bytes:
    fd = os.open(port, os.O_RDWR | os.O_NOCTTY)
    try:
        tty.setraw(fd)
        termios.tcflush(fd, termios.TCIFLUSH)
        os.write(fd, command.encode("ascii") + b"\n")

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


def response_text(raw: bytes) -> str:
    for line in raw.splitlines():
        text = line.decode("ascii", "replace").strip()
        if text:
            return text
    raise ValueError(f"empty response: {raw!r}")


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


def read_import(path: str) -> tuple[int, list[int]]:
    if path == "-":
        raw = sys.stdin.read()
    else:
        with open(path, "r", newline="") as stream:
            raw = stream.read()

    try:
        data = json.loads(raw)
    except json.JSONDecodeError:
        data = None

    if data is not None:
        try:
            raw_counts = data["counts"]
            if not isinstance(raw_counts, list) or len(raw_counts) != KEY_COUNT:
                raise ValueError(f"expected {KEY_COUNT} counts")
            counts = [int(count) for count in raw_counts]
            total = int(data.get("total", sum(counts)))
        except (KeyError, TypeError, ValueError) as error:
            raise ValueError(f"invalid import JSON: {error}") from error
    else:
        reader = csv.DictReader(io.StringIO(raw))
        fields = reader.fieldnames or []
        if "index" not in fields or "count" not in fields:
            raise ValueError("import file must be cornix JSON or index,count CSV")

        counts = [0] * KEY_COUNT
        seen = [False] * KEY_COUNT
        for row in reader:
            try:
                index = int(row["index"])
                count = int(row["count"])
            except (TypeError, ValueError) as error:
                raise ValueError("CSV rows must contain integer index and count") from error
            if not 0 <= index < KEY_COUNT or seen[index]:
                raise ValueError(f"bad or duplicate key index: {index}")
            seen[index] = True
            counts[index] = count

        if not all(seen):
            raise ValueError(f"missing key indices in CSV; expected 0..{KEY_COUNT - 1}")
        total = sum(counts)

    if any(count < 0 or count > 0xFFFF_FFFF for count in counts):
        raise ValueError("counts must fit in u32")
    if total != sum(counts):
        raise ValueError(f"total mismatch: {total} != {sum(counts)}")

    return total, counts


def write_csv(stream, counts: list[int]) -> None:
    writer = csv.writer(stream, lineterminator="\n")
    writer.writerow(["index", "count"])
    for index, count in enumerate(counts):
        writer.writerow([index, count])


def write_json(stream, total: int, counts: list[int]) -> None:
    json.dump({"version": 1, "total": total, "counts": counts}, stream, indent=2)
    stream.write("\n")


def backup_path(args: argparse.Namespace) -> str:
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    suffix = "json" if args.json else "csv"
    return os.path.join(args.directory, f"cornix-freq-{stamp}.{suffix}")


def write_counts(
    path: str, as_json: bool, total: int, counts: list[int]
) -> None:
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "w", newline="") as stream:
        if as_json:
            write_json(stream, total, counts)
        else:
            write_csv(stream, counts)
    print(path, file=sys.stderr)


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Dump, back up, import, clear, or recolor cornix over USB CDC.",
        epilog=(
            "examples:\n"
            "  tools/cornix_freq.py\n"
            "  tools/cornix_freq.py --json\n"
            "  tools/cornix_freq.py backup\n"
            "  tools/cornix_freq.py backup --directory ~/key-stats\n"
            "  tools/cornix_freq.py import dump.json\n"
            "  tools/cornix_freq.py import counts.csv\n"
            "  tools/cornix_freq.py color green\n"
            "  tools/cornix_freq.py color next\n"
            "  tools/cornix_freq.py clear\n"
            "  tools/cornix_freq.py dump --port /dev/ttyACM0\n"
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "command",
        nargs="?",
        choices=("dump", "backup", "import", "clear", "color"),
        default="dump",
        help="action to perform (default: dump)",
    )
    parser.add_argument(
        "value",
        nargs="?",
        help="color name/RRGGBB, or JSON/CSV file for 'import'",
    )
    parser.add_argument("--port", help="serial device; autodetects cornix by default")
    parser.add_argument(
        "--timeout", type=float, default=2.0, help="response timeout in seconds"
    )
    parser.add_argument("--json", action="store_true", help="emit JSON instead of CSV")
    parser.add_argument("--output", help="write to this path instead of stdout")
    parser.add_argument(
        "--directory", default=".", help="directory for backup files"
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="clear or import without writing a backup first",
    )
    args = parser.parse_args()

    if args.value and args.command not in ("color", "import"):
        parser.error("a value is only valid with the 'color' or 'import' command")

    if args.command == "import":
        if not args.value:
            parser.error("import needs a JSON or CSV file")

        try:
            import_total, import_counts = read_import(args.value)
        except (OSError, ValueError) as error:
            raise SystemExit(f"import failed: {error}")

        port = find_port(args.port)
        if not args.force:
            current_total, current_counts = parse_response(
                request(port, "dump", args.timeout)
            )
            path = args.output or backup_path(args)
            write_counts(path, args.json, current_total, current_counts)

        command = (
            "import confirm "
            + str(import_total)
            + " "
            + " ".join(map(str, import_counts))
        )
        text = response_text(request(port, command, args.timeout))
        if text != "OK imported":
            raise SystemExit(f"import failed: {text}")
        print("OK imported")
        return

    port = find_port(args.port)

    if args.command == "color":
        command = "color" if not args.value else f"color {args.value}"
        text = response_text(request(port, command, args.timeout))
        if not text.startswith("OK color "):
            raise SystemExit(text)
        color = text.split()[-1]
        if args.json:
            json.dump({"color": color}, sys.stdout)
            print()
        else:
            print(color)
        return

    if args.command == "clear":
        total, counts = parse_response(request(port, "dump", args.timeout))
        if not args.force:
            path = args.output or backup_path(args)
            write_counts(path, args.json, total, counts)
        text = response_text(request(port, "clear confirm", args.timeout))
        if text != "OK cleared":
            raise SystemExit(f"clear failed: {text}")
        print("OK cleared")
        return

    total, counts = parse_response(request(port, "dump", args.timeout))

    output = args.output
    if args.command == "backup" and not output:
        output = backup_path(args)

    if output:
        write_counts(output, args.json, total, counts)
    elif args.json:
        write_json(sys.stdout, total, counts)
    else:
        write_csv(sys.stdout, counts)

    print(f"total={total}", file=sys.stderr)


if __name__ == "__main__":
    main()
