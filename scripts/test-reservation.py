#!/usr/bin/env python3
"""Compare SQLite executions with both interpreters. Never import experiment code."""
import argparse
from copy import deepcopy
from hashlib import sha256
from itertools import product
import json
from pathlib import Path
import subprocess
import tempfile

from reservation_trace import Receiver
from r4_reference import clear_histories

ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / "examples/evidence/m4-seeded"
RESOURCE = "synthetic-final-output"
ACTIONS = [
    dict(kind="reserve", owner=7), dict(kind="reserve", owner=8),
    dict(kind="deliver", owner=7, payload="a" * 64),
    dict(kind="deliver", owner=8, payload="b" * 64),
    dict(kind="restart"), dict(kind="retire"),
]


class BrokenRecovery(Receiver):
    """The Lean restoreFresh control implemented in a disposable SQLite database."""
    def recover(self):
        self.db.execute("UPDATE slot SET state='fresh', owner=NULL")


def execute(folder, history, actions, receiver=Receiver):
    db = folder / f"slot-{history}.db"
    worker = receiver(db, RESOURCE, history, 500000 + history)
    try:
        for action in actions:
            worker.act(**action)
        return worker.trace
    finally:
        worker.close()
        db.unlink()


def verify(args, folder, code, name=None):
    cmd = [args.binary, "evidence", "verify", folder, "--format", "json"]
    if name and args.with_lean:
        cmd.extend(["--claim", "examples/claims/reservation.json", "--root", ".", "--lake-dir", "lean"])
    p = subprocess.run(cmd, capture_output=True, cwd=ROOT, timeout=300)
    assert p.returncode == code, (name, p.returncode, p.stderr, p.stdout[:1200])
    if code == 3:
        assert not p.stdout
        return None
    r = json.loads(p.stdout)
    assert r["exit_code"] == code and r["artifact_integrity"]["outcome"] == "accept"
    c = r["correspondence"]
    if name and args.with_lean:
        assert all(t["outcome"] == "accept" for t in r["formal"]["checks"])
        assert len(r["formal"]["checks"]) == 4
        assert c["lean_steps"] == c["steps_checked"] > 0
    else:
        assert r["formal"] is None and c["lean_steps"] == 0
    if name and args.reports:
        (args.reports / f"{name}.json").write_bytes(p.stdout)
    return r


