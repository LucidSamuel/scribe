#!/usr/bin/env python3
"""Explicit opt-in replay of four pinned public simulation modules in a child process."""
import argparse
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZipFile

from r4_reference import clear_histories
from reservation_trace import publish

ARCHIVE = "eb6ce7fc82cd52f259541b3ab69ee6def0f21b17e4a92fc95705d7432cbd83f7"
ROOT = Path(__file__).resolve().parents[1]
RESOURCE = "synthetic-final-output"
ENCODING = "u128_hex_be"
# Same entry point as seeded.py. The child has no reference file. Only
# reconstructed synthetic words, peak and fingerprints reach the parent.
CANDIDATE = """
import json, sys
sys.path.insert(0, ".")
import experiment, seeded
experiment.bound()
experiment.Gate = seeded.Seeded
for history in range(64):
    for epoch in (500000 + 2 * history, 500001 + 2 * history):
        result, record = experiment.run("compact", history, epoch)
        print(json.dumps([record["epoch"], result, record["max_pre"], record["shares"]]))
"""


def flatten(record, history):
    if (record["n"] != history or len(record["h"]) != 8 or len(record["state"]) != 16
            or any(len(layer) != 16 for layer in record["state"])):
        raise ValueError("unexpected output layout")
    words = record["h"] + [word for layer in record["state"] for word in layer]
    if any(type(word) is not int or not 0 <= word < 2**128 for word in words):
        raise ValueError("invalid output word")
    return [word.to_bytes(16, "big").hex() for word in words]


def capture(archive, work):
    raw = archive.read_bytes()
    if sha256(raw).hexdigest() != ARCHIVE:
        raise ValueError("requires the exact pinned R4 archive")
    with ZipFile(BytesIO(raw)) as z:
        for name in ("experiment.py", "gates.py", "seeded.py", "inputs/e01_seed_fixture.py"):
            (work / name).parent.mkdir(exist_ok=True)
            (work / name).write_bytes(z.read("E02-R4/" + name))
        original = json.loads(z.read("E02-R4/oracle/reference.json"))
        logs = json.loads(z.read("E02-R4/results/seeded.json"))
        fingerprints = {log["epoch"]: log["shares"] for row in logs for log in row["logs"]}
    child = subprocess.run([sys.executable, "-I", "-S", "-B", "-c", CANDIDATE], cwd=work,
                           env={"PATH": os.defpath}, stdout=subprocess.PIPE, check=True, timeout=300)
    candidates = [json.loads(line) for line in child.stdout.splitlines()]
    peaks, references = clear_histories()
    if references != original or len(candidates) != 128:
        raise ValueError("reference or run count differs")
    rows = []
    for i, (epoch, result, peak, fingerprints_seen) in enumerate(candidates):
        # The public simulation also recorded the two output-share hashes.
        # Compare these in memory only. Do not copy them into the fixture.
        if fingerprints_seen != fingerprints[epoch]:
            raise ValueError(f"recorded output fingerprints differ in epoch {epoch}")
        history = i // 2
        if epoch != 500000 + i or peak != peaks[history]:
            raise ValueError("wrong epoch or peak")
        output = flatten(result, history)
        reference = flatten(references[history], history)
        trace = publish(work / f"{epoch}.db", RESOURCE, ENCODING, history, epoch, output)
        rows.append(dict(history=history, epoch=epoch, output=output, reference=reference, trace=trace))
    return rows


def encode(obj):
    return (json.dumps(obj, separators=(",", ":")) + "\n").encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("destination", type=Path, help="new directory")
    args = parser.parse_args()
    if args.destination.exists():
        parser.error("choose a new destination")
    with tempfile.TemporaryDirectory() as temp:
        rows = capture(args.archive, Path(temp))
    data = encode(dict(source="synthetic", observations=rows))
    r4 = json.loads((ROOT / "examples/evidence/e02-r4/evidence.json").read_bytes())
    spec = dict(
        schema_version=1, experiment="M4 synthetic seeded rerun with SQLite output delivery",
        input=dict(path="measurements.json", sha256=sha256(data).hexdigest()),
        claim_id=r4["claim_id"], claim_sha256=r4["claim_sha256"],
        population=dict(first_history=0, histories=64, first_epoch=500000, epochs_per_history=2,
                        words_per_epoch=264, encoding=ENCODING),
        reservation=dict(schema="scribe-reservation-v2", resource=RESOURCE, steps_per_epoch=8,
                         binding="accepted_output_sha256"),
        checks=[dict(id="final_vector_mismatches", operation="word_mismatches",
                     expected_samples=33792, expected=0, unit="words")],
        assumptions=["One serialized SQLite receiver per epoch. Each restart closes and reopens its database.",
                     "Words are 8 hidden values followed by 16 layers of 16 state values in row-major order."],
        limitations=["New deterministic CPU simulation using public seeds. The historical R4 outputs remain unavailable.",
                     "The receiver gates final output delivery only. No worker, privacy, speed or hardware claim."])
    args.destination.mkdir(parents=True)
    (args.destination / "measurements.json").write_bytes(data)
    (args.destination / "evidence.json").write_text(json.dumps(spec, indent=2) + "\n")
    print("Matched the 256 recorded synthetic output fingerprints")
    print("Captured", len(rows), "candidate vectors and SQLite traces", spec["input"]["sha256"])


if __name__ == "__main__":
    main()
