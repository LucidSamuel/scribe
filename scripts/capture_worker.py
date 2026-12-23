#!/usr/bin/env python3
"""Capture a fresh local inference run over pipes, leaving the ledger outside the package."""
import argparse
from contextlib import contextmanager, closing
from hashlib import sha256
import json
from pathlib import Path
import select
import sqlite3
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
WORKER = ROOT / "scripts/inference_worker.py"
PLAN = ROOT / "examples/worker/plan.json"


def initialize(db, plan):
    with db.open("xb"):
        pass
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.execute("CREATE TABLE plan(digest TEXT NOT NULL)")
        conn.execute("INSERT INTO plan VALUES (?)", (sha256(plan.read_bytes()).hexdigest(),))
        conn.execute("""CREATE TABLE slots(epoch INTEGER PRIMARY KEY, state TEXT NOT NULL,
                     owner INTEGER, payload TEXT, result TEXT)""")


def recover(db):
    """Exclusive supervisor action only after all owners have stopped."""
    with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=rw", uri=True)) as conn, conn:
        return conn.execute("UPDATE slots SET state='retired',owner=NULL WHERE state='reserved'").rowcount


def receive(child):
    if not select.select([child.stdout], [], [], 90)[0]:
        raise TimeoutError("inference worker timed out")
    line = child.stdout.readline()
    if not line:
        raise RuntimeError("worker exited without a complete reply")
    return json.loads(line)


def submit(child, epoch):
    child.stdin.write(f"{epoch}\n")
    child.stdin.flush()


@contextmanager
def start(plan, db, owner=1, pause=None, *, launcher=None):
    python = [sys.executable]
    if sys.platform == "darwin":
        import platform
        python = ["/usr/bin/arch", "-" + platform.machine(), *python]
    cmd = [*python, "-B", *(launcher or [str(WORKER)]), str(plan), str(db), "--owner", str(owner)]
    if pause:
        cmd.extend(["--pause", pause])
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
        try:
            hello = receive(child)
            if (hello["plan_sha256"] != sha256(plan.read_bytes()).hexdigest()
                    or hello["worker_sha256"] != sha256(WORKER.read_bytes()).hexdigest()):
                raise ValueError("worker reported unexpected identities")
            yield child, hello
            if launcher or child.poll() is None:
                child.stdin.close()
                if child.wait(timeout=15):
                    raise RuntimeError("worker shutdown failed")
        finally:
            if child.poll() is None:
                child.kill()


def reference(plan, context):
    # Keep an independently computed vector for the existing comparison format.
    hidden = [max(0, b + sum(w[i * 27 + token] for i, token in enumerate(context)))
              for b, w in zip(plan["hidden_bias"], plan["hidden"])]
    values = [bias + sum(x * k for x, k in zip(hidden, weights))
              for bias, weights in zip(plan["output_bias"], plan["output"])]
    return [f"{x % (1 << 128):032x}" for x in values]


def collect(plan_path, folder, launcher=None):
    plan = json.loads(plan_path.read_bytes())
    folder.mkdir(mode=0o700)
    db = folder / "state.sqlite"
    initialize(db, plan_path)
    rows = []
    histories, steps = len(plan["prompts"]), plan["steps"]
    with start(plan_path, db, launcher=launcher) as (child, hello):
        if launcher and hello["execution"]["pid"] != child.pid:
            raise ValueError("unexpected worker process")
        for epoch in range(histories * steps):
            submit(child, epoch)
            row = receive(child)
            if row.get("epoch") != epoch:
                raise ValueError("worker refused or reordered request")
            row["reference"] = reference(plan, row["prediction"]["context"])
            rows.append(row)
    return plan, hello, rows


def capture(plan_path, folder):
    plan, hello, rows = collect(plan_path, folder)
    write_package(folder / "evidence", plan, hello, rows)
    print(f"Captured {len(rows)} predictions from PyTorch {hello['runtime']} in {folder / 'evidence'}")


def write_package(package, plan, hello, rows, provenance=None):
    histories, steps = len(plan["prompts"]), plan["steps"]
    data = dict(source="local_fixture", worker=hello, observations=rows)
    raw = (json.dumps(data, separators=(",", ":")) + "\n").encode()
    package.mkdir()
    (package / "measurements.json").write_bytes(raw)
    manifest = dict(
        schema_version=1, experiment="CPU next-character inference with committed output delivery",
        input=dict(path="measurements.json", sha256=sha256(raw).hexdigest()),
        worker_plan_sha256=hello["plan_sha256"],
        claim_id="reservation-at-most-once",
        claim_sha256="b50d62a9c4f27343ddf5df13d0bf30a161db13168d3002661cd122efb8e76f26",
        population=dict(first_history=0, histories=histories, first_epoch=0,
                        epochs_per_history=steps, words_per_epoch=27, encoding="i128_hex_be"),
        reservation=dict(schema="scribe-reservation-v2", resource="worker-v1/" + hello["plan_sha256"],
                         steps_per_epoch=2, binding="accepted_output_sha256"),
        checks=[dict(id="logit_mismatches", operation="word_mismatches", unit="words",
                     expected=0, expected_samples=histories * steps * 27)],
        assumptions=["Trusted external plan and local recorder. SQLite file retained across restarts."],
        limitations=["Small trained integer character model. CPU times exclude IPC and database commits.",
                     "No attestation, confidentiality, production speed or cross-run freshness claim."])
    if provenance is not None:
        manifest["provenance"] = provenance
        manifest["reservation"]["resource"] += "/" + provenance["challenge_sha256"]
        manifest["assumptions"] = ["Reviewer trusts the collector, challenge, plan, clocks and retained ledger."]
    encoded = (json.dumps(manifest, indent=2) + "\n").encode()
    (package / "evidence.json").write_bytes(encoded)
    return encoded


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, help="new directory for a disposable run")
    parser.add_argument("--plan", type=Path, default=PLAN)
    args = parser.parse_args()
    capture(args.plan, args.folder)
