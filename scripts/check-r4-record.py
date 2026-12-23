#!/usr/bin/env python3
"""Compare the bundled data with the exact R4 archive. Never run or extract its code."""
import argparse
from decimal import Decimal
import hashlib
from io import BytesIO
import json
from pathlib import Path
from zipfile import ZipFile

from r4_reference import verify_reference

ARCHIVE = "eb6ce7fc82cd52f259541b3ab69ee6def0f21b17e4a92fc95705d7432cbd83f7"
BUNDLED = Path(__file__).resolve().parents[1] / "examples/evidence/e02-r4/measurements.json"


def ns(ms):
    value = ms * 1_000_000
    if value != int(value) or value <= 0:
        raise ValueError("invalid timing precision")
    return int(value)


def project(raw):
    if hashlib.sha256(raw).hexdigest() != ARCHIVE:
        raise ValueError("expected the original E02-R4 archive")
    with ZipFile(BytesIO(raw)) as archive:
        def load(name):
            return json.loads(archive.read("E02-R4/" + name + ".json"), parse_float=Decimal)

        maxima = verify_reference(load("oracle/reference"))
        rows = load("results/seeded")
        traffic = load("results/tcp")
        frames = load("results/schedules")["compact"]["full"]["frames"]

    # Seeded uses the compact online schedule. Preserve the two different
    # timing populations and the order of the two epochs per history.
    if [r["n"] for r in rows] != list(range(64)) or any(
        r["mode"] != "seeded" or len(r["logs"]) != 2 for r in rows
    ):
        raise ValueError("unexpected histories")
    logs = [entry for row in rows for entry in row["logs"]]
    if [e["epoch"] for e in logs] != list(range(500000, 500128)) or len(traffic) != 32:
        raise ValueError("unexpected samples")
    return {
        "source": "recorded_fixture",
        "frame_bytes": frames,
        "observations": [
            {
                "history": row["n"],
                "epoch": entry["epoch"],
                "output": [format(entry["max_pre"], "032x")],
                "reference": [format(maxima[row["n"]], "032x")],
                "oracle_match": entry["oracle_match"],
                "host_ns": ns(entry["ms"]),
            }
            for row in rows for entry in row["logs"]
        ],
        "loopback_ns": [ns(t["compact"]) for t in traffic],
        "projection": {"fixed_ns": 50_000_000, "rtt_ns": 1_800_000, "link_gbps": 100},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    data = project(args.archive.read_bytes())
    # Compare bytes so e.g. True cannot match the integer 1.
    if encode(data) != BUNDLED.read_bytes():
        raise SystemExit("R4 records differ from the pinned input")
    print("PASS R4 archive, independent clear reference and bundled measurement bytes")


def encode(data):
    return (json.dumps(data, indent=2) + "\n").encode()


if __name__ == "__main__":
    main()