def run(args, folder):
    manifest = json.loads((EXAMPLE / "evidence.json").read_bytes())
    original = json.loads((EXAMPLE / "measurements.json").read_bytes())
    expected = 0 if args.with_lean else 1
    verdict = "accept" if args.with_lean else "undetermined"
    r = verify(args, EXAMPLE, expected, "candidate")
    c = r["correspondence"]
    assert c["outcome"] == verdict and c["first_divergence"] is None
    assert (c["steps_checked"], c["recorded_observations"], c["recorded_acceptances"]) == (1024, 384, 128)
    check, = r["checks"]
    assert (check["actual"], check["sample_count"]) == (0, 33792)
    _, references = clear_histories()
    for i, row in enumerate(original["observations"]):
        ref = references[i // 2]
        words = ref["h"] + sum(ref["state"], [])
        assert row["output"] == row["reference"] == [f"{v:032x}" for v in words]
    print("PASS 128 complete vectors, 33792 words, 1024 steps and 128 accepted output digests", flush=True)

    def pin(spec, data, code, name=None):
        raw = json.dumps(data).encode()
        spec["input"]["sha256"] = sha256(raw).hexdigest()
        (folder / "measurements.json").write_bytes(raw)
        (folder / "evidence.json").write_text(json.dumps(spec))
        return verify(args, folder, code, name)

    spec = deepcopy(manifest)
    spec["population"].update(histories=1, epochs_per_history=1)
    spec["checks"][0]["expected_samples"] = 264
    row = original["observations"][0]
    for field, change in [
        ("trace", lambda x, t, s: x.pop("trace")),
        ("identity", lambda x, t, s: t.update(resource="other")),
        ("identity", lambda x, t, s: t.update(epoch=500001)),
        ("identity", lambda x, t, s: t.update(history=1)),
        ("step_count", lambda x, t, s: s.pop()),
        ("step_count", lambda x, t, s: s.append(s[-1])),
        ("seq", lambda x, t, s: s.reverse()),
        ("seq", lambda x, t, s: s.__setitem__(4, s[3])),
        ("before", lambda x, t, s: s[0].update(before={"kind": "spent"})),
        ("after", lambda x, t, s: s[4].update(after={"kind": "fresh"})),
        ("after", lambda x, t, s: s[3]["action"].update(owner=8)),
        ("accepted", lambda x, t, s: s[3].update(accepted=[])),
        ("accepted", lambda x, t, s: s[5].update(accepted=s[5]["observed"])),
        ("observed", lambda x, t, s: s[2].update(observed=[])),
        ("observed", lambda x, t, s: s[3].update(observed=["f" * 64])),
    ]:
        test = deepcopy(row)
        trace = test["trace"]
        change(test, trace, trace["steps"])
        result = pin(spec, dict(source="synthetic", observations=[test]), 2)
        assert result["checks"][0]["outcome"] == "accept"
        assert result["correspondence"]["first_divergence"]["field"] == field, field
    for changes in ({"owner": 7}, {"kind": "other"}, {"kind": "deliver", "owner": 1, "payload": "BAD"}):
        test = deepcopy(row)
        test["trace"]["steps"][0]["action"].update(changes)
        pin(spec, dict(source="synthetic", observations=[test]), 3)
    for changes in ({"schema": "unknown"}, {"steps_per_epoch": 0}, {"binding": "unknown"}):
        invalid = deepcopy(spec)
        invalid["reservation"].update(changes)
        pin(invalid, dict(source="synthetic", observations=[row]), 3)
    invalid = deepcopy(spec)
    del invalid["reservation"]
    pin(invalid, dict(source="synthetic", observations=[row]), 3)
    print("PASS 15 repinned trace divergences and 7 malformed contracts or events", flush=True)

    # Reference-only changes must leave the accepted candidate's binding intact.
    test = deepcopy(row)
    test["reference"][0] = f'{int(test["reference"][0], 16) ^ 1:032x}'
    data = dict(source="synthetic", observations=[test])
    wrong = pin(spec, data, 2, "wrong-reference")
    assert wrong["checks"][0]["actual"] == 1 and wrong["correspondence"]["outcome"] == verdict
    # Change both sides together. Numerical equality alone cannot bind delivery.
    test["output"][0] = test["reference"][0]
    wrong = pin(spec, data, 2)
    assert wrong["checks"][0]["actual"] == 0
    assert wrong["correspondence"]["first_divergence"]["field"] == "accepted_output_sha256"
    print("PASS independent reference mismatch and output substitution controls", flush=True)

    # Also compare the independently scheduled delivery count to the recorder.
    def history(i, actions, receiver=Receiver):
        trace = execute(folder, i, actions, receiver)
        observed = sum(len(step["observed"]) for step in trace["steps"])
        delivered = sum(action["kind"] == "deliver" for action in actions)
        return dict(history=i, epoch=500000 + i, output=[f"{observed:032x}"],
                    reference=[f"{delivered:032x}"], trace=trace)

    spec["experiment"] = "SQLite conformance controls"
    spec["assumptions"] = ["One serialized receiver per history."]
    spec["limitations"] = ["Each word counts observed deliveries. No inference workload."]
    spec["reservation"].update(binding="transitions_only", steps_per_epoch=4)
    spec["population"].update(histories=6**4, words_per_epoch=1)
    spec["checks"][0].update(id="delivery_count_mismatches", expected_samples=6**4)
    rows = [history(i, actions) for i, actions in enumerate(product(ACTIONS, repeat=4))]
    r = pin(spec, dict(source="synthetic", observations=rows), expected, "bounded")
    c = r["correspondence"]
    assert c["steps_checked"] == 5184 and c["outcome"] == verdict
    print("PASS 1296 SQLite histories covering all length-four sequences over six actions", flush=True)

    spec["reservation"]["steps_per_epoch"] = 5
    spec["population"]["histories"] = spec["checks"][0]["expected_samples"] = 1
    actions = [ACTIONS[i] for i in (0, 2, 4, 1, 3)]
    rows[0] = history(0, actions, BrokenRecovery)
    wrong = pin(spec, dict(source="synthetic", observations=rows[:1]), 2, "broken-recovery")
    c = wrong["correspondence"]
    assert wrong["checks"][0]["outcome"] == "accept"
    assert c["recorded_acceptances"] == 2
    assert c["first_divergence"] == dict(history=0, epoch=500000, seq=2, field="after",
                                       expected={"kind": "spent"}, actual={"kind": "fresh"})
    print("PASS faulty SQLite recovery rejected at first divergent restart, before second acceptance")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--with-lean", action="store_true")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/scribe")
    parser.add_argument("--reports", type=Path, help="new directory for the four JSON reports")
    args = parser.parse_args()
    args.binary = args.binary.resolve()
    if args.reports:
        args.reports.mkdir()
    with tempfile.TemporaryDirectory() as temp:
        run(args, Path(temp))
