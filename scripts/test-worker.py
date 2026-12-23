#!/usr/bin/env python3
"""Regression checks for the pinned live capture. No Python ML dependencies."""
import argparse
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile

from capture_worker import PLAN, ROOT, WORKER
from reservation_trace import output_id

FIXTURE = PLAN.parent / "recorded"


def test(args, tmp):
    plan = PLAN.read_bytes()
    assert sha256(WORKER.read_bytes()).hexdigest() == json.loads(plan)["worker_sha256"]
    manifest = json.loads((FIXTURE / "evidence.json").read_bytes())
    original = json.loads((FIXTURE / "measurements.json").read_bytes())

    def verify(folder, code, trusted=PLAN, lean=False):
        cmd = [args.binary, "evidence", "verify", folder, "--format", "json"]
        if trusted:
            cmd.extend(["--worker-plan", trusted])
        if lean:
            cmd.extend(["--claim", "examples/claims/reservation.json", "--root", ".", "--lake-dir", "lean"])
        result = subprocess.run(cmd, capture_output=True, timeout=300, cwd=ROOT)
        assert result.returncode == code, (code, result.returncode, result.stderr, result.stdout[:800])
        if code == 3:
            assert not result.stdout
            return
        r = json.loads(result.stdout)
        assert r["exit_code"] == code and r["outcome"] == ["accept", "undetermined", "reject"][code]
        if lean:
            assert len(r["formal"]["checks"]) == 5
            assert all(x["outcome"] == "accept" for x in r["formal"]["checks"])
            assert r["correspondence"]["lean_steps"] == 128
        return r

    def repin(data, code=2, spec=None, trusted=PLAN, lean=False):
        m = deepcopy(manifest if spec is None else spec)
        raw = json.dumps(data, separators=(",", ":")).encode()
        (tmp / "measurements.json").write_bytes(raw)
        m["input"]["sha256"] = sha256(raw).hexdigest()
        (tmp / "evidence.json").write_text(json.dumps(m))
        return verify(tmp, code, trusted, lean)

    assert verify(FIXTURE, 1, None)["worker"]["outcome"] == "undetermined"
    baseline = verify(FIXTURE, 1)
    w = baseline["worker"]
    assert (w["outcome"], w["predictions_checked"], w["logits_checked"], w["logit_mismatches"]) == ("accept", 64, 1728, 0)
    assert baseline["correspondence"]["recorded_acceptances"] == 64
    assert baseline["formal"] is None
    if args.with_lean:
        assert verify(FIXTURE, 0, lean=True)["worker"]["outcome"] == "accept"
        assert verify(FIXTURE, 1, None, True)["worker"]["outcome"] == "undetermined"
    print("PASS complete worker fixture, missing plan and separate Lean requirement", flush=True)

    bad = tmp / "plan.json"
    bad.write_bytes(plan + b" ")
    assert verify(FIXTURE, 2, bad)["worker"]["outcome"] == "reject"
    for field in ("prompts", "steps", "hidden", "output_bias", "schema"):
        damaged = json.loads(plan)
        damaged[field] = {"prompts": ["BAD"], "steps": 0, "schema": "unknown"}.get(field, [])
        bad.write_text(json.dumps(damaged))
        m = deepcopy(manifest)
        m["worker_plan_sha256"] = sha256(bad.read_bytes()).hexdigest()
        m["reservation"]["resource"] = "worker-v1/" + m["worker_plan_sha256"]
        repin(original, 3, m, bad)

    for key in ("worker_sha256", "plan_sha256"):
        data = deepcopy(original)
        data["worker"][key] = "0"*64
        assert repin(data)["worker"]["outcome"] == "reject"
    for key in ("binding", "resource"):
        m = deepcopy(manifest)
        m["reservation"][key] = "transitions_only" if key == "binding" else "other"
        repin(original, 3, m)
    m = deepcopy(manifest)
    del m["worker_plan_sha256"]
    repin(original, 3, m)
    repin(original, 3, m, None)
    data = deepcopy(original)
    del data["worker"]
    assert repin(data)["worker"]["outcome"] == "reject"
    data = deepcopy(original)
    data["observations"] = data["observations"][:8]
    m = deepcopy(manifest)
    m["population"]["histories"] = 1
    m["checks"][0]["expected_samples"] = 216
    r = repin(data, 2, m)
    assert r["worker"]["outcome"] == "reject" and r["checks"][0]["outcome"] == "accept"
    print("PASS plan digest, malformed model, worker identity, contract downgrade and paired truncation", flush=True)

    for kind in ["context", "token", "prediction", "reference", "output"]:
        data = deepcopy(original)
        last = data["observations"][-1]
        if kind == "prediction":
            del last[kind]
        elif kind == "token":
            last["prediction"]["token"] = 255
        elif kind == "context":
            last["prediction"]["context"][0] = 255
        else:
            last[kind][-1] = "f"*32
        failure = repin(data)["worker"]["first_divergence"]
        assert failure["field"] == ("logit" if kind in ("reference", "output") else kind)
        assert failure["epoch"] == 63
    data = deepcopy(original)
    data["observations"][0]["trace"]["steps"][1]["after"]["kind"] = "fresh"
    r = repin(data)
    assert r["worker"]["outcome"] == "accept" and r["correspondence"]["outcome"] == "reject"
    print("PASS recorded context, selected token, logits and independent trace divergence", flush=True)

    # Even a consistent pair of invented vectors, with a fresh measurement hash
    # and a matching v2 delivery label, must disagree with the trusted model.
    data = deepcopy(original)
    row = data["observations"][9]
    word = f'{int(row["output"][3], 16) ^ 1:032x}'
    row["output"][3] = row["reference"][3] = word
    payload = output_id(row["trace"]["resource"], "i128_hex_be", row["history"], row["epoch"], row["output"])
    delivery = row["trace"]["steps"][1]
    delivery["action"]["payload"] = payload
    delivery["observed"] = delivery["accepted"] = [payload]
    r = repin(data, lean=args.with_lean)
    assert r["checks"][0]["outcome"] == "accept" and r["correspondence"]["first_divergence"] is None
    assert r["worker"]["logit_mismatches"] == 1
    first = r["worker"]["first_divergence"]
    assert first["epoch"] == 9 and first["expected"]["index"] == 3
    if args.with_lean:
        assert r["correspondence"]["outcome"] == "accept"
    print("PASS paired substitution rejected at epoch 9 logit 3 despite matching vectors and delivery")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/scribe")
    parser.add_argument("--with-lean", action="store_true")
    with tempfile.TemporaryDirectory() as tmp:
        test(parser.parse_args(), Path(tmp))
