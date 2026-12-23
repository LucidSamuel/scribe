#!/usr/bin/env python3
"""Exercise the trained CPU worker with process death, lost replies and competing callers."""
import argparse
from contextlib import closing
import json
from pathlib import Path
import signal
import sqlite3
import subprocess
import tempfile

from capture_worker import (
    PLAN, ROOT, capture, initialize, receive, recover, reference, start, submit, write_package,
)


def state(db):
    with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=rw", uri=True)) as conn:
        return conn.execute("SELECT epoch,state,payload,result FROM slots ORDER BY epoch").fetchall()


def crash(root, stage, first):
    db = root / f"{stage}.sqlite"
    initialize(db, PLAN)
    with start(PLAN, db, pause=stage) as (child, _):
        submit(child, 0)
        assert receive(child) == {"paused": stage}
        child.kill()
        assert child.wait(timeout=15) == -signal.SIGKILL
        assert not child.stdout.read(), "early output"
    committed = stage == "committed"
    assert state(db)[0][1] == ("spent" if committed else "reserved")
    assert recover(db) == int(not committed)
    assert recover(db) == 0
    (epoch, status, payload, result), = state(db)
    assert epoch == 0
    if committed:
        assert status == "spent" and json.loads(result)["output"] == first["output"]
        assert payload == first["trace"]["steps"][1]["accepted"][0]
    else:
        assert (status, payload, result) == ("retired", None, None)
    with start(PLAN, db, owner=2) as (child, _):
        submit(child, 0)
        assert receive(child) == {"refused": 0}
        submit(child, 1)
        reply = receive(child)
        if committed:
            assert reply["prediction"]["context"] == first["prediction"]["context"][1:] + [first["prediction"]["token"]]
        else:
            assert reply == {"refused": 1}
    print("PASS killed at", stage, "recovered", status, "no repeated delivery", flush=True)


def race(folder, rows):
    db = folder / "race.sqlite"
    initialize(db, PLAN)
    plan = json.loads(PLAN.read_bytes())
    committed = []
    winners = [0, 0]
    with start(PLAN, db, 1) as (a, hello), start(PLAN, db, 2) as (b, second):
        assert hello == second
        assert a.pid != b.pid
        submit(a, 1)
        assert receive(a) == {"refused": 1}
        for i, expected in enumerate(rows):
            for child in ((a, b) if i % 2 == 0 else (b, a)):
                submit(child, i)
            replies = [receive(a), receive(b)]
            assert replies.count({"refused": i}) == 1
            winner = 1 - replies.index({"refused": i})
            row = replies[winner]
            winners[winner] += 1
            row["reference"] = reference(plan, row["prediction"]["context"])
            committed.append(row)
            assert row["trace"]["steps"][0]["action"]["owner"] == winner + 1
            assert all(row[k] == expected[k] for k in ["history", "epoch", "output", "prediction"])
    log = state(db)
    assert len(log) == len(rows)
    for (epoch, status, payload, result), expected in zip(log, rows):
        assert epoch == expected["epoch"] and status == "spent"
        assert payload == expected["trace"]["steps"][1]["accepted"][0]
        assert json.loads(result)["output"] == expected["output"]
    write_package(folder / "winners", plan, hello, committed)
    print("PASS", len(log), "contested slots, one committed result each. Wins", winners, flush=True)


def verify(args, folder):
    cmd = [args.binary, "evidence", "verify", folder, "--worker-plan", PLAN, "--format", "json"]
    if args.with_lean:
        cmd.extend(["--claim", "examples/claims/reservation.json", "--root", ".", "--lake-dir", "lean"])
    run = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, timeout=300)
    assert run.returncode == (0 if args.with_lean else 1)
    report = json.loads(run.stdout)
    assert report["worker"]["outcome"] == "accept"
    assert report["correspondence"]["recorded_acceptances"] == 64
    if args.with_lean:
        assert report["correspondence"]["lean_steps"] == 128
    if args.reports:
        dest = args.reports / folder.name
        dest.mkdir()
        for name in ["evidence.json", "measurements.json"]:
            (dest / name).write_bytes((folder / name).read_bytes())
        (dest / "report.json").write_bytes(run.stdout)


def main(args):
    if args.reports:
        args.reports.mkdir()
    fixture = ROOT / "examples/worker/recorded"
    known = json.loads((fixture / "measurements.json").read_bytes())["observations"]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        capture(PLAN, root / "capture")
        folder = root / "capture/evidence"
        current = json.loads((folder / "measurements.json").read_bytes())["observations"]
        assert len(current) == len(known) == 64
        for row, expected in zip(current, known):
            assert row.pop("host_ns") > 0 and expected.pop("host_ns") > 0
            assert row == expected
        verify(args, folder)
        print("PASS fresh capture matches all 64 predictions and traces", flush=True)
        race(root, current)
        verify(args, root / "winners")
        print("PASS Scribe checked all committed winners from both processes", flush=True)
        for stage in ("reserved", "uncommitted", "committed"):
            crash(root, stage, current[0])


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/scribe")
    parser.add_argument("--with-lean", action="store_true")
    parser.add_argument("--reports", type=Path, help="new directory for the fresh and contested cases")
    main(parser.parse_args())
